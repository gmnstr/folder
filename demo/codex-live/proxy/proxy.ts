// proxy — the seam between Codex CLI and the Rust ACP kernel.
//
// Codex POSTs /v1/responses with its full model-visible conversation in `input`.
// The proxy splits that item list into
//   * policy items  — `developer`/`system` messages: Codex's own instructions,
//     re-sent every turn. They are NEVER admitted to the kernel and are put back
//     verbatim in front of the projection, so the projection is honest about
//     what it removed (conversation, not system policy).
//   * conversation items — everything else (user/assistant messages and tool
//     traffic), in order, which is what the kernel owns.
// The conversation is handed to the long-lived `acp-project` service; the
// returned projection is re-expressed as the *original items*, mutated in place,
// so ids and types stay exactly as Codex sent them. Only the summary item is
// synthesised, mirroring Codex's own message shape.
//
// A fold is never decided here: control.json maps a request ordinal to the
// caller-supplied fold (or to nothing). When the kernel refuses a fold the proxy
// records the exact fault, reports which path it took, and forwards the
// unprojected body rather than sending a mutilated one.

import { mkdirSync, openSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const PORT = Number(process.env.PROXY_PORT ?? "18001");
const UPSTREAM = process.env.PROXY_UPSTREAM ?? "http://127.0.0.1:18002";
const BIN = process.env.ACP_PROJECT_BIN ?? "/tmp/acp-live/bin/acp-project";
const RECORDS = process.env.PROXY_RECORDS ?? "/tmp/acp-live/requests";
const CONTROL = process.env.PROXY_CONTROL ?? "/tmp/acp-live/control.json";
const ON_ERROR = process.env.PROXY_ON_ERROR ?? "passthrough"; // "passthrough" | "fail"
const ON_UNKNOWN = process.env.PROXY_ON_UNKNOWN ?? "fail"; // "fail" | "carry"

mkdirSync(RECORDS, { recursive: true });

// Caller-supplied fold rules. A rule fires on the first request whose kernel
// conversation reaches `at_conv_len`, and only once — so a Codex retry of the
// same request cannot fold twice. Nothing about *when* to compress is decided
// here beyond matching the caller's rule; the summary text is the caller's.
let rules: any[] = [];
try {
  rules = JSON.parse(readFileSync(CONTROL, "utf8")).rules ?? [];
} catch {
  rules = [];
}

// Item types this proxy knows how to carry. Anything outside the set is a
// surprise: it is never silently dropped.
const CONVERSATION_RAW_TYPES = new Set([
  "function_call",
  "function_call_output",
  "custom_tool_call",
  "custom_tool_call_output",
  "local_shell_call",
  "local_shell_call_output",
  "web_search_call",
  "reasoning",
]);
const POLICY_ROLES = new Set(["developer", "system"]);

// ---------------------------------------------------------------- acp-project
// The service's own log (stderr) goes to ACP_PROJECT_LOG when set, so the kernel
// trail is a separate file from the proxy trail.
const childStderr: any = process.env.ACP_PROJECT_LOG ? openSync(process.env.ACP_PROJECT_LOG, "a") : "inherit";
const child = Bun.spawn([BIN], { stdin: "pipe", stdout: "pipe", stderr: childStderr });

function makeLineReader(stream: ReadableStream<Uint8Array>) {
  const reader = stream.getReader();
  const dec = new TextDecoder();
  let buf = "";
  return async (): Promise<string | null> => {
    for (;;) {
      const nl = buf.indexOf("\n");
      if (nl >= 0) {
        const line = buf.slice(0, nl);
        buf = buf.slice(nl + 1);
        return line;
      }
      const { done, value } = await reader.read();
      if (done) {
        if (buf.length === 0) return null;
        const line = buf;
        buf = "";
        return line;
      }
      buf += dec.decode(value, { stream: true });
    }
  };
}

const readLine = makeLineReader(child.stdout as ReadableStream<Uint8Array>);

let busy: Promise<unknown> = Promise.resolve();
function serial<T>(fn: () => Promise<T>): Promise<T> {
  const next = busy.then(fn, fn);
  busy = next.catch(() => {});
  return next;
}

async function exchange(payload: unknown): Promise<any> {
  (child.stdin as any).write(JSON.stringify(payload) + "\n");
  (child.stdin as any).flush?.();
  const line = await readLine();
  if (line === null) throw new Error("acp-project closed stdout");
  return JSON.parse(line);
}

serial(() => exchange({ type: "ping" })).catch((e) => {
  console.error(`proxy: acp-project ping failed: ${e.message ?? e}`);
});

// ------------------------------------------------------------------ mapping
function messageParts(item: any): any[] {
  return Array.isArray(item?.content) ? item.content : [];
}
function isPlainText(part: any): boolean {
  return !!part && typeof part.text === "string" && (part.type === "input_text" || part.type === "output_text" || part.type === "text");
}
function textOf(item: any): string {
  return messageParts(item)
    .map((c: any) => (isPlainText(c) ? c.text : ""))
    .join("");
}
// A message carrying an image / refusal / other non-text part cannot be flattened
// to text without losing it. Those items are still handed to the kernel for
// ordering and covering, but they are always re-emitted as the ORIGINAL item when
// they survive, so nothing but a folded span can lose a part.
function hasNonTextParts(item: any): boolean {
  if (item?.type !== "message") return false;
  return messageParts(item).some((c: any) => !isPlainText(c));
}

function isPolicy(item: any): boolean {
  return item?.type === "message" && POLICY_ROLES.has(item.role);
}

function splitInput(input: any[]): { policy: any[]; conversation: any[]; unknown: string[]; firstConvIndex: number; nonText: number } {
  const policy: any[] = [];
  const conversation: any[] = [];
  const unknown: string[] = [];
  let nonText = 0;
  let firstConvIndex = -1;
  for (let i = 0; i < input.length; i++) {
    const item = input[i];
    const type = item?.type;
    if (isPolicy(item)) {
      if (firstConvIndex >= 0) console.error(`proxy: WARNING policy item (role=${item.role}) appears after conversation items; its position is preserved only after the projected block`);
      policy.push(item);
      continue;
    }
    if (firstConvIndex < 0) firstConvIndex = i;
    if (type === "message") {
      if (hasNonTextParts(item)) nonText++;
      conversation.push(item);
      continue;
    }
    if (CONVERSATION_RAW_TYPES.has(type)) {
      conversation.push(item);
      continue;
    }
    unknown.push(String(type));
    console.error(`proxy: UNKNOWN input item type ${JSON.stringify(type)} — carried whole, not dropped`);
    conversation.push(item);
  }
  return { policy, conversation, unknown, firstConvIndex, nonText };
}

function toMessages(conversation: any[]): any[] {
  return conversation.map((item) => {
    if (item && item.type === "message" && typeof item.role === "string") {
      return { role: item.role, text: textOf(item) };
    }
    return { role: "raw", raw: item };
  });
}

function decode(body: Buffer, encoding: string): string {
  if (encoding.includes("zstd")) return new TextDecoder().decode(Bun.zstdDecompressSync(body));
  return body.toString("utf8");
}

let ordinal = 0;

Bun.serve({
  hostname: "127.0.0.1",
  port: PORT,
  idleTimeout: 240,
  async fetch(req) {
    const url = new URL(req.url);
    if (url.pathname === "/healthz") return new Response("ok");

    const rawBody = Buffer.from(await req.arrayBuffer());
    const encoding = (req.headers.get("content-encoding") ?? "").toLowerCase();
    const headers = new Headers(req.headers);
    headers.delete("content-encoding");
    headers.delete("content-length");
    headers.delete("host");

    const forward = (body: Buffer | string, extra?: Record<string, string>) =>
      fetch(UPSTREAM + url.pathname + url.search, { method: req.method, headers, body: req.method === "GET" ? undefined : body })
        .then((up) => {
          const h = new Headers(up.headers);
          h.delete("content-length");
          if (extra) for (const [k, v] of Object.entries(extra)) h.set(k, v);
          return new Response(up.body, { status: up.status, headers: h });
        });

    if (req.method !== "POST" || url.pathname !== "/v1/responses") return forward(rawBody);

    const n = ++ordinal;
    const tag = String(n).padStart(3, "0");
    let body: any;
    try {
      body = JSON.parse(decode(rawBody, encoding));
    } catch (e) {
      console.error(`proxy: request ${n} not JSON (${(e as Error).message}); forwarding unchanged`);
      writeFileSync(join(RECORDS, `${tag}-before.json`), rawBody);
      return forward(rawBody);
    }
    if (!Array.isArray(body?.input)) {
      console.error(`proxy: request ${n} has no input[]; forwarding unchanged`);
      writeFileSync(join(RECORDS, `${tag}-before.json`), JSON.stringify(body, null, 2));
      return forward(JSON.stringify(body));
    }

    writeFileSync(join(RECORDS, `${tag}-before.json`), JSON.stringify(body, null, 2));

    const { policy, conversation, unknown, firstConvIndex, nonText } = splitInput(body.input);
    if (unknown.length > 0 && ON_UNKNOWN === "fail") {
      const meta = { ordinal: n, kind: "unknown_item_type", unknown, input_len: body.input.length };
      writeFileSync(join(RECORDS, `${tag}-meta.json`), JSON.stringify(meta, null, 2));
      console.error(`proxy: request ${n} REFUSED: unknown input item type(s) ${JSON.stringify(unknown)}`);
      return new Response(JSON.stringify({ error: { type: "acp_unknown_item_type", unknown } }), {
        status: 502,
        headers: { "content-type": "application/json" },
      });
    }

    const messages = toMessages(conversation);
    // Match the caller's rule against the conversation length; express it either
    // absolutely (`first_n`) or relative to the tail (`tail`).
    let fold: any = null;
    for (let i = 0; i < rules.length; i++) {
      const r = rules[i];
      // Exact equality, not a threshold: the fold decision must be a pure
      // function of the request body, because Codex re-POSTs an identical body
      // on any 5xx (up to 5 stream / 4 request retries) and a stateful "first
      // unused rule" would answer the retry differently.
      if (typeof r.at_conv_len === "number" && messages.length !== r.at_conv_len) continue;
      const first_n = typeof r.first_n === "number" ? r.first_n : messages.length - Number(r.tail ?? 0);
      fold = { first_n, summary: String(r.summary ?? "") };
      if (typeof r.at_conv_len === "number") fold.at_conv_len = r.at_conv_len;
      break;
    }
    let projection: any;
    try {
      projection = await serial(() => exchange(fold ? { type: "turn", messages, fold } : { type: "turn", messages }));
    } catch (e) {
      projection = { type: "error", kind: "service_call_failed", detail: String((e as Error).message ?? e) };
    }

    if (projection.type !== "projection") {
      const meta = { ordinal: n, fold, error: projection, input_len: body.input.length, path: ON_ERROR, };
      writeFileSync(join(RECORDS, `${tag}-meta.json`), JSON.stringify(meta, null, 2));
      console.error(`proxy: request ${n} REFUSED by kernel: ${projection.kind}: ${projection.detail}`);
      if (ON_ERROR === "passthrough") {
        console.error(`proxy: request ${n} -> forwarding the UNPROJECTED body (kernel state unchanged)`);
        return forward(JSON.stringify(body), { "x-acp-projection": `refused:${projection.kind}` });
      }
      return new Response(
        JSON.stringify({ error: { type: "acp_projection_refused", kind: projection.kind, message: projection.detail } }),
        { status: 502, headers: { "content-type": "application/json", "x-acp-projection": `refused:${projection.kind}` } },
      );
    }
    // Positional alignment is load-bearing: msg_ids[i] must name conversation[i].
    // If they ever disagree, reusing items by index would substitute the wrong
    // original text — refuse the rewrite instead of corrupting silently.
    const ids: number[] = Array.isArray(projection.msg_ids) ? projection.msg_ids : [];
    if (ids.length !== conversation.length) {
      const meta = {
        ordinal: n,
        fold,
        kind: "alignment_mismatch",
        msg_ids: ids.length,
        conversation: conversation.length,
        stats: projection.stats,
        path: "passthrough",
      };
      writeFileSync(join(RECORDS, `${tag}-meta.json`), JSON.stringify(meta, null, 2));
      console.error(`proxy: request ${n} REFUSED: alignment mismatch, msg_ids=${ids.length} conversation=${conversation.length}; forwarding the UNPROJECTED body`);
      return forward(JSON.stringify(body), { "x-acp-projection": "refused:alignment" });
    }

    // Re-express the projection as the original items wherever it still names one.
    const byMsg = new Map<number, any>();
    ids.forEach((id, i) => byMsg.set(id, conversation[i]));
    let reused = 0;
    let synthesised = 0;
    const rebuilt = projection.messages.map((m: any) => {
      if (typeof m.msg === "number" && byMsg.has(m.msg)) {
        reused++;
        return byMsg.get(m.msg);
      }
      synthesised++;
      // Only the summary is synthesised. It is marked as a compressed section the
      // way ACP marks its own folds, so the model does not read it as a fresh
      // user turn to answer.
      const role = m.role === "assistant" ? "assistant" : "user";
      const text = m.summary ? `[compressed conversation section] ${m.text}` : m.text;
      return { type: "message", role, content: [{ type: role === "assistant" ? "output_text" : "input_text", text }] };
    });

    // Substitute the conversation subsequence in place; policy items keep their
    // positions relative to it (a policy item that appeared between conversation
    // items can only follow the projected block, which is logged above).
    const outInput: any[] = [];
    for (let i = 0; i < body.input.length; i++) {
      if (i === firstConvIndex) outInput.push(...rebuilt);
      if (isPolicy(body.input[i])) outInput.push(body.input[i]);
    }
    if (firstConvIndex < 0) outInput.push(...rebuilt);

    const rewritten = { ...body, input: outInput };
    writeFileSync(join(RECORDS, `${tag}-after.json`), JSON.stringify(rewritten, null, 2));
    writeFileSync(
      join(RECORDS, `${tag}-meta.json`),
      JSON.stringify(
        {
          ordinal: n,
          fold,
          stats: projection.stats,
          policy_items: policy.length,
          non_text_messages: nonText,
          conversation_items: conversation.length,
          rebuilt_reused: reused,
          rebuilt_synthesised: synthesised,
          unknown_types: unknown,
          warning: projection.warning ?? null,
          messages: projection.messages.map((m: any) => ({ role: m.role, msg: m.msg ?? null, summary: !!m.summary, text: m.text })),
        },
        null,
        2,
      ),
    );
    const s = projection.stats;
    console.error(
      `proxy: request ${n} fold=${fold ? JSON.stringify(fold) : "none"} policy=${policy.length} conversation=${s.input_len}->${s.projection_len} items, ${s.input_chars}->${s.projection_chars} chars, blocks=${JSON.stringify(s.blocks)}, summaries=${s.summary_items}, refs=${s.refs_validated}/${s.refs_validated + s.refs_failed}, reused=${reused} synthesised=${synthesised}`,
    );
    // A refused fold is not a refused turn: the kernel returns the projection it
    // still stands behind, with a warning naming the fault. Surface it loudly, and
    // keep the body projected — do not fall back to the unprojected conversation.
    if (projection.warning) {
      console.error(
        `proxy: request ${n} FOLD REFUSED by kernel (${projection.warning.kind}): ${projection.warning.detail} — forwarding the CURRENT committed projection unchanged`,
      );
    }
    const tag2 = projection.warning ? `warned:${projection.warning.kind}` : "ok";
    return forward(JSON.stringify(rewritten), { "x-acp-projection": `${tag2}:${s.blocks.join(",")}:${s.projection_len}` });
  },
});

console.error(`proxy: listening on 127.0.0.1:${PORT} -> ${UPSTREAM}, rules=${JSON.stringify(rules)}, on_error=${ON_ERROR}`);

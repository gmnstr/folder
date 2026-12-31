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
// The conversation is handed to the long-lived `folder-project` service; the
// returned projection is re-expressed as the *original items*, mutated in place,
// so ids and types stay exactly as Codex sent them. Only the summary item is
// synthesised, mirroring Codex's own message shape.
//
// A fold is never decided here: control.json maps a request ordinal to the
// caller-supplied fold (or to nothing).
//
// Five outcomes are distinct on the wire, and the header names which one; the
// three failure-shaped ones follow one rule, stated below:
//   ok:<blocks>:<len>                    the projection was applied
//   warned:fold_refused:<blocks>:<len>   the fold was refused, the CURRENT
//                                        committed projection is still forwarded
//   failed:<kind>                        the kernel produced nothing usable;
//                                        fail closed with 502 unless it provably
//                                        holds no projection (see below)
//   failed:unsupported_body              the body cannot be projected at all
//                                        (not JSON, no `input[]`); under the same
//                                        rule: 502 once a projection may exist,
//                                        a labelled passthrough before that
//   mismatch:alignment                   the projection does not align with the
//                                        conversation that was sent; always fails
//                                        closed
//
// One request is handled as a sequence of named steps, each in its own function:
// forward (non-Responses traffic) → parse → split → project → check alignment →
// rebuild → splice → record → forward. `handleResponses` only sequences them.

import { mkdirSync, openSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const PORT = Number(process.env.PROXY_PORT ?? "18001");
const UPSTREAM = process.env.PROXY_UPSTREAM ?? "http://127.0.0.1:18002";
// When the upstream is a real provider, the caller's key is a placeholder: the
// proxy's key is the one that authenticates the model call, and it is never
// logged (only its presence is).
const UPSTREAM_KEY = process.env.PROXY_UPSTREAM_KEY ?? "";
const BIN = process.env.FOLDER_PROJECT_BIN ?? "/tmp/acp-live/bin/folder-project";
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

// ---------------------------------------------------------------- folder-project
// The service's own log (stderr) goes to FOLDER_PROJECT_LOG when set, so the kernel
// trail is a separate file from the proxy trail.
const childStderr: any = process.env.FOLDER_PROJECT_LOG ? openSync(process.env.FOLDER_PROJECT_LOG, "a") : "inherit";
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
  if (line === null) throw new Error("folder-project closed stdout");
  return JSON.parse(line);
}

serial(() => exchange({ type: "ping" })).catch((e) => {
  console.error(`proxy: folder-project ping failed: ${e.message ?? e}`);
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

// ---------------------------------------------------------------- forwarding
// Everything the per-request helpers need from the inbound request: the method
// and URL to mirror, and the hop headers already stripped.
interface Ctx {
  req: Request;
  url: URL;
  headers: Headers;
}

function forwardHeaders(inbound: Headers): Headers {
  const headers = new Headers(inbound);
  headers.delete("content-encoding");
  headers.delete("content-length");
  headers.delete("host");
  if (UPSTREAM_KEY) headers.set("authorization", `Bearer ${UPSTREAM_KEY}`);
  return headers;
}

function forward(ctx: Ctx, body: Buffer | string, extra?: Record<string, string>): Promise<Response> {
  return fetch(UPSTREAM + ctx.url.pathname + ctx.url.search, {
    method: ctx.req.method,
    headers: ctx.headers,
    body: ctx.req.method === "GET" ? undefined : body,
  }).then((up) => {
    const h = new Headers(up.headers);
    h.delete("content-length");
    if (extra) for (const [k, v] of Object.entries(extra)) h.set(k, v);
    return new Response(up.body, { status: up.status, headers: h });
  });
}

function writeRecord(tag: string, suffix: string, value: unknown) {
  writeFileSync(join(RECORDS, `${tag}-${suffix}.json`), JSON.stringify(value, null, 2));
}

// ---------------------------------------------------------------- one request
let ordinal = 0;

// A committed projection cannot be recovered from the log: only the kernel can
// re-render it. So once the kernel *may* hold one, forwarding the caller's
// unprojected body would hand the model a conversation the kernel has already
// replaced — the fold committed, its summary gone from the model's view.
//
// The flag is raised before dispatching a turn that carries a fold (that fold
// may commit even if the reply is lost) and as soon as a `projection` reply is
// parsed. It is deliberately never cleared: memory of one commit is permanent
// for this process.
let kernelMayHoldProjection = false;

type ParsedBody =
  | { ok: true; body: any }
  | { ok: false; reason: "not_json" | "no_input"; record: Buffer | string; forwardBody: Buffer | string };

// A body that is not JSON, or has no `input[]`, is not ours to rewrite. Which
// of the two it is matters for the record, not for the decision: neither was
// ever projected, so before a commit the body is forwarded unchanged.
function parseRequestBody(rawBody: Buffer, encoding: string, n: number): ParsedBody {
  let body: any;
  try {
    body = JSON.parse(decode(rawBody, encoding));
  } catch (e) {
    console.error(`proxy: request ${n} not JSON (${(e as Error).message})`);
    return { ok: false, reason: "not_json", record: rawBody, forwardBody: rawBody };
  }
  if (!Array.isArray(body?.input)) {
    console.error(`proxy: request ${n} has no input[]`);
    return { ok: false, reason: "no_input", record: JSON.stringify(body, null, 2), forwardBody: JSON.stringify(body) };
  }
  return { ok: true, body };
}

// The same rule the kernel's own failures obey, applied before the kernel is
// even asked: forwarding a body we cannot project discards whatever projection
// is committed, so once the kernel may hold one this fails closed with no
// upstream request. Before that, it is the same labelled degradation as a
// service failure: only `PROXY_ON_ERROR=passthrough` may forward the raw body,
// because `fail` means "never hand the caller's unprojected log upstream".
// The raw body is recorded on both paths, so the audit trail has the exact bytes.
function unsupportedBody(ctx: Ctx, n: number, tag: string, parsed: Extract<ParsedBody, { ok: false }>): Promise<Response> | Response {
  const verdict = "failed:unsupported_body";
  writeFileSync(join(RECORDS, `${tag}-before.json`), parsed.record);
  const degraded = !kernelMayHoldProjection && ON_ERROR === "passthrough";
  writeRecord(tag, "meta", { ordinal: n, kind: "unsupported_body", reason: parsed.reason, verdict, path: degraded ? "passthrough" : "fail-closed" });
  console.error(`proxy: request ${n} UNSUPPORTED BODY (${parsed.reason}): ${degraded ? "kernel holds no projection, forwarding unchanged" : "failing closed (a projection may be committed, or ON_ERROR=fail)"} (${verdict})`);
  return degraded
    ? forward(ctx, parsed.forwardBody, { "x-folder-projection": verdict })
    : failClosed({ type: "acp_unsupported_body", reason: parsed.reason }, verdict);
}

// An unknown item type is refused loudly (PROXY_ON_UNKNOWN=fail) rather than
// carried into a projection whose shape we cannot vouch for.
function refuseUnknownItem(n: number, tag: string, split: { unknown: string[] }, body: any): Response | null {
  if (split.unknown.length === 0 || ON_UNKNOWN !== "fail") return null;
  const meta = { ordinal: n, kind: "unknown_item_type", unknown: split.unknown, input_len: body.input.length };
  writeRecord(tag, "meta", meta);
  console.error(`proxy: request ${n} REFUSED: unknown input item type(s) ${JSON.stringify(split.unknown)}`);
  return new Response(JSON.stringify({ error: { type: "acp_unknown_item_type", unknown: split.unknown } }), {
    status: 502,
    headers: { "content-type": "application/json" },
  });
}

// Match the caller's rule against the conversation length; express it either
// absolutely (`first_n`) or relative to the tail (`tail`).
function matchFold(messages: any[]): any {
  for (let i = 0; i < rules.length; i++) {
    const r = rules[i];
    // Exact equality, not a threshold: the fold decision must be a pure
    // function of the request body, because Codex re-POSTs an identical body
    // on any 5xx (up to 5 stream / 4 request retries) and a stateful "first
    // unused rule" would answer the retry differently.
    if (typeof r.at_conv_len === "number" && messages.length !== r.at_conv_len) continue;
    const first_n = typeof r.first_n === "number" ? r.first_n : messages.length - Number(r.tail ?? 0);
    const fold: any = { first_n, summary: String(r.summary ?? "") };
    if (typeof r.at_conv_len === "number") fold.at_conv_len = r.at_conv_len;
    return fold;
  }
  return null;
}

// One serialized exchange with the kernel. A dead service is an error result,
// not a thrown turn. A turn carrying a fold may commit before its reply is
// lost, so the kernel is marked as possibly holding a projection from the
// moment the turn is dispatched.
async function projectTurn(messages: any[], fold: any): Promise<any> {
  if (fold) kernelMayHoldProjection = true;
  try {
    return await serial(() => exchange(fold ? { type: "turn", messages, fold } : { type: "turn", messages }));
  } catch (e) {
    return { type: "error", kind: "service_call_failed", detail: String((e as Error).message ?? e) };
  }
}

// The one 502 shape used by every fail-closed verdict.
function failClosed(error: any, verdict: string): Response {
  return new Response(JSON.stringify({ error }), {
    status: 502,
    headers: { "content-type": "application/json", "x-folder-projection": verdict },
  });
}

// The kernel produced no projection at all: the service died, or it answered
// with an error. That is a FAILURE, not a fold refusal — nothing was decided
// about the caller's fold. Record the exact fault, then decide the path:
// forward the raw log only when the kernel provably holds nothing (first
// request, no fold yet); otherwise fail closed, because a projection may
// already be committed and the log is no longer what the kernel stands behind.
function failProjection(ctx: Ctx, n: number, tag: string, body: any, fold: any, projection: any): Promise<Response> | Response {
  const kind = String(projection?.kind ?? "unknown");
  const detail = String(projection?.detail ?? "no detail");
  const verdict = `failed:${kind}`;
  const degraded = !kernelMayHoldProjection && ON_ERROR === "passthrough";
  const path = degraded ? "passthrough" : "fail-closed";
  writeRecord(tag, "meta", { ordinal: n, fold, error: projection, input_len: body.input.length, verdict, path });
  console.error(`proxy: request ${n} PROJECTION FAILED (${kind}): ${detail}; path=${path}`);
  if (!degraded) return failClosed({ type: "acp_projection_failed", kind, message: detail }, verdict);
  console.error(`proxy: request ${n} DEGRADED — kernel holds no projection yet, forwarding the UNPROJECTED body (${verdict})`);
  return forward(ctx, JSON.stringify(body), { "x-folder-projection": verdict });
}

// The kernel allocates ids monotonically and never repeats one; a reordered or
// duplicated list would let the rebuild substitute the wrong original text.
function strictlyIncreasing(ids: number[]): boolean {
  return ids.every((id, i) => Number.isInteger(id) && (i === 0 || id > ids[i - 1]));
}

// Every message that names a conversation item must name one `msg_ids` lists.
// A `msg` outside the list would be synthesised by rebuildItems as a fresh
// message, i.e. the model would see text the kernel never retained.
function refsResolvable(messages: any[], ids: number[]): boolean {
  const known = new Set(ids);
  return messages.every((m: any) => m?.msg == null || (Number.isInteger(m.msg) && known.has(m.msg)));
}

// Positional alignment is load-bearing: msg_ids[i] must name conversation[i],
// the answer must have the shape we rewrite, and every reference in it must
// resolve. Returns the first fault, or null.
function alignmentReason(projection: any, conversation: any[]): string | null {
  if (!Array.isArray(projection.messages) || !Array.isArray(projection.msg_ids)) return "shape";
  const ids: number[] = projection.msg_ids;
  if (ids.length !== conversation.length) return "length";
  if (!strictlyIncreasing(ids)) return "monotonic";
  if (!refsResolvable(projection.messages, ids)) return "unknown_ref";
  return null;
}

type Alignment = { ok: true; ids: number[] } | { ok: false; reason: string };

function alignIds(projection: any, conversation: any[]): Alignment {
  const reason = alignmentReason(projection, conversation);
  return reason === null ? { ok: true, ids: projection.msg_ids } : { ok: false, reason };
}

// The kernel's answer cannot be laid over the request we sent. There is no safe
// body to forward: the raw log is not what the kernel stands behind, and a
// guessed rewrite would splice the wrong text. This is its own verdict, and it
// always fails closed.
function mismatchProjection(n: number, tag: string, fold: any, projection: any, conversation: any[], reason: string): Response {
  const ids: number[] = Array.isArray(projection?.msg_ids) ? projection.msg_ids : [];
  const monotonic = strictlyIncreasing(ids);
  writeRecord(tag, "meta", {
    ordinal: n,
    fold,
    kind: "alignment_mismatch",
    reason,
    msg_ids: ids.length,
    conversation: conversation.length,
    monotonic,
    stats: projection?.stats,
    verdict: "mismatch:alignment",
    path: "fail-closed",
  });
  console.error(`proxy: request ${n} ALIGNMENT MISMATCH (${reason}): msg_ids=${ids.length} conversation=${conversation.length}; failing closed`);
  return failClosed(
    { type: "acp_projection_mismatch", reason, msg_ids: ids.length, conversation: conversation.length, monotonic },
    "mismatch:alignment",
  );
}

// Re-express the projection as the original items wherever it still names one.
// `ids[i]` names `conversation[i]`, so the map is built from that pairing only.
function rebuildItems(projection: any, ids: number[], conversation: any[]): { rebuilt: any[]; reused: number; synthesised: number } {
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
  return { rebuilt, reused, synthesised };
}

// Substitute the conversation subsequence in place; policy items keep their
// positions relative to it (a policy item that appeared between conversation
// items can only follow the projected block, which is logged by splitInput).
// Nothing is hoisted: input[0] is Codex's developer preamble and structural.
function spliceProjection(input: any[], firstConvIndex: number, rebuilt: any[]): any[] {
  const outInput: any[] = [];
  for (let i = 0; i < input.length; i++) {
    if (i === firstConvIndex) outInput.push(...rebuilt);
    if (isPolicy(input[i])) outInput.push(input[i]);
  }
  if (firstConvIndex < 0) outInput.push(...rebuilt);
  return outInput;
}

// Record the rewritten body and the per-request meta, log the one-line audit
// report, surface a refused fold, and forward with the projection header.
function finishProjection(
  ctx: Ctx,
  n: number,
  tag: string,
  body: any,
  split: { policy: any[]; conversation: any[]; nonText: number; firstConvIndex: number; unknown: string[] },
  fold: any,
  projection: any,
  rebuilt: { rebuilt: any[]; reused: number; synthesised: number },
): Promise<Response> {
  // A refused fold is not a refused turn: the kernel returns the projection it
  // still stands behind, with a warning naming the fault. That is a distinct
  // verdict from success and from failure, and the body stays projected.
  const verdict = projection.warning ? `warned:${projection.warning.kind}` : "ok";
  const rewritten = { ...body, input: spliceProjection(body.input, split.firstConvIndex, rebuilt.rebuilt) };
  writeRecord(tag, "after", rewritten);
  writeRecord(tag, "meta", {
    ordinal: n,
    fold,
    stats: projection.stats,
    policy_items: split.policy.length,
    non_text_messages: split.nonText,
    conversation_items: split.conversation.length,
    rebuilt_reused: rebuilt.reused,
    rebuilt_synthesised: rebuilt.synthesised,
    unknown_types: split.unknown,
    warning: projection.warning ?? null,
    verdict,
    path: "projected",
    messages: projection.messages.map((m: any) => ({ role: m.role, msg: m.msg ?? null, summary: !!m.summary, text: m.text })),
  });
  const s = projection.stats;
  console.error(
    `proxy: request ${n} fold=${fold ? JSON.stringify(fold) : "none"} policy=${split.policy.length} conversation=${s.input_len}->${s.projection_len} items, ${s.input_chars}->${s.projection_chars} chars, blocks=${JSON.stringify(s.blocks)}, summaries=${s.summary_items}, refs=${s.refs_validated}/${s.refs_validated + s.refs_failed}, reused=${rebuilt.reused} synthesised=${rebuilt.synthesised}`,
  );
  if (projection.warning) {
    console.error(
      `proxy: request ${n} FOLD REFUSED by kernel (${projection.warning.kind}): ${projection.warning.detail} — forwarding the CURRENT committed projection unchanged`,
    );
  }
  return forward(ctx, JSON.stringify(rewritten), { "x-folder-projection": `${verdict}:${s.blocks.join(",")}:${s.projection_len}` });
}

// Sequence the steps of one /v1/responses request. Each step either produces a
// finished response or hands the next step its output.
async function handleResponses(ctx: Ctx, rawBody: Buffer, encoding: string): Promise<Response> {
  const n = ++ordinal;
  const tag = String(n).padStart(3, "0");
  const parsed = parseRequestBody(rawBody, encoding, n);
  if (!parsed.ok) return unsupportedBody(ctx, n, tag, parsed);
  const body = parsed.body;
  writeRecord(tag, "before", body);
  const split = splitInput(body.input);
  const unknownRefusal = refuseUnknownItem(n, tag, split, body);
  if (unknownRefusal) return unknownRefusal;
  const messages = toMessages(split.conversation);
  const fold = matchFold(messages);
  const projection = await projectTurn(messages, fold);
  if (projection?.type !== "projection") return failProjection(ctx, n, tag, body, fold, projection);
  // From here the kernel holds something it can re-render: the raw log is no
  // longer a safe fallback for this process, whatever happens next.
  kernelMayHoldProjection = true;
  const aligned = alignIds(projection, split.conversation);
  if (!aligned.ok) return mismatchProjection(n, tag, fold, projection, split.conversation, aligned.reason);
  const rebuilt = rebuildItems(projection, aligned.ids, split.conversation);
  return finishProjection(ctx, n, tag, body, split, fold, projection, rebuilt);
}

Bun.serve({
  hostname: "127.0.0.1",
  port: PORT,
  idleTimeout: 240,
  async fetch(req) {
    const url = new URL(req.url);
    if (url.pathname === "/healthz") return new Response("ok");

    const ctx: Ctx = { req, url, headers: forwardHeaders(req.headers) };
    const rawBody = Buffer.from(await req.arrayBuffer());
    const encoding = (req.headers.get("content-encoding") ?? "").toLowerCase();
    if (req.method !== "POST" || url.pathname !== "/v1/responses") return forward(ctx, rawBody);
    return handleResponses(ctx, rawBody, encoding);
  },
});

console.error(`proxy: listening on 127.0.0.1:${PORT} -> ${UPSTREAM}, rules=${JSON.stringify(rules)}, on_error=${ON_ERROR}`);

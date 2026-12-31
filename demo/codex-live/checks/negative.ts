// negative — the discriminating tests for proxy.ts's failure taxonomy.
//
// Every case starts the REAL mock (mock/mock.ts) and the REAL proxy
// (proxy/proxy.ts) against a scripted kernel (checks/fake-project.sh), presses
// the proxy over HTTP, and looks at what actually went on the wire and at what
// the mock received. Nothing here stubs the code under test: the only synthetic
// part is the kernel's answer, because the real one cannot be made to fail on
// demand without rebuilding it.
//
//   bun checks/negative.ts            # all cases, PASS/FAIL per check
//   PROXY_TS=/path/to/proxy.ts bun checks/negative.ts   # same cases, other proxy
//
// Exit 0 when every check passed, 1 when any failed. The PROXY_TS override
// exists to run this suite against an older proxy and see it fail; it is not
// used by run.sh.

import { chmodSync, cpSync, existsSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const DEMO = join(import.meta.dir, "..");
const PROXY = process.env.PROXY_TS ?? join(DEMO, "proxy/proxy.ts");
const FAKE = join(DEMO, "checks/fake-project.sh");
const BASE = "/tmp/work/acp-live-negatives";

let failed = 0;
let nextPort = 18011;

function check(ok: boolean, message: string): void {
  console.log(`${ok ? "PASS" : "FAIL"} ${message}`);
  if (!ok) failed++;
}

// ------------------------------------------------------------------ fixtures
// A conversation is Responses-API input items, exactly as Codex sends them.
function convo(texts: string[]): any[] {
  return texts.map((text) => ({ type: "message", role: "user", content: [{ type: "input_text", text }] }));
}

function turnBody(texts: string[]): any {
  return { model: "mock-model", input: convo(texts), stream: false };
}

interface StatsOpts {
  blocks: number[];
  len: number;
  input: number;
  history?: number;
}

function statsOf(o: StatsOpts): any {
  return {
    input_len: o.input,
    input_chars: 200,
    appended: 0,
    history_len: o.history ?? o.input,
    history_chars: 200,
    projection_len: o.len,
    projection_chars: 200,
    summary_items: o.blocks.length,
    blocks: o.blocks,
    refs_validated: o.input,
    refs_failed: 0,
    epoch: 1,
    history_rev: 1,
    kernel_rev: 1,
    commit_rev: 1,
    turn: 1,
  };
}

const SUMMARY_ITEM = { role: "user", text: "[acp projected summary block 1] FOLDED-SUMMARY-TEXT", summary: true, block: 1 };
const KEPT_ITEM = { msg: 2, role: "user", text: "second question" };

// A projection for a 2-item conversation folded down to summary + one message.
function projection2(extra?: any): any {
  return {
    type: "projection",
    messages: [{ ...SUMMARY_ITEM }, { ...KEPT_ITEM }],
    msg_ids: [1, 2],
    stats: statsOf({ blocks: [1], len: 2, input: 2 }),
    ...(extra ?? {}),
  };
}

const SERVICE_ERROR = { type: "error", kind: "service_call_failed", detail: "simulated service fault" };
const FOLD_RULE = { at_conv_len: 2, first_n: 1, summary: "FOLDED-SUMMARY-TEXT" };

// -------------------------------------------------------------------- stacks
interface Stack {
  dir: string;
  mockRecords: string;
  mockPort: number;
  proxyPort: number;
  children: any[];
}

interface StackOpts {
  steps: any[];
  control?: any;
  onError?: string;
  upstream?: string;
  proxyKey?: string;
}

function stop(stack: Stack): void {
  for (const child of stack.children) {
    try {
      child.kill();
    } catch {
      // already gone
    }
  }
}

async function waitHealthy(port: number): Promise<boolean> {
  for (let i = 0; i < 120; i++) {
    try {
      const res = await fetch(`http://127.0.0.1:${port}/healthz`);
      if (res.ok) return true;
    } catch {
      // not listening yet
    }
    await Bun.sleep(50);
  }
  return false;
}

// Everything a case needs on disk: its kernel steps, its control rules, and
// three directories for the proxy's, the kernel's and the mock's own trails.
function prepareDir(name: string, opts: StackOpts): { dir: string; steps: string; mockRecords: string } {
  const dir = join(BASE, name);
  rmSync(dir, { recursive: true, force: true });
  const steps = join(dir, "steps");
  const mockRecords = join(dir, "mock");
  for (const d of [steps, mockRecords, join(dir, "requests")]) mkdirSync(d, { recursive: true });
  opts.steps.forEach((step, i) => writeFileSync(join(steps, `${i + 1}.json`), `${JSON.stringify(step)}\n`));
  writeFileSync(join(dir, "control.json"), `${JSON.stringify(opts.control ?? { rules: [] })}\n`);
  return { dir, steps, mockRecords };
}

async function startStack(name: string, opts: StackOpts): Promise<Stack> {
  const { dir, steps, mockRecords } = prepareDir(name, opts);
  const mockPort = nextPort++;
  const proxyPort = nextPort++;
  const children: any[] = [];
  const mock = Bun.spawn(["bun", join(DEMO, "mock/mock.ts")], {
    env: { ...process.env, MOCK_PORT: String(mockPort), MOCK_RECORDS: mockRecords, MOCK_TOOL_TURN: "0" },
    stdout: "ignore",
    stderr: "inherit",
  });
  children.push(mock);
  const proxy = Bun.spawn(["bun", PROXY], {
    env: {
      ...process.env,
      PROXY_PORT: String(proxyPort),
      PROXY_UPSTREAM: opts.upstream ?? `http://127.0.0.1:${mockPort}`,
      PROXY_UPSTREAM_KEY: opts.proxyKey ?? "",
      FOLDER_PROJECT_BIN: FAKE,
      FAKE_DIR: steps,
      PROXY_RECORDS: join(dir, "requests"),
      PROXY_CONTROL: join(dir, "control.json"),
      FOLDER_PROJECT_LOG: join(dir, "folder-project.log"),
      PROXY_ON_ERROR: opts.onError ?? "fail",
      PROXY_ON_UNKNOWN: "fail",
    },
    stdout: "ignore",
    stderr: "pipe",
  });
  children.push(proxy);
  const stack: Stack = { dir, mockRecords, mockPort, proxyPort, children };
  // Wait for the upstream before the proxy: the proxy binds its own port in a
  // few milliseconds and would happily answer /healthz while a request to the
  // mock is still a connection refusal — which surfaces as a header-less 500
  // and looks exactly like a proxy defect.
  if (!(await waitHealthy(mockPort))) {
    stop(stack);
    throw new Error(`stack ${name}: the mock upstream did not come up on ${mockPort}`);
  }
  if (!(await waitHealthy(proxyPort))) {
    const why = await new Response(proxy.stderr as ReadableStream).text();
    stop(stack);
    throw new Error(`stack ${name} did not come up: ${why.trim() || "no stderr"}`);
  }
  return stack;
}

// ------------------------------------------------------------------- driving
interface Reply {
  status: number;
  header: string | null;
  text: string;
}

async function post(port: number, body: any, headers: Record<string, string> = {}): Promise<Reply> {
  const res = await fetch(`http://127.0.0.1:${port}/v1/responses`, {
    method: "POST",
    headers: { "content-type": "application/json", ...headers },
    body: JSON.stringify(body),
  });
  return { status: res.status, header: res.headers.get("x-folder-projection"), text: await res.text() };
}

// The same POST with bytes the proxy cannot parse — a truncated JSON object is
// what a client sees when its own serialisation breaks mid-write.
async function postRaw(port: number, body: string): Promise<Reply> {
  const res = await fetch(`http://127.0.0.1:${port}/v1/responses`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body,
  });
  return { status: res.status, header: res.headers.get("x-folder-projection"), text: await res.text() };
}

// What the upstream mock actually received — the only truth about the wire.
function mockRecord(stack: Stack, n: number): any {
  const path = join(stack.mockRecords, `${String(n).padStart(3, "0")}.json`);
  if (!existsSync(path)) return null;
  return JSON.parse(readFileSync(path, "utf8")).body;
}

function mockCount(stack: Stack): number {
  if (!existsSync(stack.mockRecords)) return 0;
  return readdirSync(stack.mockRecords).filter((n) => /^\d{3}\.json$/.test(n)).length;
}

// -------------------------------------------------------------------- cases
// A refused fold is a projection the kernel still stands behind, so ON_ERROR
// must not touch it. Same fixture and same three expectations under two
// settings of the variable, so the pair differs only in what the variable says:
// ON_ERROR=fail must not turn a refusal into a fault or a passthrough.
async function refusedFold(tag: string, name: string, onError: string): Promise<void> {
  const stack = await startStack(name, {
    steps: [projection2({ warning: { kind: "fold_refused", detail: "prepare refused: OverlapsCommitted { at: MsgId(1), block: BlockId(1) }" } })],
    control: { rules: [FOLD_RULE] },
    onError,
  });
  try {
    const reply = await post(stack.proxyPort, turnBody(["purple-lantern-77 first question", "second question"]));
    const sent = JSON.stringify(mockRecord(stack, 1));
    check(reply.status === 200, `${tag}: HTTP 200 (${reply.status})`);
    check(reply.header === "warned:fold_refused:1:2", `${tag}: header warned:fold_refused:1:2 (${reply.header})`);
    check(sent.includes("FOLDED-SUMMARY-TEXT"), `${tag}: the forwarded body carries the summary`);
    check(!sent.includes("purple-lantern-77"), `${tag}: the forwarded body has no folded text`);
    check(mockCount(stack) === 1, `${tag}: the model was asked once (${mockCount(stack)})`);
  } finally {
    stop(stack);
  }
}

function case1(): Promise<void> {
  return refusedFold("case1 fold refusal is not a failure", "c1", "passthrough");
}

function case10(): Promise<void> {
  return refusedFold("case10 a refused fold is unaffected by ON_ERROR=fail", "c10", "fail");
}

async function case2(): Promise<void> {
  const tag = "case2 service failure after a commit fails closed";
  const stack = await startStack("c2", { steps: [projection2(), SERVICE_ERROR], control: { rules: [FOLD_RULE] }, onError: "passthrough" });
  try {
    const first = await post(stack.proxyPort, turnBody(["purple-lantern-77 first question", "second question"]));
    check(first.status === 200 && first.header === "ok:1:2", `${tag}: step 1 projected (${first.status} ${first.header})`);
    const second = await post(stack.proxyPort, turnBody(["purple-lantern-77 first question", "second question", "third", "fourth"]));
    check(second.status === 502, `${tag}: HTTP 502 (${second.status})`);
    check(second.header === "failed:service_call_failed", `${tag}: header failed:service_call_failed (${second.header})`);
    check(mockCount(stack) === 1, `${tag}: the model was still asked once (${mockCount(stack)})`);
    check(!second.text.includes("purple-lantern-77"), `${tag}: the response leaks no conversation text`);
  } finally {
    stop(stack);
  }
}

async function case3(): Promise<void> {
  const tag = "case3 transport death after a commit fails closed";
  // One step only: on the second turn the fake exits, closing stdout.
  const stack = await startStack("c3", { steps: [projection2()], control: { rules: [FOLD_RULE] }, onError: "passthrough" });
  try {
    const first = await post(stack.proxyPort, turnBody(["purple-lantern-77 first question", "second question"]));
    check(first.status === 200 && first.header === "ok:1:2", `${tag}: step 1 projected (${first.status} ${first.header})`);
    const second = await post(stack.proxyPort, turnBody(["purple-lantern-77 first question", "second question", "third", "fourth"]));
    check(second.status === 502, `${tag}: HTTP 502 (${second.status})`);
    check(second.header === "failed:service_call_failed", `${tag}: header failed:service_call_failed (${second.header})`);
    check(mockCount(stack) === 1, `${tag}: the model was still asked once (${mockCount(stack)})`);
  } finally {
    stop(stack);
  }
}

async function case4(): Promise<void> {
  const tag = "case4 the retry still gets the committed projection";
  const stack = await startStack("c4", { steps: [projection2(), SERVICE_ERROR, projection2()], control: { rules: [FOLD_RULE] }, onError: "passthrough" });
  try {
    const body = turnBody(["purple-lantern-77 first question", "second question"]);
    const one = await post(stack.proxyPort, body);
    const two = await post(stack.proxyPort, body);
    const three = await post(stack.proxyPort, body);
    check(one.status === 200 && two.status === 502 && three.status === 200, `${tag}: 200, 502, 200 (${one.status}, ${two.status}, ${three.status})`);
    check(three.header === one.header, `${tag}: the third header matches the first (${three.header} vs ${one.header})`);
    check(Bun.deepEquals(mockRecord(stack, 2), mockRecord(stack, 1)), `${tag}: the third forwarded body is equal to the first`);
    check(mockCount(stack) === 2, `${tag}: the model was asked twice (${mockCount(stack)})`);
  } finally {
    stop(stack);
  }
}

async function case5(): Promise<void> {
  const tag = "case5 alignment mismatch is its own verdict";
  const dup = await startStack("c5a", { steps: [{ ...projection2(), msg_ids: [1, 1] }], control: { rules: [] }, onError: "passthrough" });
  try {
    const reply = await post(dup.proxyPort, turnBody(["first question", "second question"]));
    check(reply.status === 502 && reply.header === "mismatch:alignment", `${tag} (duplicate id): 502 mismatch:alignment (${reply.status} ${reply.header})`);
    check(mockCount(dup) === 0, `${tag} (duplicate id): nothing was forwarded (${mockCount(dup)})`);
  } finally {
    stop(dup);
  }
  const unknown = await startStack("c5b", { steps: [{ ...projection2(), messages: [{ msg: 1, role: "user", text: "a" }, { msg: 9, role: "user", text: "b" }] }], control: { rules: [] }, onError: "passthrough" });
  try {
    const reply = await post(unknown.proxyPort, turnBody(["first question", "second question"]));
    check(reply.status === 502 && reply.header === "mismatch:alignment", `${tag} (unknown ref): 502 mismatch:alignment (${reply.status} ${reply.header})`);
    check(mockCount(unknown) === 0, `${tag} (unknown ref): nothing was forwarded (${mockCount(unknown)})`);
  } finally {
    stop(unknown);
  }
}

async function case6(): Promise<void> {
  const tag = "case6 nothing committed is a labelled passthrough";
  const stack = await startStack("c6", { steps: [SERVICE_ERROR], control: { rules: [] }, onError: "passthrough" });
  try {
    const body = turnBody(["first question", "second question"]);
    const reply = await post(stack.proxyPort, body);
    check(reply.status === 200, `${tag}: HTTP 200 (${reply.status})`);
    check(reply.header === "failed:service_call_failed", `${tag}: header failed:service_call_failed (${reply.header})`);
    check(Bun.deepEquals(mockRecord(stack, 1), body), `${tag}: the forwarded body is the request body`);
    check(mockCount(stack) === 1, `${tag}: the model was asked once (${mockCount(stack)})`);
  } finally {
    stop(stack);
  }
}

// -------------------------------------------------------------------- case 7
function fixture(lastBlocks: number[]): string {
  const line = (blocks: number[], history: number) =>
    JSON.stringify({
      type: "projection",
      messages: [
        { msg: 1, role: "user", text: "a" },
        { msg: 2, role: "user", text: "b" },
      ],
      msg_ids: [1, 2],
      stats: statsOf({ blocks, len: 2, input: 2, history }),
    });
  const replayLog = "turn 4: REPLAY identical body -> cached projection, history untouched";
  return [line([], 2), line([1], 4), line([1], 4), line(lastBlocks, 6), replayLog].join("\n") + "\n";
}

// A fake folder-project that answers from a baked-in transcript instead of a
// kernel. retry-check.sh only ever pipes into it, so `cat` is the whole service.
function writeBin(path: string, lastBlocks: number[]): void {
  const transcript = fixture(lastBlocks)
    .split("\n")
    .filter((l) => l.startsWith("{"))
    .join("\n");
  writeFileSync(path, `#!/usr/bin/env bash\ncat <<'FIXTURE'\n${transcript}\nFIXTURE\necho 'turn 4: REPLAY identical body -> cached projection, history untouched' >&2\n`);
  chmodSync(path, 0o755);
}

interface Run {
  code: number;
  out: string;
  err: string;
}

async function runScript(script: string, out: string, env?: Record<string, string>): Promise<Run> {
  const proc = Bun.spawn(["bash", script, out], { env: { ...process.env, ...env }, stdout: "pipe", stderr: "pipe" });
  const code = await proc.exited;
  return { code, out: await new Response(proc.stdout as ReadableStream).text(), err: await new Response(proc.stderr as ReadableStream).text() };
}

// A retry-check.sh whose ROOT is not /tmp/acp-live must find its own binary and
// its own assertions; and a failed assertion must reach the caller's exit code.
async function case7(): Promise<void> {
  const tag = "case7 retry-check honours ROOT and propagates failure";
  const rootA = join(BASE, "root-a");
  rmSync(rootA, { recursive: true, force: true });
  for (const d of ["bin", "checks"]) mkdirSync(join(rootA, d), { recursive: true });
  cpSync(join(DEMO, "retry-check.sh"), join(rootA, "retry-check.sh"));
  cpSync(join(DEMO, "checks/verify.ts"), join(rootA, "checks/verify.ts"));
  const script = join(rootA, "retry-check.sh");
  const outDir = join(BASE, "c7-out");
  mkdirSync(outDir, { recursive: true });

  writeBin(join(rootA, "bin/folder-project"), [1]);
  const good = await runScript(script, outDir);
  check(good.code === 0, `${tag}: a correct transcript exits 0 (${good.code})`);
  check(good.out.includes("RETRY-CHECK: PASS"), `${tag}: prints RETRY-CHECK: PASS`);

  writeBin(join(rootA, "bin/folder-project"), [2]);
  const bad = await runScript(script, outDir);
  check(bad.code !== 0, `${tag}: a failed assertion exits nonzero (${bad.code})`);
  check(bad.out.includes("RETRY-CHECK: FAIL"), `${tag}: prints RETRY-CHECK: FAIL`);
  check(bad.out.includes("block 1 survives"), `${tag}: the failing check is the one named`);

  const missing = await runScript(script, outDir, { FOLDER_PROJECT_BIN: "/nonexistent/folder-project" });
  check(missing.code === 2, `${tag}: a missing binary exits 2 (${missing.code})`);
  check(missing.err.includes("FATAL") && missing.err.includes("FOLDER_PROJECT_BIN"), `${tag}: names the path and the override`);
}

// --------------------------------------------------------------- case 8/9/10
function metaAt(dir: string, n: number): any {
  const path = join(dir, "requests", `${String(n).padStart(3, "0")}-meta.json`);
  if (!existsSync(path)) return null;
  return JSON.parse(readFileSync(path, "utf8"));
}

// `mismatch:alignment` is only actionable if the meta says which invariant
// broke; shape and length are the two the duplicate/unknown-ref cases miss.
async function case8(): Promise<void> {
  const tag = "case8 alignment names the broken invariant";
  const variants: [string, any, string][] = [
    ["shape", { type: "projection", messages: "not-an-array", msg_ids: [1, 2], stats: statsOf({ blocks: [], len: 2, input: 2 }) }, "shape"],
    ["length", { ...projection2(), msg_ids: [1] }, "length"],
  ];
  for (const [name, projection, reason] of variants) {
    const stack = await startStack(`c8-${name}`, { steps: [projection], control: { rules: [] }, onError: "passthrough" });
    try {
      const reply = await post(stack.proxyPort, turnBody(["first question", "second question"]));
      const meta = metaAt(stack.dir, 1);
      check(reply.status === 502 && reply.header === "mismatch:alignment", `${tag} (${name}): 502 mismatch:alignment (${reply.status} ${reply.header})`);
      check(meta?.reason === reason, `${tag} (${name}): meta reason ${reason} (${meta?.reason})`);
      check(mockCount(stack) === 0, `${tag} (${name}): nothing was forwarded (${mockCount(stack)})`);
    } finally {
      stop(stack);
    }
  }
}

// ON_ERROR governs only the degraded path; its default must fail closed even
// on a first request, instead of forwarding the raw body.
async function case9(): Promise<void> {
  const tag = "case9 ON_ERROR=fail fails a first request instead of passing it through";
  const stack = await startStack("c9", { steps: [SERVICE_ERROR], control: { rules: [] } });
  try {
    const reply = await post(stack.proxyPort, turnBody(["first question", "second question"]));
    const meta = metaAt(stack.dir, 1);
    check(reply.status === 502 && reply.header === "failed:service_call_failed", `${tag}: 502 failed:service_call_failed (${reply.status} ${reply.header})`);
    check(meta?.path === "fail-closed", `${tag}: meta path fail-closed (${meta?.path})`);
    check(mockCount(stack) === 0, `${tag}: nothing was forwarded (${mockCount(stack)})`);
  } finally {
    stop(stack);
  }
}

// Codex sends a placeholder key; a real provider needs the run's own. The
// upstream here echoes what it received, so the assertion is about the wire,
// not about the proxy's intent. A proxy without PROXY_UPSTREAM_KEY support
// forwards the placeholder and fails the second check.
async function case11(): Promise<void> {
  const tag = "case11 the upstream key replaces the caller's placeholder";
  const echoPort = nextPort++;
  let seen: string | null = null;
  const echo = Bun.serve({
    port: echoPort,
    fetch(req) {
      seen = req.headers.get("authorization");
      return new Response('data: {"type":"response.completed"}\n\n', {
        headers: { "content-type": "text/event-stream" },
      });
    },
  });
  try {
    const stack = await startStack("c11", {
      steps: [projection2()],
      upstream: `http://127.0.0.1:${echoPort}`,
      proxyKey: "sk-test-4242",
    });
    try {
      const reply = await post(stack.proxyPort, turnBody(["first question", "second question"]), {
        authorization: "Bearer placeholder",
      });
      check(reply.status === 200, `${tag}: HTTP 200 (${reply.status})`);
      check(seen === "Bearer sk-test-4242", `${tag}: the upstream saw the run key (${seen})`);
      const recorded = join(stack.dir, "requests");
      const leaked = readdirSync(recorded).some((n) => readFileSync(join(recorded, n), "utf8").includes("sk-test-4242"));
      check(!leaked, `${tag}: the key is not in the recorded evidence`);
    } finally {
      stop(stack);
    }
  } finally {
    echo.stop(true);
  }
}

// -------------------------------------------------------------------- case 12/14
// Once a projection is committed, a body the proxy cannot project would drop it
// on the floor, so the only safe answer is a labelled 502 and no upstream
// request. Both unsupported kinds have that shape; only the body and the reason
// recorded in the meta differ, so they share one driver.
async function unsupportedAfterCommit(tag: string, name: string, reason: string, send: (port: number) => Promise<Reply>): Promise<void> {
  const stack = await startStack(name, { steps: [projection2()], control: { rules: [FOLD_RULE] }, onError: "passthrough" });
  try {
    const first = await post(stack.proxyPort, turnBody(["purple-lantern-77 first question", "second question"]));
    check(first.status === 200 && first.header === "ok:1:2", `${tag}: the fold committed first (${first.status} ${first.header})`);
    const reply = await send(stack.proxyPort);
    const meta = metaAt(stack.dir, 2);
    check(reply.status === 502, `${tag}: HTTP 502 (${reply.status})`);
    check(reply.header === "failed:unsupported_body", `${tag}: header failed:unsupported_body (${reply.header})`);
    check(meta?.reason === reason, `${tag}: meta reason ${reason} (${meta?.reason})`);
    check(meta?.path === "fail-closed", `${tag}: meta path fail-closed (${meta?.path})`);
    check(mockCount(stack) === 1, `${tag}: the model was not asked again (${mockCount(stack)})`);
    check(existsSync(join(stack.dir, "requests", "002-before.json")), `${tag}: the raw body is still recorded`);
  } finally {
    stop(stack);
  }
}

function case12(): Promise<void> {
  return unsupportedAfterCommit("case12 no input[] after a commit fails closed", "c12", "no_input", (port) =>
    post(port, { model: "mock-model", stream: false }),
  );
}

function case14(): Promise<void> {
  return unsupportedAfterCommit("case14 a non-JSON body after a commit fails closed", "c14", "not_json", (port) => postRaw(port, "{"));
}

// The control that pins the pre-commit path: nothing is committed, so an
// unprojectable body is forwarded unchanged — but loudly labelled, recorded, and
// with the same verdict, so a client can tell "your body was not projected" from
// "your body was projected".
async function case13(): Promise<void> {
  const tag = "case13 an unsupported body before any commit is a labelled passthrough";
  const body = { model: "mock-model", stream: false };
  const stack = await startStack("c13", { steps: [], control: { rules: [] }, onError: "passthrough" });
  try {
    const reply = await post(stack.proxyPort, body);
    const meta = metaAt(stack.dir, 1);
    check(reply.status === 200, `${tag}: HTTP 200 (${reply.status})`);
    check(reply.header === "failed:unsupported_body", `${tag}: header failed:unsupported_body (${reply.header})`);
    check(meta?.path === "passthrough" && meta?.reason === "no_input", `${tag}: meta passthrough/no_input (${meta?.path}/${meta?.reason})`);
    check(Bun.deepEquals(mockRecord(stack, 1), body), `${tag}: the upstream got the body unchanged`);
    check(mockCount(stack) === 1, `${tag}: the model was asked once (${mockCount(stack)})`);
  } finally {
    stop(stack);
  }
}

// `ON_ERROR=fail` promises the caller's raw log never reaches the model. An
// unprojectable body is exactly that log, so the switch has to hold before any
// commit too — otherwise case13's passthrough would be an unconditional bypass
// that only `passthrough` mode should ever grant.
async function case15(): Promise<void> {
  const tag = "case15 ON_ERROR=fail refuses an unprojectable body before a commit";
  const stack = await startStack("c15", { steps: [], control: { rules: [] }, onError: "fail" });
  try {
    const reply = await post(stack.proxyPort, { model: "mock-model", stream: false });
    const meta = metaAt(stack.dir, 1);
    check(reply.status === 502, `${tag}: HTTP 502 (${reply.status})`);
    check(reply.header === "failed:unsupported_body", `${tag}: header failed:unsupported_body (${reply.header})`);
    check(meta?.path === "fail-closed" && meta?.reason === "no_input", `${tag}: meta fail-closed/no_input (${meta?.path}/${meta?.reason})`);
    check(mockCount(stack) === 0, `${tag}: the model was not asked (${mockCount(stack)})`);
  } finally {
    stop(stack);
  }
}

// --------------------------------------------------------------------- main
async function main(): Promise<void> {
  mkdirSync(BASE, { recursive: true });
  const cases = [case1, case2, case3, case4, case5, case6, case7, case8, case9, case10, case11, case12, case13, case14, case15];
  for (const c of cases) {
    try {
      await c();
    } catch (e) {
      check(false, `${c.name}: ${(e as Error).message}`);
    }
  }
  process.exit(failed === 0 ? 0 : 1);
}

await main();

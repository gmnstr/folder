// lifecycle — the reversible transitions, exercised through the real adapter.
//
//   bun checks/lifecycle.ts          # PASS/FAIL per check, exit 0/1
//
// The other checks drive the proxy; this one drives `acp-project` directly over
// its NDJSON surface, because the lifecycle ops are what a host calls when a
// model asks to restore or re-summarise something it already saw. Nothing is
// stubbed: the binary under test is the one run.sh builds.
//
// The last case is the discriminating one: after the block is retired, the same
// restore request must be refused rather than silently resurrecting it.

import { join } from "node:path";
import { existsSync } from "node:fs";

const DEMO = join(import.meta.dir, "..");
const BIN = process.env.PROJECT_BIN ?? join(DEMO, "project/target/debug/acp-project");

let failed = 0;

function check(ok: boolean, message: string): void {
  console.log(`${ok ? "PASS" : "FAIL"} ${message}`);
  if (!ok) failed++;
}

if (!existsSync(BIN)) {
  console.log(`FAIL adapter binary not built: ${BIN} (cargo build --manifest-path ${DEMO}/project/Cargo.toml)`);
  process.exit(1);
}

// The adapter mirrors the caller's Responses-API input: every turn carries the
// whole conversation, and the kernel appends only what is new.
const conversation = [
  "first question",
  "first answer",
  "second question",
  "second answer",
  "third question",
  "third answer",
];

function turn(upto: number, fold?: Record<string, unknown>): string {
  const messages = conversation.slice(0, upto).map((text) => ({ role: "user", text }));
  return JSON.stringify({ type: "turn", messages, ...(fold === undefined ? {} : { fold }) });
}

const requests: string[] = [
  turn(1),
  turn(2),
  turn(3),
  turn(4),
  turn(5),
  // Fold the opening two exchanges: one block over messages 1..4.
  turn(6, { first_n: 4, summary: "the opening two exchanges" }),
  JSON.stringify({ type: "lifecycle", action: "restore", block: 1 }),
  JSON.stringify({ type: "lifecycle", action: "refold", block: 1, summary: "the opening two exchanges, condensed", tier: 2 }),
  JSON.stringify({ type: "lifecycle", action: "unfold", block: 1 }),
  JSON.stringify({ type: "lifecycle", action: "restore", block: 1 }),
  JSON.stringify({ type: "lifecycle", action: "refold", block: 1, summary: "never committed" }),
];

const proc = Bun.spawn([BIN], { stdin: "pipe", stdout: "pipe", stderr: "pipe" });
const writer = proc.stdin;
await writer.write(requests.join("\n") + "\n");
await writer.end();
const stdout = await new Response(proc.stdout).text();
await proc.exited;

const replies = stdout
  .split("\n")
  .map((l) => l.trim())
  .filter((l) => l.length > 0)
  .map((l) => JSON.parse(l));

check(replies.length === requests.length, `one reply per request (${replies.length}/${requests.length})`);

const projections = replies.filter((r) => r.type === "projection");
const folded = projections[projections.length - 1];
check(folded !== undefined, "the fold turn answered with a projection");
if (folded !== undefined) {
  const summaries = folded.messages.filter((m: any) => m.summary === true);
  check(summaries.length === 1, "the fold produced exactly one summary item");
  check(summaries[0]?.block === 1, `the summary names block 1 (got ${summaries[0]?.block})`);
  check(folded.stats?.summary_items === 1, "stats count one summary");
}

const [restored, refolded, unfolded, refusedRestore, refusedRefold] = replies.slice(replies.length - 5);

check(restored?.type === "lifecycle" && restored?.committed === true, "restore committed");
check(String(restored?.status).startsWith("Active"), `restore keeps the block active (${restored?.status})`);
check(refolded?.type === "lifecycle" && refolded?.committed === true, "refold committed");
check(
  JSON.stringify(refolded?.messages ?? []).includes("the opening two exchanges, condensed"),
  "the refolded summary is what the projection renders",
);
check(unfolded?.type === "lifecycle" && unfolded?.committed === true, "unfold committed");
check(
  unfolded?.messages?.length === 6,
  `unfold stands every message again (${unfolded?.messages?.length} messages)`,
);
check(String(unfolded?.status).startsWith("Retired"), `unfold retires the block (${unfolded?.status})`);
check(refusedRestore?.type === "error" && refusedRestore?.kind === "bad_lifecycle", "a retired block cannot be restored");
check(
  String(refusedRestore?.detail ?? "").includes("not live in this epoch"),
  `the refusal names the reason (${refusedRestore?.detail})`,
);
check(refusedRefold?.type === "error", "a retired block cannot be refolded");

console.log(failed === 0 ? "-- lifecycle: all checks passed" : `-- lifecycle: ${failed} check(s) failed`);
process.exit(failed === 0 ? 0 : 1);

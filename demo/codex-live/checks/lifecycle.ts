// lifecycle — the reversible transitions, exercised through the real adapter.
//
//   bun checks/lifecycle.ts          # PASS/FAIL per check, exit 0/1
//
// The other checks drive the proxy; this one drives `folder-project` directly over
// its NDJSON surface, because the lifecycle ops are what a host calls when a
// model asks to restore or re-summarise something it already saw. Nothing is
// stubbed: the binary under test is the one run.sh builds.
//
// The last case is the discriminating one: after the block is retired, the same
// restore request must be refused rather than silently resurrecting it.

import { join } from "node:path";
import { existsSync } from "node:fs";

const DEMO = join(import.meta.dir, "..");
const BIN = process.env.FOLDER_PROJECT_BIN ?? join(DEMO, "project/target/debug/folder-project");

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
  // A client that lost the answer re-sends the identical instruction. It must be
  // answered from the record, not carried out a second time (which the kernel
  // would refuse as AlreadyRestored).
  JSON.stringify({ type: "lifecycle", action: "restore", block: 1 }),
  // A later turn re-renders the projection, so the cached lifecycle answer is a
  // picture of a conversation that has moved on. The retry below must be planned
  // again — and refused, because the block is already restored — not replayed.
  turn(6),
  JSON.stringify({ type: "lifecycle", action: "restore", block: 1 }),
  JSON.stringify({ type: "lifecycle", action: "refold", block: 1, summary: "the opening two exchanges, condensed", tier: 2 }),
  JSON.stringify({ type: "lifecycle", action: "unfold", block: 1 }),
  // The mirror case: a turn body answered before the transition is cached, and the
  // transition changed the projection under it. The identical body must be
  // rendered again, not replayed as the pre-transition picture.
  turn(6),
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
// The fold turn is reply 6; later turns re-render the projection, so the last
// projection in the stream is not the folded one any more.
const folded = replies[5];
check(folded !== undefined && folded.type === "projection", "the fold turn answered with a projection");
if (folded !== undefined) {
  const summaries = folded.messages.filter((m: any) => m.summary === true);
  check(summaries.length === 1, "the fold produced exactly one summary item");
  check(summaries[0]?.block === 1, `the summary names block 1 (got ${summaries[0]?.block})`);
  check(folded.stats?.summary_items === 1, "stats count one summary");
}

const restored = replies[6];
const retriedRestore = replies[7];
const [, afterTurn, refolded, unfolded, reRendered, refusedRestore, refusedRefold] = replies.slice(replies.length - 7);

check(restored?.type === "lifecycle" && restored?.committed === true, "restore committed");
check(String(restored?.status).startsWith("Active"), `restore keeps the block active (${restored?.status})`);
// The host half of "restored": the response must carry the material behind the
// summary, or the flag would license a refold of text nobody was shown.
const exposed = restored?.exposed;
check(exposed !== undefined && exposed.block === 1, "restore reports the material it exposed");
check(
  typeof exposed?.text === "string" && exposed.text.includes("first question") && exposed.text.includes("first answer"),
  `the exposed text is the material behind the summary (${JSON.stringify(exposed?.text)})`,
);
check(
  Array.isArray(exposed?.covers) && exposed.covers.length === 4,
  `the exposed material names every covered message (${JSON.stringify(exposed?.covers)})`,
);
check(
  JSON.stringify(restored?.messages ?? []).includes("[acp projected summary block 1]"),
  "a restore does not change the projection: the model still sees the summary",
);
check(refolded?.type === "lifecycle" && refolded?.committed === true, "refold committed");
check(
  JSON.stringify(refolded?.messages ?? []).includes("the opening two exchanges, condensed"),
  "the refolded summary is what the projection renders",
);
check(
  refolded?.exposed === undefined,
  "only a restore carries material; a refold is not evidence of having shown anything",
);
check(unfolded?.type === "lifecycle" && unfolded?.committed === true, "unfold committed");
check(
  unfolded?.messages?.length === 6,
  `unfold stands every message again (${unfolded?.messages?.length} messages)`,
);
check(String(unfolded?.status).startsWith("Retired"), `unfold retires the block (${unfolded?.status})`);
// The turn body answered before the refold and the unfold is cached on the host.
// Both transitions rewrote the projection, so the identical body must be rendered
// again: the block is gone, and all six messages stand.
check(reRendered?.type === "projection", `a turn after a lifecycle is answered with a projection (${reRendered?.type})`);
check(
  reRendered?.messages?.length === 6,
  `a turn after a lifecycle re-renders the retired block's messages (${reRendered?.messages?.length} messages)`,
);
check(
  !JSON.stringify(reRendered?.messages ?? []).includes("[acp projected summary block 1]"),
  "a turn after a lifecycle is not replayed from the stale projection cache",
);
check(
  JSON.stringify(retriedRestore) === JSON.stringify(restored),
  "a retried lifecycle body replays the original answer",
);
check(
  retriedRestore?.stats?.commit_rev === restored?.stats?.commit_rev,
  `a retried lifecycle body does not advance the commit (${restored?.stats?.commit_rev} then ${retriedRestore?.stats?.commit_rev})`,
);
check(
  JSON.stringify(afterTurn) !== JSON.stringify(restored) && String(afterTurn?.detail ?? "").includes("AlreadyRestored"),
  `a retry after an intervening turn is planned again, not replayed (${JSON.stringify(afterTurn)})`,
);
check(refusedRestore?.type === "error" && refusedRestore?.kind === "bad_lifecycle", "a retired block cannot be restored");
check(
  String(refusedRestore?.detail ?? "").includes("not live in this epoch"),
  `the refusal names the reason (${refusedRestore?.detail})`,
);
check(refusedRefold?.type === "error", "a retired block cannot be refolded");

console.log(failed === 0 ? "-- lifecycle: all checks passed" : `-- lifecycle: ${failed} check(s) failed`);
process.exit(failed === 0 ? 0 : 1);

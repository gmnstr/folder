// verify — the assertions for this demo, in one place, on Bun (no dependencies).
//
//   bun checks/verify.ts retry <dir>                    # the retry determinism check
//   bun checks/verify.ts scenario <runDir> <scenario>   # one run.sh scenario
//
// Exit 0 = every check passed, 1 = a check failed, 2 = usage or I/O error.
// Each check prints exactly one `PASS <message>` / `FAIL <message>` line, so a
// log is readable without the exit status and the exit status is not a guess.
//
// `scenario` reads only what a finished run left on disk:
//   logs/exits.log               one `turn <label> exit=<rc>` per codex turn
//   requests/NNN-meta.json       what the proxy decided per request
//   requests/NNN-{before,after}.json   the bodies it received and forwarded

import { existsSync, readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";

let failed = 0;

function check(ok: boolean, message: string): void {
  console.log(`${ok ? "PASS" : "FAIL"} ${message}`);
  if (!ok) failed++;
}

// A missing or unreadable file is an I/O error, never an exception trace.
function ioFail(message: string): never {
  console.log(`FAIL ${message}`);
  console.error(`verify: ${message}`);
  process.exit(2);
}

function readText(path: string): string {
  if (!existsSync(path)) ioFail(`missing file ${path}`);
  try {
    return readFileSync(path, "utf8");
  } catch (e) {
    return ioFail(`cannot read ${path}: ${(e as Error).message}`);
  }
}

function readJson(path: string): any {
  const text = readText(path);
  try {
    return JSON.parse(text);
  } catch (e) {
    return ioFail(`${path} is not JSON: ${(e as Error).message}`);
  }
}

// Absent is a legitimate answer for before/after: only some turns record both.
function maybeJson(path: string): any | null {
  return existsSync(path) ? readJson(path) : null;
}

function readNdjson(path: string): any[] {
  const lines = readText(path)
    .split("\n")
    .filter((l) => l.trim() !== "");
  return lines.map((line, i) => {
    try {
      return JSON.parse(line);
    } catch (e) {
      return ioFail(`${path} line ${i + 1} is not JSON: ${(e as Error).message}`);
    }
  });
}

// ------------------------------------------------------------------- retry
// `retry-check.sh` drives folder-project with turn1, turn2(fold), turn2'(identical)
// and turn3. The replay must return the identical projection without touching
// history, and the kernel log must say so without an ERROR.
function verifyRetry(dir: string): void {
  const responses = readNdjson(join(dir, "responses.ndjson"));
  const log = readText(join(dir, "folder-project.log"));
  const [t1, t2, t2replay, t3] = responses;
  const hist = (r: any): unknown => r?.stats?.history_len;
  check(responses.length === 4, `4 responses (${responses.length})`);
  check(t2?.type === "projection", "turn 2 is a projection");
  check(t2replay !== undefined && Bun.deepEquals(t2replay, t2), "turn 2' (replayed body) is deep-equal to turn 2");
  check(hist(t2replay) !== undefined && hist(t2replay) === hist(t2), `history length unchanged by the replay (${hist(t2replay)})`);
  check(hist(t3) === 6, `turn 3 history is 6 items (${hist(t3)})`);
  check(Bun.deepEquals(t3?.stats?.blocks, [1]), `block 1 survives the replay (${JSON.stringify(t3?.stats?.blocks)})`);
  check(log.includes("REPLAY identical body"), "kernel log records the replay (REPLAY identical body)");
  check(!log.includes("ERROR"), "kernel log has no ERROR line");
}

// ---------------------------------------------------------------- scenario
// How many requests each scenario makes. `folds` makes one per codex turn; a
// tool scenario makes two for its tool turn (the call, then the result), which
// is why the recorded 20261030-154846-tool-fold and -154853-tool-split runs and
// 20261030-130052-tool each carry six metas, not five.
const REQUEST_COUNT: Record<string, number> = { folds: 5, "tool-fold": 6, "tool-split": 6, tool: 6 };
const SCENARIOS = Object.keys(REQUEST_COUNT);

function expectedVerdicts(scenario: string): string[] {
  const ok = (n: number) => Array<string>(n).fill("ok");
  if (scenario === "folds") return [...ok(3), "warned:fold_refused", "ok"];
  if (scenario === "tool-split") return [...ok(2), "warned:fold_refused", ...ok(3)];
  return ok(REQUEST_COUNT[scenario]);
}

function itemsOf(body: any): any[] {
  return Array.isArray(body?.input) ? body.input : [];
}

function textOfItem(item: any): string {
  if (typeof item?.text === "string") return item.text;
  const part = Array.isArray(item?.content) ? item.content[0] : null;
  return typeof part?.text === "string" ? part.text : "";
}

function blocksOf(meta: any): any {
  return meta?.stats?.blocks;
}

function hasSummaryItem(body: any | null): boolean {
  return itemsOf(body).some((it) => textOfItem(it).includes("[acp projected summary block 1]"));
}

function toolItems(body: any | null): any[] {
  return itemsOf(body).filter((it) => it?.type === "function_call" || it?.type === "function_call_output");
}

function readMetas(runDir: string): any[] {
  const dir = join(runDir, "requests");
  if (!existsSync(dir)) ioFail(`missing directory ${dir}`);
  const names = readdirSync(dir)
    .filter((n) => /^\d{3}-meta\.json$/.test(n))
    .sort();
  return names.map((n) => readJson(join(dir, n)));
}

// Both files of one request ordinal, as they were (absent is null).
interface Bodies {
  before: any | null;
  after: any | null;
}

function bodiesAt(runDir: string, ordinal: number): Bodies {
  const tag = String(ordinal).padStart(3, "0");
  return {
    before: maybeJson(join(runDir, "requests", `${tag}-before.json`)),
    after: maybeJson(join(runDir, "requests", `${tag}-after.json`)),
  };
}

function checkExits(runDir: string): void {
  const lines = readText(join(runDir, "logs", "exits.log"))
    .split("\n")
    .filter((l) => l.trim() !== "");
  check(lines.length === 5, `exits.log records 5 codex turns (${lines.length})`);
  check(lines.every((l) => l.trim().endsWith("exit=0")), "every codex turn exited 0");
}

function checkVerdicts(metas: any[], scenario: string): void {
  const want = expectedVerdicts(scenario);
  check(metas.length === want.length, `${scenario} sent ${want.length} requests (${metas.length})`);
  want.forEach((verdict, i) => check(metas[i]?.verdict === verdict, `request ${i + 1} verdict ${verdict} (${metas[i]?.verdict})`));
}

// folds: one block, committed on turn 2, refused a second fold on turn 4 while
// the committed projection keeps being forwarded.
function checkFolds(runDir: string, metas: any[]): void {
  check(metas[0]?.fold === null && Bun.deepEquals(blocksOf(metas[0]), []), "turn 1 carries no fold and no block");
  check(metas[1]?.fold != null && metas[1]?.warning == null, "turn 2 carries the fold and no warning");
  check(Bun.deepEquals(blocksOf(metas[1]), [1]), `turn 2 has block [1] (${JSON.stringify(blocksOf(metas[1]))})`);
  check(metas[1]?.stats?.projection_len < metas[1]?.stats?.input_len, "turn 2 projection is shorter than the conversation");
  const b2 = bodiesAt(runDir, 2);
  check(hasSummaryItem(b2.after), "002-after carries the block-1 summary");
  check(!JSON.stringify(b2.after).includes("purple-lantern-77"), "002-after has no folded text (purple-lantern-77)");
  check([2, 4].every((i) => metas[i]?.verdict === "ok" && Bun.deepEquals(blocksOf(metas[i]), [1])), "turns 3 and 5 keep block [1] and stay ok");
  const refused = metas[3];
  check(refused?.fold != null && refused?.warning?.kind === "fold_refused", "turn 4 asked for a fold and was refused");
  check(refused?.verdict === "warned:fold_refused", `turn 4 verdict warned:fold_refused (${refused?.verdict})`);
  const b4 = bodiesAt(runDir, 4);
  check(hasSummaryItem(b4.after), "004-after still carries the committed summary");
  check(itemsOf(b4.after).length > 0 && itemsOf(b4.after).length < itemsOf(b4.before).length, "004-after is shorter than 004-before");
}

// tool-fold: the fold stops before the call/output pair, which must survive
// byte-identically while the earlier messages are folded away.
function checkToolFold(runDir: string, metas: any[]): void {
  const folded = metas[2];
  check(Bun.deepEquals(blocksOf(folded), [1]) && folded?.warning == null, "the folded turn has block [1] and no warning");
  const b3 = bodiesAt(runDir, 3);
  check(Bun.deepEquals(toolItems(b3.after), toolItems(b3.before)), "003-after carries the call/output pair deep-equal to 003-before");
  check(hasSummaryItem(b3.after), "003-after carries the block-1 summary");
  check(!JSON.stringify(b3.after).includes("purple-lantern-77"), "003-after has no folded text (purple-lantern-77)");
}

// tool-split: the fold would cut a declared group, so it is refused and the
// body forwarded unchanged.
function checkToolSplit(runDir: string, metas: any[]): void {
  const refused = metas[2];
  check(refused?.warning?.kind === "fold_refused", "the folded turn was refused");
  check(String(refused?.warning?.detail ?? "").includes("BoundarySplitsGroup"), "the refusal names BoundarySplitsGroup");
  check(Bun.deepEquals(blocksOf(refused), []), `the refusal left no block (${JSON.stringify(blocksOf(refused))})`);
  const b3 = bodiesAt(runDir, 3);
  check(b3.after != null && b3.before != null && Bun.deepEquals(b3.after, b3.before), "003-after deep-equals 003-before");
}

// tool: no fold at all. The scenario exists to show tool traffic survives, so
// the only assertion is that nothing was projected.
function checkTool(runDir: string, metas: any[]): void {
  check(metas.every((m) => m?.fold === null), "no request carries a fold");
  check(metas.every((m) => Bun.deepEquals(blocksOf(m), [])), "no request has a block");
  const after = metas.map((_, i) => bodiesAt(runDir, i + 1).after);
  check(after.every((body) => !hasSummaryItem(body)), "no forwarded body carries a summary item");
}

function verifyScenario(runDir: string, scenario: string): void {
  const metas = readMetas(runDir);
  checkExits(runDir);
  checkVerdicts(metas, scenario);
  if (scenario === "folds") checkFolds(runDir, metas);
  else if (scenario === "tool-fold") checkToolFold(runDir, metas);
  else if (scenario === "tool-split") checkToolSplit(runDir, metas);
  else checkTool(runDir, metas);
}

// -------------------------------------------------------------------- main
function usage(): never {
  console.error("usage: bun checks/verify.ts retry <dir>");
  console.error(`       bun checks/verify.ts scenario <runDir> <${SCENARIOS.join("|")}>`);
  process.exit(2);
}

const [cmd, ...args] = process.argv.slice(2);
if (cmd === "retry" && args.length === 1) verifyRetry(args[0]);
else if (cmd === "scenario" && args.length === 2 && SCENARIOS.includes(args[1])) verifyScenario(args[0], args[1]);
else usage();

process.exit(failed === 0 ? 0 : 1);

// modes — the sandbox run.sh gives Codex, asserted by mode.
//
//   bun checks/modes.ts        # PASS/FAIL per check, exit 0/1
//
// The proxy cannot restrict what a model asks Codex to do; the sandbox in
// Codex's own config is the boundary. This runs the REAL run.sh with
// ACP_PRINT_CODEX_CONFIG=1, which prints the config it would write and exits
// before the codex/cargo checks and before the run directory is created — so
// this needs neither codex nor cargo and leaves no evidence behind.
//
// The point is discrimination, not decoration: a run.sh that writes
// `danger-full-access` unconditionally (what 51c59be did) prints nothing at all
// under that variable, and fails the first assertion below.

import { readdirSync } from "node:fs";
import { join } from "node:path";

const DEMO = join(import.meta.dir, "..");
const EVIDENCE = join(DEMO, "evidence");
// `RUN_SH` exists so the baseline can be probed (`git show <rev>:…/run.sh` into a
// file): a test that cannot fail on the old script proves nothing.
const RUN_SH = process.env.RUN_SH ?? join(DEMO, "run.sh");

let failed = 0;

function check(ok: boolean, message: string): void {
  console.log(`${ok ? "PASS" : "FAIL"} ${message}`);
  if (!ok) failed++;
}

interface Printed {
  code: number;
  out: string;
  err: string;
}

// `REAL_MODEL` is removed unless the caller sets it: inheriting the operator's
// environment would make the mock-mode case depend on who ran the suite.
async function print(realModel?: string): Promise<Printed> {
  const env: Record<string, string> = {};
  for (const [k, v] of Object.entries(process.env)) {
    if (v !== undefined && k !== "REAL_MODEL") env[k] = v;
  }
  env.ACP_PRINT_CODEX_CONFIG = "1";
  if (realModel !== undefined) env.REAL_MODEL = realModel;
  const proc = Bun.spawn(["bash", RUN_SH], { env, stdout: "pipe", stderr: "pipe" });
  const code = await proc.exited;
  return {
    code,
    out: await new Response(proc.stdout as ReadableStream).text(),
    err: await new Response(proc.stderr as ReadableStream).text(),
  };
}

function entries(dir: string): number {
  try {
    return readdirSync(dir).length;
  } catch {
    return 0;
  }
}

// A real provider's model must not be able to write, and must not be handed the
// environment this process runs in — it holds REAL_UPSTREAM_KEY.
async function realMode(): Promise<void> {
  const tag = "real mode";
  const p = await print("openai/gpt-4o-mini");
  check(p.code === 0, `${tag}: run.sh prints the config and exits 0 (${p.code})`);
  check(p.out.includes('model = "openai/gpt-4o-mini"'), `${tag}: the config names the real model`);
  check(p.out.includes('sandbox_mode = "read-only"'), `${tag}: sandbox_mode is read-only`);
  check(!p.out.includes("danger-full-access"), `${tag}: the config grants no full access`);
  check(p.out.includes('approval_policy = "never"'), `${tag}: approval_policy stays never`);
  check(p.out.includes("[shell_environment_policy]") && p.out.includes('inherit = "none"'), `${tag}: spawned commands inherit no environment`);
}

// The tool scenarios execute a scripted `exec_command`, so the mock keeps the
// permissive sandbox it has always had — and no environment policy line, which
// would only make the fixture's behaviour depend on something unasserted.
async function mockMode(): Promise<void> {
  const tag = "mock mode";
  const p = await print();
  check(p.code === 0, `${tag}: run.sh prints the config and exits 0 (${p.code})`);
  check(p.out.includes('model = "mock-1"'), `${tag}: the config names the mock model`);
  check(p.out.includes('sandbox_mode = "danger-full-access"'), `${tag}: sandbox_mode is unchanged at danger-full-access`);
  check(p.out.includes('approval_policy = "never"'), `${tag}: approval_policy stays never`);
  check(!p.out.includes("shell_environment_policy"), `${tag}: no shell_environment_policy line`);
}

// The seam must stop before the first side effect, or the "fast config test"
// would litter the evidence directory with an empty run on every invocation.
async function noSideEffects(): Promise<void> {
  const tag = "config seam";
  const before = entries(EVIDENCE);
  await print("openai/gpt-4o-mini");
  await print();
  check(entries(EVIDENCE) === before, `${tag}: printing the config creates no run directory (${before} -> ${entries(EVIDENCE)})`);
}

async function main(): Promise<void> {
  await realMode();
  await mockMode();
  await noSideEffects();
  process.exit(failed === 0 ? 0 : 1);
}

await main();

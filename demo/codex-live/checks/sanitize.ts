// sanitize — the standing guard on what evidence/ is allowed to contain.
//
//   bun checks/sanitize.ts              # every directory under evidence/
//   bun checks/sanitize.ts <dir> [...]  # just the ones named
//
// A staged run is a copy of a real run's control.json, requests/, logs/ and
// retry/. The rollout store (codex-home/) and the built binaries (bin/) are
// never staged — they carry the machine's own material, including a config that
// names the provider key — so their presence at the top of a run directory is
// itself a finding.
//
// The scan never verifies against the live key: reading the secret to search
// for it is the thing this is supposed to prevent. It fails on shapes instead,
// which is a guard rather than a proof. Nothing matched is ever printed — a
// match may be the secret itself, and the console output is a record too.

import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import { join, relative, resolve } from "node:path";

const DEMO = join(import.meta.dir, "..");
const EVIDENCE = join(DEMO, "evidence");

// Only the documented entries belong at the top of a staged run. Anything else
// is either unscrubbed material or a reason to re-read the staging step.
const STAGED = new Set(["control.json", "logs", "requests", "retry", "README.md"]);

// Named shapes, in the order a reviewer would look for them.
const LITERAL: ReadonlyArray<readonly [RegExp, string]> = [
  [/sk-/, "an API-key prefix (sk-)"],
  [/Bearer /, "a Bearer credential"],
  [/authorization/i, "an authorization header"],
  [/OPENROUTER_API_KEY/, "the OpenRouter key variable"],
  [/PROXY_UPSTREAM_KEY/, "the proxy's upstream key variable"],
  [/REAL_UPSTREAM_KEY/, "the run's upstream key variable"],
  [/env_key/, "a provider env_key line"],
];

// The catch-all. A secret is an unbroken run of the base64 alphabet; the ids and
// paths a real request legitimately carries are not, because Codex's message ids
// contain `-` or `_` and its paths `/` — both outside this alphabet. A run also
// has to mix case with digits, which a hex id does not. A lowercase-only hex
// secret would slip through: the named prefixes above are what cover the keys
// this demo actually sees, and this is the second line.
const LONG_RUN = /[A-Za-z0-9+/=]{32,}/g;

interface Finding {
  file: string;
  line: number;
  label: string;
}

function secretShaped(run: string): boolean {
  return /[A-Z]/.test(run) && /[a-z]/.test(run) && /[0-9]/.test(run);
}

function walk(dir: string, out: string[]): void {
  for (const name of readdirSync(dir).sort()) {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) walk(path, out);
    else out.push(path);
  }
}

function scanFile(path: string, root: string): Finding[] {
  const findings: Finding[] = [];
  const lines = readFileSync(path, "utf8").split("\n");
  const file = relative(root, path);
  lines.forEach((text, index) => {
    for (const [re, label] of LITERAL) {
      if (re.test(text)) findings.push({ file, line: index + 1, label });
    }
    for (const run of text.match(LONG_RUN) ?? []) {
      if (secretShaped(run)) findings.push({ file, line: index + 1, label: "a base64-shaped run of 32+ characters" });
    }
  });
  return findings;
}

interface Staged {
  name: string;
  files: string[];
  findings: number;
}

// Split from the scan itself so the shape of a staged directory (four entries,
// nothing else) is readable on its own: a stray codex-home/ is the failure this
// check exists to make loud.
function collect(dir: string): Staged {
  const rel = relative(EVIDENCE, dir);
  const name = rel.startsWith("..") ? dir : rel;
  const files: string[] = [];
  let findings = 0;
  for (const entry of readdirSync(dir).sort()) {
    const path = join(dir, entry);
    if (!STAGED.has(entry)) {
      console.log(`FAIL ${name}: ${entry} must not be staged`);
      findings++;
    } else if (statSync(path).isDirectory()) {
      walk(path, files);
    } else {
      files.push(path);
    }
  }
  return { name, files, findings };
}

function scanRun(dir: string): number {
  if (!existsSync(dir)) {
    console.log(`FAIL ${dir}: no such directory`);
    return 1;
  }
  const staged = collect(dir);
  let findings = staged.findings;
  for (const file of staged.files) {
    for (const finding of scanFile(file, dir)) {
      console.log(`FAIL ${staged.name}/${finding.file}:${finding.line} matches ${finding.label}`);
      findings++;
    }
  }
  console.log(`${findings === 0 ? "PASS" : "FAIL"} ${staged.name}: ${staged.files.length} file(s) scanned, ${findings} finding(s)`);
  return findings;
}

function runDirs(args: string[]): string[] {
  if (args.length > 0) return args.map((arg) => resolve(arg));
  return readdirSync(EVIDENCE)
    .sort()
    .map((name) => join(EVIDENCE, name))
    .filter((path) => statSync(path).isDirectory());
}

function main(): never {
  const dirs = runDirs(process.argv.slice(2));
  if (dirs.length === 0) {
    console.log("FAIL no evidence directory to scan");
    process.exit(1);
  }
  let failed = 0;
  for (const dir of dirs) {
    if (scanRun(dir) > 0) failed++;
  }
  process.exit(failed === 0 ? 0 : 1);
}

main();

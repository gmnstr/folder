#!/usr/bin/env bash
# Retry determinism check (no proxy, no codex): drive folder-project directly with
#   turn 1  — two items
#   turn 2  — four items, caller-supplied fold
#   turn 2' — the SAME body again (what Codex re-POSTs after a 5xx)
#   turn 3  — six items, no fold
# Expected: turn 2' is a replay — identical projection, history untouched, no
# error line, and specifically no OverlapsCommitted from re-planning the fold.
#
# Self-locating: the binary is $ROOT/bin/folder-project (where run.sh installs it),
# never a hardcoded deployment path. FOLDER_PROJECT_BIN overrides it. The checks
# live in checks/verify.ts; this script only produces the transcript and turns
# both the service's exit and the assertion result into its own exit status.
set -uo pipefail

ROOT=$(cd "$(dirname "$0")" && pwd)
BIN=${FOLDER_PROJECT_BIN:-$ROOT/bin/folder-project}
OUT=${1:-/tmp/acp-live/evidence/retry}

fatal() { echo "RETRY-CHECK: FATAL $*" >&2; exit 2; }

[ -x "$BIN" ] || fatal "folder-project binary is not executable: $BIN (set FOLDER_PROJECT_BIN to point at one; run.sh installs it at $ROOT/bin/folder-project)"
command -v bun >/dev/null 2>&1 || fatal "bun not found on PATH (checks/verify.ts runs on Bun)"
mkdir -p "$OUT" || fatal "cannot create output directory $OUT"

J1='{"type":"turn","messages":[{"role":"user","text":"hello one"},{"role":"user","text":"purple-lantern-77"}]}'
J2='{"type":"turn","messages":[{"role":"user","text":"hello one"},{"role":"user","text":"purple-lantern-77"},{"role":"assistant","text":"ack one"},{"role":"user","text":"second question"}],"fold":{"first_n":3,"summary":"folded opening exchange"}}'
J3='{"type":"turn","messages":[{"role":"user","text":"hello one"},{"role":"user","text":"purple-lantern-77"},{"role":"assistant","text":"ack one"},{"role":"user","text":"second question"},{"role":"assistant","text":"ack two"},{"role":"user","text":"third question"}]}'

printf '%s\n%s\n%s\n%s\n' "$J1" "$J2" "$J2" "$J3" \
  | timeout 60 "$BIN" > "$OUT/responses.ndjson" 2> "$OUT/folder-project.log"
rc=$?

bun "$ROOT/checks/verify.ts" retry "$OUT"
vrc=$?

if [ "$rc" -ne 0 ] || [ "$vrc" -ne 0 ]; then
  echo "RETRY-CHECK: FAIL (folder-project exit=$rc, verify exit=$vrc)"
  exit 1
fi
echo "RETRY-CHECK: PASS"

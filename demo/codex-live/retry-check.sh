#!/usr/bin/env bash
# Retry determinism check (no proxy, no codex): drive acp-project directly with
#   turn 1  — two items
#   turn 2  — four items, caller-supplied fold
#   turn 2' — the SAME body again (what Codex re-POSTs after a 5xx)
# Expected: turn 2' is a replay — identical projection, history untouched, no
# error line, and specifically no OverlapsCommitted from re-planning the fold.
set -uo pipefail
OUT=${1:-/tmp/acp-live/evidence/retry}
ROOT=/tmp/acp-live
BIN=$ROOT/bin/acp-project
mkdir -p "$OUT"

J1='{"type":"turn","messages":[{"role":"user","text":"hello one"},{"role":"user","text":"purple-lantern-77"}]}'
J2='{"type":"turn","messages":[{"role":"user","text":"hello one"},{"role":"user","text":"purple-lantern-77"},{"role":"assistant","text":"ack one"},{"role":"user","text":"second question"}],"fold":{"first_n":3,"summary":"folded opening exchange"}}'
J3='{"type":"turn","messages":[{"role":"user","text":"hello one"},{"role":"user","text":"purple-lantern-77"},{"role":"assistant","text":"ack one"},{"role":"user","text":"second question"},{"role":"assistant","text":"ack two"},{"role":"user","text":"third question"}]}'

printf '%s\n%s\n%s\n%s\n' "$J1" "$J2" "$J2" "$J3" | "$BIN" > "$OUT/responses.ndjson" 2> "$OUT/acp-project.log"
rc=$?

python3 - "$OUT/responses.ndjson" <<'PY'
import json, sys
lines = [json.loads(l) for l in open(sys.argv[1]) if l.strip()]
ok = True
def check(cond, msg):
    global ok
    print(("PASS " if cond else "FAIL ") + msg)
    ok = ok and cond
check(len(lines) == 4, f"4 responses ({len(lines)})")
check(lines[1].get("type") == "projection", "turn 2 is a projection")
check(lines[2] == lines[1], "turn 2' (replayed body) is byte-identical to turn 2")
check(lines[2]["stats"]["history_len"] == lines[1]["stats"]["history_len"], "history length unchanged by the replay")
check(lines[3]["stats"]["history_len"] == 6, f"turn 3 history is 6 items ({lines[3]['stats']['history_len']})")
check(lines[3]["stats"]["blocks"] == [1], f"block 1 survives the replay ({lines[3]['stats']['blocks']})")
sys.exit(0 if ok else 1)
PY
[ $? -eq 0 ] && echo "RETRY-CHECK: PASS" || echo "RETRY-CHECK: FAIL"
exit $rc

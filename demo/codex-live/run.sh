#!/usr/bin/env bash
# run.sh — build and drive the whole demonstration inside one Linux container.
#
#   mock (Bun, :18002)   Responses-API SSE upstream, no model
#   proxy (Bun, :18001)  /v1/responses -> acp-project -> rewrite input -> mock
#   acp-project (Rust)   NDJSON projection service over the ACP kernel
#   codex exec           four turns against http://127.0.0.1:18001/v1
#
# Turn 1 is unprojected. Turn 2 carries the caller's single fold. Turn 3 must
# still carry the same block, only appending. Turn 4 asks for an overlapping
# second fold, which the kernel refuses; the proxy forwards the CURRENT committed
# projection (summary intact) and reports the refusal in x-acp-projection, rather
# than falling back to the raw log and losing the summary.
#
# Everything lives under $RUN; nothing outside it is touched.

set -uo pipefail

ROOT=$(cd "$(dirname "$0")" && pwd)
RUNID=$(date +%Y%m%d-%H%M%S)
SCENARIO=${SCENARIO:-folds}
RUNID="$RUNID-$SCENARIO"
RUN="$ROOT/evidence/$RUNID"
mkdir -p "$RUN/logs" "$RUN/requests" "$RUN/mock-requests" "$RUN/codex-home" "$RUN/workspace" "$ROOT/bin"

export PATH="$HOME/.cargo/bin:$PATH"
CODEX_BIN=${CODEX_BIN:-codex}   # any codex 0.165 build; override to pin one
MOCK_PORT=18002
PROXY_PORT=18001
SUMMARY='Earlier context, caller-folded: the environment preamble and the first exchange were folded into this line.'
TURN1='TURN1-FOLDME first question: remember the phrase purple-lantern-77.'
TURN2='Turn two: what came before this message?'
TURN3='Turn three: continue.'
TURN4='Turn four: this turn asks for a second, overlapping fold.'
TURN5='Turn five: continue after the refused fold.'
TOOLSUMMARY='Earlier context, caller-folded: the environment preamble and the first question were folded into this line; the tool exchange that follows is untouched.'

echo "== run $RUNID =="

# A previous crashed run can still hold the ports; take them back before
# starting, and always clean up on the way out, so no stale mock answers a run.
kill_port() {
  local port=$1 pids
  pids=$(ss -ltnp 2>/dev/null | awk -v p=":$port" '$4 ~ p' | grep -o 'pid=[0-9]*' | cut -d= -f2 | sort -u)
  if [ -n "$pids" ]; then
    echo "-- reclaiming port $port from stale pid(s): $pids"
    kill -9 $pids 2>/dev/null
  fi
  return 0
}
kill_port "$MOCK_PORT"
kill_port "$PROXY_PORT"
sleep 0.3
trap 'kill $(jobs -p) 2>/dev/null' EXIT

# --- 1. build the projection service on the box that will run it ----------
echo "-- cargo build (offline)"
( cd "$ROOT/project" && cargo build --offline 2>&1 | tail -5 ) | tee "$RUN/logs/build.log"
cp "$ROOT/project/target/debug/acp-project" "$ROOT/bin/acp-project" || { echo "FATAL: build failed"; exit 1; }

# --- 2. codex home -------------------------------------------------------
cat > "$RUN/codex-home/config.toml" <<EOF
model = "mock-1"
model_provider = "acp"
sandbox_mode = "danger-full-access"
approval_policy = "never"

[model_providers.acp]
name = "acp"
base_url = "http://127.0.0.1:${PROXY_PORT}/v1"
env_key = "ACP_MOCK_KEY"
wire_api = "responses"

[acp]
enabled = false
EOF

# --- 3. the caller-supplied fold rules ------------------------------------
# Keyed by kernel-conversation length, not by request ordinal: Codex retries a
# 5xx, and an ordinal-keyed plan silently shifts when it does.
if [ "$SCENARIO" = "tool" ]; then
  # No folds at all: this scenario exists to prove that tool traffic survives the
  # kernel as opaque items and comes back on the wire intact.
  cat > "$RUN/control.json" <<EOF
{"rules":[]}
EOF
  export MOCK_TOOL_TURN=2
elif [ "$SCENARIO" = "tool-fold" ]; then
  # A tool turn, and a fold whose span stops BEFORE the call/output pair: the
  # projection must remove earlier messages and carry the pair byte-identical.
  # The pair is one host-declared group, so the kernel folds it whole or refuses.
  cat > "$RUN/control.json" <<EOF
{"rules":[{"at_conv_len":6,"first_n":2,"summary":"$TOOLSUMMARY"}]}
EOF
  export MOCK_TOOL_TURN=2
elif [ "$SCENARIO" = "tool-split" ]; then
  # A fold whose span ends ON the function_call and leaves its output outside:
  # the kernel must refuse it (BoundarySplitsGroup), not fold half an exchange.
  cat > "$RUN/control.json" <<EOF
{"rules":[{"at_conv_len":6,"first_n":5,"summary":"split the call from its output"}]}
EOF
  export MOCK_TOOL_TURN=2
else
  cat > "$RUN/control.json" <<EOF
{"rules":[{"at_conv_len":4,"tail":1,"summary":"$SUMMARY"},{"at_conv_len":8,"first_n":2,"summary":"second, overlapping fold attempt"}]}
EOF
fi

# --- 4. start the stack --------------------------------------------------
export ACP_MOCK_KEY=dummy
export CODEX_HOME="$RUN/codex-home"

MOCK_PORT=$MOCK_PORT MOCK_RECORDS="$RUN/mock-requests" MOCK_TOOL_TURN="${MOCK_TOOL_TURN:-0}" \
  bun "$ROOT/mock/mock.ts" > "$RUN/logs/mock.log" 2>&1 &
MOCK_PID=$!

PROXY_PORT=$PROXY_PORT PROXY_UPSTREAM="http://127.0.0.1:${MOCK_PORT}" \
  PROXY_RECORDS="$RUN/requests" PROXY_CONTROL="$RUN/control.json" \
  ACP_PROJECT_BIN="$ROOT/bin/acp-project" ACP_PROJECT_LOG="$RUN/logs/acp-project.log" \
  PROXY_ON_ERROR=passthrough \
  bun "$ROOT/proxy/proxy.ts" > "$RUN/logs/proxy.log" 2>&1 &
PROXY_PID=$!

for _ in $(seq 1 100); do
  curl -fsS "http://127.0.0.1:${PROXY_PORT}/healthz" >/dev/null 2>&1 && break
  sleep 0.2
done
curl -fsS "http://127.0.0.1:${PROXY_PORT}/healthz" >/dev/null 2>&1 \
  && echo "-- stack up (proxy $PROXY_PORT, mock $MOCK_PORT)" \
  || { echo "FATAL: proxy did not come up"; cat "$RUN/logs/proxy.log"; exit 1; }
grep -q "listening on" "$RUN/logs/mock.log" || { echo "FATAL: mock did not bind $MOCK_PORT"; cat "$RUN/logs/mock.log"; exit 1; }
ss -ltnp 2>/dev/null | grep -E ":${MOCK_PORT}|:${PROXY_PORT}" | tee "$RUN/logs/ports.txt"

# --- 5. the four turns ---------------------------------------------------
run_turn() { # $1=label, rest=codex args
  local label=$1; shift
  ( cd "$RUN/workspace" && "$CODEX_BIN" "$@" ) > "$RUN/logs/$label.out" 2> "$RUN/logs/$label.err" < /dev/null
  local rc=$?
  echo "turn $label exit=$rc" | tee -a "$RUN/logs/exits.log"
  return 0
}

run_turn turn1 exec --json --skip-git-repo-check -C "$RUN/workspace" "$TURN1"
run_turn turn2 exec resume --json --skip-git-repo-check --last "$TURN2"
run_turn turn3 exec resume --json --skip-git-repo-check --last "$TURN3"
run_turn turn4-negative exec resume --json --skip-git-repo-check --last "$TURN4"
run_turn turn5-after-refusal exec resume --json --skip-git-repo-check --last "$TURN5"

# --- 5b. retry determinism (independent of codex) ------------------------
echo "-- retry determinism"
bash "$ROOT/retry-check.sh" "$RUN/retry" 2>&1 | tee "$RUN/logs/retry.txt"

# --- 6. shut the stack down ---------------------------------------------
sleep 0.5
kill "$MOCK_PID" "$PROXY_PID" 2>/dev/null
wait "$MOCK_PID" "$PROXY_PID" 2>/dev/null

# --- 7. index ------------------------------------------------------------
echo
echo "== evidence: $RUN =="
ls -1 "$RUN/logs" "$RUN/requests" "$RUN/mock-requests" 2>/dev/null | head -50
echo
echo "-- exits"; cat "$RUN/logs/exits.log" 2>/dev/null
echo
echo "-- acp-project tail"; tail -20 "$RUN/logs/acp-project.log" 2>/dev/null
echo
echo "-- proxy tail"; tail -20 "$RUN/logs/proxy.log" 2>/dev/null

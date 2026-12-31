#!/usr/bin/env bash
# run.sh — build and drive the whole demonstration inside one Linux container.
#
#   upstream (mock/mock.ts, Bun, :18002 by default)
#                        Responses-API SSE; a scripted stand-in with no model
#   proxy (Bun, :18001)  /v1/responses -> folder-project -> rewrite input -> upstream
#   folder-project (Rust)   NDJSON projection service over the ACP kernel
#   codex exec           four turns against http://127.0.0.1:18001/v1
#
# The upstream is replaceable: `REAL_MODEL=openai/gpt-4o-mini bash run.sh` skips
# the mock and sends the same traffic to a real Responses-API provider (openrouter
# by default, `REAL_UPSTREAM` to change it, `REAL_UPSTREAM_KEY` or
# `OPENROUTER_API_KEY` for the key — never written to the evidence). The proxy,
# the kernel and the fold rules stay exactly as they are, so the projection is
# exercised against a model that actually answers.
#
# Turn 1 is unprojected. Turn 2 carries the caller's single fold. Turn 3 must
# still carry the same block, only appending. Turn 4 asks for an overlapping
# second fold, which the kernel refuses; the proxy forwards the CURRENT committed
# projection (summary intact) and reports the refusal in x-folder-projection, rather
# than falling back to the raw log and losing the summary.
#
# Everything lives under $RUN; nothing outside it is touched.

set -uo pipefail

ROOT=$(cd "$(dirname "$0")" && pwd)
RUNID=$(date +%Y%m%d-%H%M%S)
SCENARIO=${SCENARIO:-folds}
RUNID="$RUNID-$SCENARIO"
RUN="$ROOT/evidence/$RUNID"
REAL_MODEL=${REAL_MODEL:-}      # set to a provider model id to call a real model
MOCK_PORT=18002
PROXY_PORT=18001

# --- codex config, and the sandbox it implies -----------------------------
# The model chooses what to run, so the sandbox is part of this demo's security
# posture rather than a harness detail. Two modes, and only two:
#   mock (default)  `danger-full-access` — the `tool`/`tool-fold`/`tool-split`
#                   scenarios have Codex execute a scripted `exec_command`, and
#                   the upstream is a fixture no model can influence.
#   REAL_MODEL      `read-only`, with the process environment NOT inherited: a
#                   real provider's model can otherwise write files, run
#                   arbitrary commands and reach the network, and this script's
#                   environment holds REAL_UPSTREAM_KEY / OPENROUTER_API_KEY.
#                   `approval_policy = "never"` stays, so nothing waits on an
#                   approval prompt that a non-interactive run cannot answer —
#                   the sandbox, not the prompt, is the boundary.
codex_config() {
  local sandbox="danger-full-access" isolate=""
  if [ -n "$REAL_MODEL" ]; then
    sandbox="read-only"
    isolate=1
  fi
  cat <<EOF
model = "${REAL_MODEL:-mock-1}"
# Codex falls back to a small metadata profile for unknown model ids, compacts
# early, and then sends a shorter input than the kernel has already committed —
# which the proxy correctly refuses. State the window the provider really has.
model_context_window = 200000
model_max_output_tokens = 32000
model_provider = "acp"
sandbox_mode = "${sandbox}"
approval_policy = "never"
EOF
  if [ -n "$isolate" ]; then
    cat <<'EOF'

# A command the model spawns must not see this process's environment: it holds
# the upstream key. `inherit = "none"` passes nothing through, so the key is
# never in a spawned command's environment. (This is inheritance only; it does
# not stop a same-uid read of /proc — the read-only sandbox, which denies network
# by default, is the boundary there.)
[shell_environment_policy]
inherit = "none"
EOF
  fi
  cat <<EOF

[model_providers.acp]
name = "acp"
base_url = "http://127.0.0.1:${PROXY_PORT}/v1"
env_key = "ACP_MOCK_KEY"
wire_api = "responses"

[acp]
enabled = false
EOF
}

# The posture above is testable without codex, cargo or a network: print the
# config and stop before the first build or the run directory exists.
# checks/modes.ts asserts on exactly this.
if [ "${ACP_PRINT_CODEX_CONFIG:-}" = "1" ]; then
  codex_config
  exit 0
fi

mkdir -p "$RUN/logs" "$RUN/requests" "$RUN/mock-requests" "$RUN/codex-home" "$RUN/workspace" "$ROOT/bin" \
  || { echo "FATAL: cannot create the run directory under $ROOT (read-only or full disk?)"; exit 1; }

export PATH="$HOME/.cargo/bin:$PATH"
CODEX_BIN=${CODEX_BIN:-codex}   # any codex 0.165 build; override to pin one
REAL_UPSTREAM=${REAL_UPSTREAM:-https://openrouter.ai/api}  # base; /v1/... is appended
SUMMARY='Earlier context, caller-folded: the environment preamble and the first exchange were folded into this line.'
TURN1='TURN1-FOLDME first question: remember the phrase purple-lantern-77.'
TURN2='Turn two: what came before this message?'
TURN3='Turn three: continue.'
TURN4='Turn four: this turn asks for a second, overlapping fold.'
TURN5='Turn five: continue after the refused fold.'
TOOLSUMMARY='Earlier context, caller-folded: the environment preamble and the first question were folded into this line; the tool exchange that follows is untouched.'

echo "== run $RUNID =="

# --- 0. failure ledger ---------------------------------------------------
# Not every fault ends the run: a scenario's evidence is worth more complete
# than truncated, so a broken turn is recorded, counted, and reported at the
# end. Only the things that make the rest meaningless (no codex, no binary, no
# stack) stop the script early.
FAILURES=0
: > "$RUN/logs/failures.log"
fail() {
  echo "FAIL: $*" | tee -a "$RUN/logs/failures.log"
  FAILURES=$((FAILURES + 1))
  return 0
}

command -v "$CODEX_BIN" >/dev/null 2>&1 \
  || { echo "FATAL: codex not found ($CODEX_BIN); install it or set CODEX_BIN"; exit 1; }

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
# The build's own status is the gate, not the tail of a pipeline: the full log
# goes to a file and only its tail is shown, so a compile error is readable
# later instead of being swallowed by `tail`.
echo "-- cargo build (offline)"
if ! ( cd "$ROOT/project" && cargo build --offline ) > "$RUN/logs/build.log" 2>&1; then
  tail -5 "$RUN/logs/build.log"
  echo "FATAL: cargo build failed (full output in $RUN/logs/build.log)"
  exit 1
fi
tail -5 "$RUN/logs/build.log"
cp "$ROOT/project/target/debug/folder-project" "$ROOT/bin/folder-project" \
  || { echo "FATAL: cannot install the built binary into $ROOT/bin"; exit 1; }

# --- 2. codex home -------------------------------------------------------
codex_config > "$RUN/codex-home/config.toml" \
  || { echo "FATAL: cannot write $RUN/codex-home/config.toml"; exit 1; }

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

# The mock is the default upstream; a real model replaces it rather than sitting
# behind it, so the projection sees the same wire traffic either way.
MOCK_PID=""
PROXY_ENV=(
  PROXY_PORT="$PROXY_PORT"
  PROXY_RECORDS="$RUN/requests"
  PROXY_CONTROL="$RUN/control.json"
  FOLDER_PROJECT_BIN="$ROOT/bin/folder-project"
  FOLDER_PROJECT_LOG="$RUN/logs/folder-project.log"
  PROXY_ON_ERROR=passthrough
)
if [ -n "$REAL_MODEL" ]; then
  REAL_UPSTREAM_KEY=${REAL_UPSTREAM_KEY:-${OPENROUTER_API_KEY:-}}
  [ -n "$REAL_UPSTREAM_KEY" ] || {
    echo "FATAL: REAL_MODEL=$REAL_MODEL but no upstream key (set REAL_UPSTREAM_KEY or OPENROUTER_API_KEY)"
    exit 1
  }
  echo "-- upstream: real model $REAL_MODEL via $REAL_UPSTREAM (key not logged)"
  printf 'model=%s\nupstream=%s\n' "$REAL_MODEL" "$REAL_UPSTREAM" > "$RUN/logs/upstream.txt"
  PROXY_ENV+=(
    PROXY_UPSTREAM="$REAL_UPSTREAM"
    PROXY_UPSTREAM_KEY="$REAL_UPSTREAM_KEY"
  )
else
  MOCK_PORT=$MOCK_PORT MOCK_RECORDS="$RUN/mock-requests" MOCK_TOOL_TURN="${MOCK_TOOL_TURN:-0}" \
    bun "$ROOT/mock/mock.ts" > "$RUN/logs/mock.log" 2>&1 &
  MOCK_PID=$!
  PROXY_ENV+=(PROXY_UPSTREAM="http://127.0.0.1:${MOCK_PORT}")
fi

env "${PROXY_ENV[@]}" bun "$ROOT/proxy/proxy.ts" > "$RUN/logs/proxy.log" 2>&1 &
PROXY_PID=$!

for _ in $(seq 1 100); do
  curl -fsS "http://127.0.0.1:${PROXY_PORT}/healthz" >/dev/null 2>&1 && break
  sleep 0.2
done
curl -fsS "http://127.0.0.1:${PROXY_PORT}/healthz" >/dev/null 2>&1 \
  && echo "-- stack up (proxy $PROXY_PORT, ${MOCK_PID:+mock $MOCK_PORT}${REAL_MODEL:+real model})" \
  || { echo "FATAL: proxy did not come up"; cat "$RUN/logs/proxy.log"; exit 1; }
if [ -n "$MOCK_PID" ]; then
  grep -q "listening on" "$RUN/logs/mock.log" || { echo "FATAL: mock did not bind $MOCK_PORT"; cat "$RUN/logs/mock.log"; exit 1; }
  ss -ltnp 2>/dev/null | grep -E ":${MOCK_PORT}|:${PROXY_PORT}" | tee "$RUN/logs/ports.txt"
else
  ss -ltnp 2>/dev/null | grep -E ":${PROXY_PORT}" | tee "$RUN/logs/ports.txt"
fi

# --- 5. the turns --------------------------------------------------------
# A turn that fails is a finding, not a reason to skip the rest: the remaining
# turns still produce the evidence this scenario exists for. The exit code is
# returned to the caller unchanged, and the ledger carries it to the end.
run_turn() { # $1=label, rest=codex args
  local label=$1; shift
  local rc=0
  # HOME is per-run as well: this codex build keeps its rollout store under
  # $HOME, and `resume --last` would otherwise adopt a thread from a previous
  # run (or a corrupted one) and send a history the kernel never saw.
  ( cd "$RUN/workspace" && HOME="$RUN/codex-home" "$CODEX_BIN" "$@" ) > "$RUN/logs/$label.out" 2> "$RUN/logs/$label.err" < /dev/null
  rc=$?
  echo "turn $label exit=$rc" | tee -a "$RUN/logs/exits.log"
  [ "$rc" -eq 0 ] || fail "turn $label exited $rc (see logs/$label.err)"
  return "$rc"
}

run_turn turn1 exec --json --skip-git-repo-check -C "$RUN/workspace" "$TURN1"
run_turn turn2 exec resume --json --skip-git-repo-check --last "$TURN2"
run_turn turn3 exec resume --json --skip-git-repo-check --last "$TURN3"
run_turn turn4-negative exec resume --json --skip-git-repo-check --last "$TURN4"
run_turn turn5-after-refusal exec resume --json --skip-git-repo-check --last "$TURN5"

# --- 5b. retry determinism (independent of codex) ------------------------
# `tee` is the last command of the pipeline, so its status is not the check's:
# PIPESTATUS[0] is.
echo "-- retry determinism"
bash "$ROOT/retry-check.sh" "$RUN/retry" 2>&1 | tee "$RUN/logs/retry.txt"
RETRY_RC=${PIPESTATUS[0]}
[ "$RETRY_RC" -eq 0 ] || fail "retry determinism check exited $RETRY_RC (see logs/retry.txt)"

# --- 5c. did the scenario produce the behaviour it exists to show? -------
# The turns above can all exit 0 while the projection did nothing. These are
# the assertions over the recorded requests, before the stack goes away.
echo "-- scenario assertions ($SCENARIO)"
bun "$ROOT/checks/verify.ts" scenario "$RUN" "$SCENARIO" | tee "$RUN/logs/assertions.txt"
ASSERT_RC=${PIPESTATUS[0]}
[ "$ASSERT_RC" -eq 0 ] || fail "scenario $SCENARIO assertions failed (see logs/assertions.txt)"

# --- 6. shut the stack down ---------------------------------------------
sleep 0.5
PIDS="$PROXY_PID"
[ -n "${MOCK_PID:-}" ] && PIDS="$PIDS $MOCK_PID"
kill $PIDS 2>/dev/null
wait $PIDS 2>/dev/null

# --- 7. index ------------------------------------------------------------
echo
echo "== evidence: $RUN =="
ls -1 "$RUN/logs" "$RUN/requests" "$RUN/mock-requests" 2>/dev/null | head -50
echo
echo "-- exits"; cat "$RUN/logs/exits.log" 2>/dev/null
echo
echo "-- folder-project tail"; tail -20 "$RUN/logs/folder-project.log" 2>/dev/null
echo
echo "-- proxy tail"; tail -20 "$RUN/logs/proxy.log" 2>/dev/null

# --- 8. verdict ----------------------------------------------------------
# The index above is printed either way: a failed run is still evidence. The
# exit status is the ledger's, never the last command's.
echo
if [ "$FAILURES" -gt 0 ]; then
  echo "== RUN FAILED: $FAILURES failure(s), see $RUN/logs/failures.log =="
  exit 1
fi
echo "== RUN OK: $RUNID =="

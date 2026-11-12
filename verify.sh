#!/usr/bin/env bash
# One fail-fast verification entry point: Lean formalization, kernel tests and
# (with --oc2) the OC2 daemon checks.
#
# Why this script exists: those three suites used to be run by hand, in
# different terminals, against hand-copied trees, and the report then listed a
# sha256 per file it claimed to have run. That is a hash nobody can reproduce.
# Here the tree is packed from this working copy, every step stops the run on
# its first failure, and the only thing the report has to name is the commit.
#
# Rust and Lean run only on CT104 (10.250.250.6) inside its LXC, per the
# workspace rule: no Rust toolchain is installed or driven on the vault host.
# The working copy is packed, shipped over ssh, unpacked with --no-same-owner
# (a root-owned extraction, so git does not refuse the checkout as dubious
# ownership) and removed again on exit.
#
# Usage:
#   ./verify.sh              # Lean build, axiom sweep, kernel tests
#   ./verify.sh --oc2        # ... and build + run the OC2 checks against it
#   ./verify.sh --evidence   # refuse a dirty tree: the run then describes HEAD
#   ./verify.sh --keep       # leave the staged tree on CT104 for inspection
#
# Environment:
#   VERIFY_REMOTE   ssh target of the Proxmox node   (default root@10.250.250.6)
#   VERIFY_CT       LXC id to run inside              (default 104)
#   VERIFY_SSH_KEY  identity file                     (default the vault key)
#   VERIFY_OC2      path to the acp-oc2 checkout      (default ../acp-oc2)
#   CHECK_BUDGET_S  wall-clock bound per OC2 check    (default 900)
#
# What an OC2 check's status means, never a verdict: 124 the bound expired (a hang),
# 137 SIGKILL by the bound's -k escalation or an outside kill, 125/126/127 the bound
# or interpreter could not run it, anything else the check's own failure. A daemon
# outside the process group survives it, so the host must be exclusive before a run (R54).
#
# A dirty working tree is verified as it stands but is never announced as the
# commit's evidence: the run names the uncommitted paths it packed and its last
# line says `iteration`, never `evidence`. A clean tree run without --evidence
# says `clean`, which is still not a statement about the commit. --evidence
# refuses a dirty tree instead, so a green `evidence:` line always means the
# commit was tested.
#
# `ACP_OC2_ALLOW_DIRTY=1` is forwarded to the OC2 build, which otherwise
# refuses a sibling checkout with tracked modifications; --evidence rejects it.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
NAME="$(basename "$ROOT")"
REMOTE="${VERIFY_REMOTE:-root@10.250.250.6}"
CT="${VERIFY_CT:-104}"
KEY="${VERIFY_SSH_KEY:-/mnt/vault/.private/ssh-keys/active/id_ed25519_proxmox}"
OC2="${VERIFY_OC2:-$ROOT/../acp-oc2}"
OC2_NAME="$(basename "$OC2")"

RUN_OC2=0
KEEP=0
EVIDENCE=0
for arg in "$@"; do
  case "$arg" in
    --oc2) RUN_OC2=1 ;;
    --keep) KEEP=1 ;;
    --evidence) EVIDENCE=1 ;;
    -h|--help) sed -n '2,35p' "${BASH_SOURCE[0]}"; exit 0 ;;
    *) echo "verify.sh: unknown argument: $arg" >&2; exit 2 ;;
  esac
done

SSH_OPTS=(-o ControlMaster=no -o ControlPath=none -o StrictHostKeyChecking=no -i "$KEY")
STAGE="/tmp/work/acp-verify-$$"
STEP=0
START=$(date +%s)

say() { printf '\n== %s\n' "$*"; }
ok()  { printf 'ok   %s\n' "$*"; }
die() { printf 'FAIL %s\n' "$*" >&2; exit 1; }

# The budget is validated here, before any work: a malformed value would otherwise
# reach the container and come back as a timing-tool failure that reads like the
# check's own. Unset or empty means the default, 900.
CHECK_BUDGET_S="${CHECK_BUDGET_S:-900}"
case "$CHECK_BUDGET_S" in
  *[!0-9]* | 0) die "CHECK_BUDGET_S is not a positive integer: $CHECK_BUDGET_S" ;;
esac

# Run a script (stdin, quoted heredoc) inside the container. Every argument is
# passed as one positional argument (`%q`, so a list of check names arrives as a
# list and not as one argument), so nothing in the script body is expanded twice:
# no quoting layer can mangle a grep pattern.
in_ct() {
  local args
  args=$(printf ' %q' "$@")
  ssh "${SSH_OPTS[@]}" "$REMOTE" \
    "pct exec $CT -- env HOME=/root PATH=/opt/anprc-tc/elan/bin:/root/.cargo/bin:/usr/local/bin:/usr/bin:/bin ELAN_HOME=/opt/anprc-tc/elan${ACP_OC2_ALLOW_DIRTY:+ ACP_OC2_ALLOW_DIRTY=$ACP_OC2_ALLOW_DIRTY} /bin/sh -s --$args"
}

cleanup() {
  if [ "$KEEP" -eq 1 ]; then
    printf '\nstaged tree kept at %s on CT %s\n' "$STAGE" "$CT"
  else
    in_ct "$STAGE" </dev/null >/dev/null 2>&1 <<'SH' || true
rm -rf "$1"
SH
  fi
}
trap cleanup EXIT

# ---------------------------------------------------------------- what is verified
# The commit and the bytes are two different claims. `git rev-parse HEAD` names
# the commit; `git status --porcelain` says whether the tree about to be packed is
# still that commit. A dirty run stays useful for iteration, so it is allowed —
# but it is labelled `iteration` at both ends and never prints `evidence`;
# `--evidence` refuses a dirty tree instead.
say "tree"
HEAD_REV="$(git -C "$ROOT" rev-parse HEAD)"
DIRTY_COUNT="$(git -C "$ROOT" status --porcelain | wc -l | tr -d ' ')"
printf 'acp-rust  %s\n' "$HEAD_REV"
OC2_REV=""
OC2_DIRTY_COUNT=0
if [ "$RUN_OC2" -eq 1 ]; then
  [ -d "$OC2" ] || die "no acp-oc2 checkout at $OC2"
  OC2_REV="$(git -C "$OC2" rev-parse HEAD)"
  OC2_DIRTY_COUNT="$(git -C "$OC2" status --porcelain | wc -l | tr -d ' ')"
  printf 'acp-oc2   %s\n' "$OC2_REV"
fi
TOTAL_DIRTY=$((DIRTY_COUNT + OC2_DIRTY_COUNT))

if [ "$EVIDENCE" -eq 1 ]; then
  if [ "$DIRTY_COUNT" -gt 0 ]; then
    git -C "$ROOT" status --porcelain >&2
    die "evidence mode: $DIRTY_COUNT uncommitted path(s); evidence names $HEAD_REV, not this tree"
  fi
  if [ "$OC2_DIRTY_COUNT" -gt 0 ]; then
    git -C "$OC2" status --porcelain >&2
    die "evidence mode: acp-oc2 has $OC2_DIRTY_COUNT uncommitted path(s)"
  fi
  [ -z "${ACP_OC2_ALLOW_DIRTY:-}" ] || die "evidence mode refuses ACP_OC2_ALLOW_DIRTY"
  ok "mode evidence: the run describes $HEAD_REV${OC2_REV:+ and acp-oc2 $OC2_REV}"
elif [ "$DIRTY_COUNT" -gt 0 ]; then
  printf 'mode      iteration: packed %s with %s uncommitted path(s)\n' "$HEAD_REV" "$DIRTY_COUNT"
  git -C "$ROOT" status --porcelain | sed 's/^/          /' | head -20
else
  ok "mode iteration on a clean tree at $HEAD_REV"
fi
TOTAL_DIRTY=$((DIRTY_COUNT + OC2_DIRTY_COUNT))

# ---------------------------------------------------------------- stage
say "stage"
tar -C "$(dirname "$ROOT")" -czf - --exclude=target "$NAME" \
  | ssh "${SSH_OPTS[@]}" "$REMOTE" "pct exec $CT -- mkdir -p $STAGE && pct exec $CT -- tar -C $STAGE --no-same-owner -xzf -" \
  || die "cannot stage acp-rust"
if [ "$RUN_OC2" -eq 1 ]; then
  tar -C "$(dirname "$OC2")" -czf - --exclude=target "$OC2_NAME" \
    | ssh "${SSH_OPTS[@]}" "$REMOTE" "pct exec $CT -- tar -C $STAGE --no-same-owner -xzf -" \
    || die "cannot stage acp-oc2"
fi
ok "staged at $STAGE"

# ---------------------------------------------------------------- lean build
say "lake build"
STEP=$((STEP + 1))
in_ct "$STAGE" "$NAME" <<'SH' || die "lake build"
cd "$1/$2/docs/evidence/acp-formal-2026-11-03" || exit 1
if ! lake build > "$1/lake-build.log" 2>&1; then
  tail -40 "$1/lake-build.log" >&2
  exit 1
fi
grep -E 'Build completed successfully' "$1/lake-build.log" | tail -1
SH
ok "lean builds"

# ---------------------------------------------------------------- axiom sweep
# Generated from the sources, never hand-maintained: every declaration the sweep
# names is one the build just checked. `#print axioms` is also the semantic test
# for `sorry` (it shows up as `sorryAx`), for classical choice and for
# `native_decide` (which reaches the kernel through `Lean.ofReduceBool`).
#
# The verdict is an allowlist, not a denylist: every axiom the sweep prints must
# be one of `propext` and `Quot.sound`. A named denylist would pass silently on
# any axiom nobody thought to name, so the sweep instead refuses anything else.
# Planted controls (`sorry`, `native_decide`) are compiled and must be rejected
# by the same check, so a sweep that stops detecting is itself a failure.
say "axiom sweep"
STEP=$((STEP + 1))
in_ct "$STAGE" "$NAME" <<'SH' || die "axiom sweep"
cd "$1/$2/docs/evidence/acp-formal-2026-11-03" || exit 1

# Every axiom name a `#print axioms` log mentions, one per line. Lines of the
# form "'foo' does not depend on any axioms" contribute nothing.
axioms_of() {
  awk '
    /depends on axioms: \[/ {
      s = $0
      sub(/.*\[/, "", s)
      sub(/\].*/, "", s)
      n = split(s, a, ",")
      for (i = 1; i <= n; i++) {
        gsub(/^ +| +$/, "", a[i])
        if (a[i] != "") print a[i]
      }
    }
  ' "$1"
}

# An allowlist check: the log passes only if every axiom it names is one of the
# two the Lean kernel can justify without trusting anything. `grep -vx` exits 1
# when every line matched, i.e. on exactly the success case, so the status must
# not escape — otherwise `set -e` aborts the sweep whenever it is clean.
allowed_axioms() {
  axioms_of "$1" | sort -u | grep -vx -e propext -e 'Quot.sound' || true
}

# Self-test of the detector itself, before it is pointed at the real log: a clean
# log must report nothing and exit zero, a planted axiom must be reported.
printf "'x' depends on axioms: [propext, Quot.sound]\n" > "$1/clean.log"
if [ -n "$(allowed_axioms "$1/clean.log")" ]; then
  echo "sweep self-test: a clean log was reported as offending" >&2
  exit 1
fi
printf "'x' depends on axioms: [propext, Classical.choice]\n" > "$1/dirty.log"
if [ -z "$(allowed_axioms "$1/dirty.log")" ]; then
  echo "sweep self-test: Classical.choice was not reported" >&2
  exit 1
fi

{
  printf 'import AcpFormal\n\nopen Acp Acp.FamilyExamples Acp.ValidationExamples Acp.DecomposeExamples Acp.ReconcileExamples Acp.Disp\n\n'
  # Anchored at the line start so prose that mentions a keyword is not mistaken
  # for a declaration, but tolerant of attributes and modifiers so a prefixed
  # declaration is still named. An anonymous `instance` has no name to print and
  # is skipped by the `[[:space:]]+name` requirement.
  grep -hoE "^(@\[[^]]*\][[:space:]]*)?[[:space:]]*((private|protected|noncomputable|partial|unsafe)[[:space:]]+)*(theorem|lemma|def|abbrev|instance|opaque|structure|inductive|class)[[:space:]]+[A-Za-z_][A-Za-z0-9_'!?]*" AcpFormal/*.lean \
    | awk '{print $NF}' | sort -u | sed 's/^/#print axioms /'
} > CheckAxiomsAll.lean

# The sweep must actually assert something: a header and an empty list would let
# every check below pass while nothing was tested. Count the assertions the file
# really carries and refuse a sweep that would check no declaration, or that
# checks fewer declarations than the sources name.
declared=$(grep -c '^#print axioms ' CheckAxiomsAll.lean || true)
if [ "$declared" -eq 0 ]; then
  echo "sweep self-test: the generated sweep asserts nothing" >&2
  exit 1
fi
named=$(grep -hoE "^(@\[[^]]*\][[:space:]]*)?[[:space:]]*((private|protected|noncomputable|partial|unsafe)[[:space:]]+)*(theorem|lemma|def|abbrev|instance|opaque|structure|inductive|class)[[:space:]]+[A-Za-z_][A-Za-z0-9_'!?]*" AcpFormal/*.lean \
  | awk '{print $NF}' | sort -u | wc -l | tr -d ' ')
if [ "$declared" -ne "$named" ]; then
  echo "sweep self-test: $named declarations named but $declared assertions written" >&2
  exit 1
fi

if ! lake env lean CheckAxiomsAll.lean > "$1/axioms.log" 2>&1; then
  grep -m5 'error' "$1/axioms.log" >&2
  exit 1
fi
n=$declared
if grep -q '^error' "$1/axioms.log"; then
  tail -20 "$1/axioms.log" >&2
  echo "sweep errors over $n declarations" >&2
  exit 1
fi

# Negative controls: the detector must reject axioms it exists to catch. Both
# controls are compiled here, so this also proves the control is well-formed.
cat > Controls.lean <<'LEAN'
theorem ctrl_sorry : True := by sorry
theorem ctrl_native : 2 + 2 = 4 := by native_decide

#print axioms ctrl_sorry
#print axioms ctrl_native
LEAN
if ! lake env lean Controls.lean > "$1/controls.log" 2>&1; then
  echo "negative controls do not compile:" >&2
  cat "$1/controls.log" >&2
  exit 1
fi
for want in sorryAx Lean.ofReduceBool; do
  if ! axioms_of "$1/controls.log" | grep -qx "$want"; then
    echo "negative controls: $want was planted but not reported" >&2
    cat "$1/controls.log" >&2
    exit 1
  fi
done
if [ -z "$(allowed_axioms "$1/controls.log")" ]; then
  echo "negative controls: the allowlist accepted a planted axiom" >&2
  cat "$1/controls.log" >&2
  exit 1
fi

extra=$(allowed_axioms "$1/axioms.log")
if [ -n "$extra" ]; then
  echo "axioms outside {propext, Quot.sound}:" >&2
  echo "$extra" >&2
  printf '%s\n' "$extra" > "$1/axioms-extra.txt"
  grep -F -f "$1/axioms-extra.txt" "$1/axioms.log" | head -10 >&2
  exit 1
fi

echo "$n declarations: every axiom is propext or Quot.sound; controls rejected (sorryAx, Lean.ofReduceBool)"
SH
ok "axiom-free apart from propext/Quot.sound"

# ---------------------------------------------------------------- kernel tests
say "cargo test (-Dwarnings)"
STEP=$((STEP + 1))
in_ct "$STAGE" "$NAME" <<'SH' || die "cargo test"
cd "$1/$2" || exit 1
# -Dwarnings so "no warnings" is a result of this run, not something remembered from
# an earlier one: the kernel crate declares no dependencies, so the flag judges only
# this repository's own code. A warning fails the run and prints the compiler's text.
if ! RUSTFLAGS="-Dwarnings" cargo test --offline > "$1/cargo-test.log" 2>&1; then
  tail -40 "$1/cargo-test.log" >&2
  exit 1
fi
grep -E '^test result' "$1/cargo-test.log"
SH

# ---------------------------------------------------------------- oc2
if [ "$RUN_OC2" -eq 1 ]; then
  say "oc2 build"
  STEP=$((STEP + 1))
  in_ct "$STAGE" "$OC2_NAME" <<'SH' || die "oc2 build"
cd "$1/$2/project" || exit 1
if ! cargo build --offline > "$1/oc2-build.log" 2>&1; then
  tail -40 "$1/oc2-build.log" >&2
  exit 1
fi
tail -1 "$1/oc2-build.log"
SH

  # Discovered, never listed: a check file that exists in the sibling runs here
  # without this script being edited, so a newly added check cannot be silently
  # skipped by a stale list. `pin` runs first because it is the cheapest way to
  # learn that the kernel revision is not the one these checks name; the rest run
  # in byte order, which is the same order on every host.
  CHECKS=()
  if [ -f "$OC2/checks/pin.ts" ]; then CHECKS=(pin); fi
  while IFS= read -r path; do
    name="$(basename "$path" .ts)"
    if [ "$name" != pin ]; then CHECKS+=("$name"); fi
  done < <(LC_ALL=C ls "$OC2"/checks/*.ts 2>/dev/null)
  [ "${#CHECKS[@]}" -gt 0 ] || die "no OC2 checks found in $OC2/checks"
  say "oc2 checks (${#CHECKS[@]} discovered in $OC2/checks)"
  STEP=$((STEP + 1))
  # Fail fast: the loop stops at the first check that exits non-zero and prints
  # that check's own output, instead of running them all and reporting a count at
  # the end.
  in_ct "$STAGE" "$OC2_NAME" "$CHECK_BUDGET_S" "${CHECKS[@]}" <<'SH' || die "oc2 checks"
stage="$1"; sibling="$2"; budget="$3"
cd "$stage/$sibling" || exit 1
shift 3
# Two probes before the first check, through the same `timeout -k` form the loop
# uses. A bound that cannot work here — no timeout, a wrapper that always succeeds,
# a clock that never expires — would otherwise turn every hang into a false `ok`,
# so the child first proves the bound passes an immediate command and expires a
# slow one; either answer is about this host's timing tool, not about a helper.
probe=0
timeout -k 1 5 true || probe=$?
if [ "$probe" -ne 0 ]; then
  echo "FAIL bound: the wall-clock bound does not work on this host (probe returned $probe); no check verdict from this run is a verdict" >&2
  exit 1
fi
probe=0
timeout -k 1 1 sleep 5 || probe=$?
if [ "$probe" -ne 124 ]; then
  echo "FAIL bound: the wall-clock bound does not work on this host (probe returned $probe); no check verdict from this run is a verdict" >&2
  exit 1
fi
# A check that starts a daemon and exits leaves it running: the bound ends the
# check's process group, not a process that left it. This is a warning and never a
# failure — an unrelated process may carry the name — but while one is alive a later
# run on this host says something about what was already running, not about the code.
# It prints on both endings: the daemon a failed check leaves behind is the one most
# likely to spoil the next run.
leftover_note() {
  if command -v pgrep >/dev/null 2>&1; then
    leftover=$(pgrep -x acp-oc2d 2>/dev/null || true)
  else
    leftover=
  fi
  if [ -n "$leftover" ]; then
    count=0
    pids=
    for pid in $leftover; do
      count=$((count + 1))
      pids="${pids:+$pids }$pid"
    done
    echo "note: $count acp-oc2d process(es) still alive after the checks: $pids — a later run on this host is not evidence until they are gone"
  fi
}
for f in "$@"; do
  # A check that never returns is not a verdict: it is a gate that cannot say
  # anything. The bound is external to the check on purpose — a check whose own
  # event loop has stopped cannot time itself out, so the watchdog has to be the
  # process that spawns it. Exceeding the bound fails by name with the log tail,
  # the same shape as any other failure, and says how long it waited.
  if timeout -k 10 "$budget" bun "checks/$f.ts" > "$stage/check-$f.log" 2>&1; then
    echo "ok   $f"
  else
    status=$?
    case "$status" in
      124)
        echo "FAIL $f: the check did not finish within ${budget}s (status 124: the bound expired); this is a hang, not a verdict" >&2
        ;;
      137)
        echo "FAIL $f: the check's process was killed with SIGKILL after ${budget}s (status 137: the bound's own escalation or an external kill); no verdict was produced" >&2
        ;;
      125 | 126 | 127)
        echo "FAIL $f: the bound could not run the check (status $status: the timing tool or the interpreter refused the invocation); this is not the check's verdict" >&2
        ;;
      *)
        echo "FAIL $f" >&2
        ;;
    esac
    tail -30 "$stage/check-$f.log" >&2
    leftover_note
    exit 1
  fi
done
leftover_note
SH
fi

# ---------------------------------------------------------------- done
ELAPSED=$(( $(date +%s) - START ))
if [ "$TOTAL_DIRTY" -gt 0 ]; then
  printf '\niteration: %d steps passed in %ds at acp-rust %s' "$STEP" "$ELAPSED" "$HEAD_REV"
  if [ "$RUN_OC2" -eq 1 ]; then printf ' / acp-oc2 %s' "$OC2_REV"; fi
  printf '\n'
  printf '%s uncommitted path(s) were packed: this result is not evidence for %s\n' \
    "$TOTAL_DIRTY" "$HEAD_REV" >&2
  printf 'commit and run ./verify.sh --evidence to state it as evidence\n' >&2
else
  if [ "$EVIDENCE" -eq 1 ]; then
    printf '\nevidence: %d steps passed in %ds at acp-rust %s clean' "$STEP" "$ELAPSED" "$HEAD_REV"
    if [ "$RUN_OC2" -eq 1 ]; then printf ' / acp-oc2 %s clean' "$OC2_REV"; fi
    printf '\n'
  else
    # A clean tree run without --evidence is still not a statement about the
    # commit: only --evidence promises that, so this line must not use the word.
    printf '\nclean: %d steps passed in %ds at acp-rust %s, no uncommitted path(s)' "$STEP" "$ELAPSED" "$HEAD_REV"
    if [ "$RUN_OC2" -eq 1 ]; then printf ' / acp-oc2 %s' "$OC2_REV"; fi
    printf '\n'
    printf 'run ./verify.sh --evidence to state this result as evidence\n' >&2
  fi
fi

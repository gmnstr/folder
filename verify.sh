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
# Rust and Lean run only inside the test container, reached through the lab host
# named by VERIFY_REMOTE, per the workspace rule: no Rust toolchain is installed or
# driven on the machine that runs this script.
# The working copy is packed, shipped over ssh, unpacked with --no-same-owner
# (a root-owned extraction, so git does not refuse the checkout as dubious
# ownership) and removed again on exit.
#
# Usage:
#   ./verify.sh              # Lean build, axiom sweep, kernel tests
#   ./verify.sh --oc2        # ... and build + run the OC2 checks against it
#   ./verify.sh --evidence   # refuse a dirty tree: the run then describes HEAD
#   ./verify.sh --keep       # leave the staged tree in the container for inspection
#
# Required: VERIFY_REMOTE, VERIFY_CT and VERIFY_SSH_KEY. The script has no default for
# any of them. A plain `cargo test` in the repository needs none of them.
#   VERIFY_REMOTE   ssh target of the lab host that runs the container (user@host)
#   VERIFY_CT       id of that container on the lab host
#   VERIFY_SSH_KEY  identity file for VERIFY_REMOTE
# Optional:
#   VERIFY_ELAN_HOME  elan directory inside the container (default /root/.elan)
#   VERIFY_OC2      path to the folder-oc2 checkout      (default ../folder-oc2)
#   CHECK_BUDGET_S  wall-clock bound per OC2 check    (default 900, floor 5)
#   FOLDER_ALLOW_BUSY_HOST=1  run the OC2 checks although a folder-oc2d is already
#                   alive: diagnostic only, never evidence
#
# What an OC2 check's status means, never a verdict: 124 the bound expired (a hang —
# a budget under which any check expires is suspect before the check is);
# 125/126/127 the bound or interpreter could not run it; 137 the check or the bound
# was killed with SIGKILL from outside this script, because GNU timeout's own expiry,
# including its `-k` escalation, exits 124; any other status >= 128 the check died
# from that signal; anything else the check's own failure. A daemon outside the
# process group survives the bound, so the OC2 step probes for folder-oc2d before its
# first check, after every check that passes, and again after its last: a daemon
# already alive, one that a check left behind, a probe that cannot answer, or a
# survivor fails the run (R54).
#
# A dirty working tree is verified as it stands but is never announced as the
# commit's evidence: the run names the uncommitted paths it packed and its last
# line says `iteration`, never `evidence`. A clean tree run without --evidence
# says `clean`, which is still not a statement about the commit. --evidence
# refuses a dirty tree instead, so a green `evidence:` line always means the
# commit was tested.
#
# `FOLDER_OC2_ALLOW_DIRTY=1` is forwarded to the OC2 build, which otherwise
# refuses a sibling checkout with tracked modifications; --evidence rejects it.
# Its former name, ACP_OC2_ALLOW_DIRTY, is still honoured and treated the same.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
NAME="$(basename "$ROOT")"
REMOTE="${VERIFY_REMOTE:-}"
CT="${VERIFY_CT:-}"
KEY="${VERIFY_SSH_KEY:-}"
# The container tool of the lab host; the script names it once, here.
LXC=pct
# Lean toolchain directory inside the container.
ELAN="${VERIFY_ELAN_HOME:-/root/.elan}"
OC2="${VERIFY_OC2:-$ROOT/../folder-oc2}"
OC2_NAME="$(basename "$OC2")"

RUN_OC2=0
KEEP=0
EVIDENCE=0
# Set when the OC2 body reports that it accepted a non-exclusive host (its exit
# status 3): the ending then prints a diagnostic line, never an evidence claim.
HOST_DIRTY=0
for arg in "$@"; do
  case "$arg" in
    --oc2) RUN_OC2=1 ;;
    --keep) KEEP=1 ;;
    --evidence) EVIDENCE=1 ;;
    -h|--help) sed -n '2,55p' "${BASH_SOURCE[0]}"; exit 0 ;;
    *) echo "verify.sh: unknown argument: $arg" >&2; exit 2 ;;
  esac
done

SSH_OPTS=(-o ControlMaster=no -o ControlPath=none -o StrictHostKeyChecking=no -i "$KEY")
STAGE="/tmp/work/folder-verify-$$"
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
# A budget that expires a healthy check reports a hang that did not happen, so it is
# refused before the first step: the OC2 checks spawn processes and are not
# sub-second work, and 5 s is the floor at which a pass still means a pass.
if [ "$CHECK_BUDGET_S" -lt 5 ]; then
  die "CHECK_BUDGET_S is below the 5 s floor: $CHECK_BUDGET_S — a budget that expires healthy checks is a budget defect, not a hang"
fi

# Each setting is required before any work starts: a run without one would otherwise
# fail partway, after the tree was packed. A plain `cargo test` needs none of them.
for setting in VERIFY_REMOTE:"$REMOTE" VERIFY_CT:"$CT" VERIFY_SSH_KEY:"$KEY"; do
  name="${setting%%:*}"
  value="${setting#*:}"
  [ -n "$value" ] || die "$name is required: set it to the lab host, container or key this script uses (see the Environment list above). A plain cargo test needs none of VERIFY_REMOTE, VERIFY_CT or VERIFY_SSH_KEY."
done

# Run a script (stdin, quoted heredoc) inside the container. Every argument is
# passed as one positional argument (`%q`, so a list of check names arrives as a
# list and not as one argument), so nothing in the script body is expanded twice:
# no quoting layer can mangle a grep pattern. The two opt-in flags are the only
# environment the body reads from outside: the daemon probe and the check loop
# both run inside the container, where the daemons they judge live.
in_ct() {
  local args flags
  args=$(printf ' %q' "$@")
  # Both opt-in flags are appended as `NAME=1` — a constant, never the operator's
  # value — so no environment string is spliced into the remote command line and
  # a stray value cannot arrive there as syntax. `1` is also the only value either
  # body honours, so nothing a body could act on is lost.
  flags=
  # Both spellings go across: a folder-oc2 checkout from before the rename reads
  # only the former one.
  if [ "${FOLDER_OC2_ALLOW_DIRTY-${ACP_OC2_ALLOW_DIRTY-}}" = 1 ]; then
    flags="$flags FOLDER_OC2_ALLOW_DIRTY=1 ACP_OC2_ALLOW_DIRTY=1"
  fi
  if [ "${FOLDER_ALLOW_BUSY_HOST:-}" = 1 ]; then
    flags="$flags FOLDER_ALLOW_BUSY_HOST=1"
  fi
  ssh "${SSH_OPTS[@]}" "$REMOTE" \
    "$LXC exec $CT -- env HOME=/root PATH=$ELAN/bin:/root/.cargo/bin:/usr/local/bin:/usr/bin:/bin ELAN_HOME=$ELAN$flags /bin/sh -s --$args"
}

cleanup() {
  if [ "$KEEP" -eq 1 ]; then
    printf '\nstaged tree kept at %s in container %s\n' "$STAGE" "$CT"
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
printf 'folder      %s\n' "$HEAD_REV"
OC2_REV=""
OC2_DIRTY_COUNT=0
if [ "$RUN_OC2" -eq 1 ]; then
  [ -d "$OC2" ] || die "no folder-oc2 checkout at $OC2"
  OC2_REV="$(git -C "$OC2" rev-parse HEAD)"
  OC2_DIRTY_COUNT="$(git -C "$OC2" status --porcelain | wc -l | tr -d ' ')"
  printf 'folder-oc2  %s\n' "$OC2_REV"
fi
TOTAL_DIRTY=$((DIRTY_COUNT + OC2_DIRTY_COUNT))

if [ "$EVIDENCE" -eq 1 ]; then
  if [ "$DIRTY_COUNT" -gt 0 ]; then
    git -C "$ROOT" status --porcelain >&2
    die "evidence mode: $DIRTY_COUNT uncommitted path(s); evidence names $HEAD_REV, not this tree"
  fi
  if [ "$OC2_DIRTY_COUNT" -gt 0 ]; then
    git -C "$OC2" status --porcelain >&2
    die "evidence mode: folder-oc2 has $OC2_DIRTY_COUNT uncommitted path(s)"
  fi
  [ -z "${FOLDER_OC2_ALLOW_DIRTY:-}${ACP_OC2_ALLOW_DIRTY:-}" ] || die "evidence mode refuses FOLDER_OC2_ALLOW_DIRTY (and its former name ACP_OC2_ALLOW_DIRTY)"
  ok "mode evidence: the run describes $HEAD_REV${OC2_REV:+ and folder-oc2 $OC2_REV}"
elif [ "$DIRTY_COUNT" -gt 0 ]; then
  printf 'mode      iteration: packed %s with %s uncommitted path(s)\n' "$HEAD_REV" "$DIRTY_COUNT"
  git -C "$ROOT" status --porcelain | sed 's/^/          /' | head -20
else
  ok "mode iteration on a clean tree at $HEAD_REV"
fi
TOTAL_DIRTY=$((DIRTY_COUNT + OC2_DIRTY_COUNT))

# ---------------------------------------------------------------- stage
say "stage"
# COPYFILE_DISABLE: on macOS, tar otherwise adds a ._ companion for every file with an
# extended attribute, and a check that lists a fixture directory reads those as fixtures.
COPYFILE_DISABLE=1 tar -C "$(dirname "$ROOT")" -czf - --exclude=target "$NAME" \
  | ssh "${SSH_OPTS[@]}" "$REMOTE" "$LXC exec $CT -- mkdir -p $STAGE && $LXC exec $CT -- tar -C $STAGE --no-same-owner -xzf -" \
  || die "cannot stage folder"
if [ "$RUN_OC2" -eq 1 ]; then
  COPYFILE_DISABLE=1 tar -C "$(dirname "$OC2")" -czf - --exclude=target "$OC2_NAME" \
    | ssh "${SSH_OPTS[@]}" "$REMOTE" "$LXC exec $CT -- tar -C $STAGE --no-same-owner -xzf -" \
    || die "cannot stage folder-oc2"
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
# Exit 0 is the tool's claim, not the build's result: only a completion line makes
# this step a verified build, so an empty or silent log fails here instead of
# printing `ok` over nothing.
if ! grep -qE 'Build completed successfully' "$1/lake-build.log"; then
  echo "lake build: no 'Build completed successfully' line in $1/lake-build.log although lake exited 0; the step is not verified by empty output" >&2
  tail -20 "$1/lake-build.log" >&2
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
# As with the Lean build: a zero exit with no `test result` line means nothing ran
# that this step can report, so an empty result set is a failure, not `ok`.
if ! grep -qE '^test result' "$1/cargo-test.log"; then
  echo "cargo test: no 'test result' line in $1/cargo-test.log although cargo exited 0; the step is not verified by empty output" >&2
  tail -20 "$1/cargo-test.log" >&2
  exit 1
fi
# A suite that ran nothing is not a passing test step: `test result: ok. 0 passed`
# is exactly what an empty or fully filtered-out suite reports, and it would
# otherwise pass this gate while proving nothing about the kernel.
if ! grep -qE '^test result: ok\. [1-9][0-9]* passed' "$1/cargo-test.log"; then
  echo "cargo test: $1/cargo-test.log reports no passing test; a run that executed none is not a passing test step" >&2
  tail -20 "$1/cargo-test.log" >&2
  exit 1
fi
grep -E '^test result' "$1/cargo-test.log"
SH

# ---------------------------------------------------------------- oc2
if [ "$RUN_OC2" -eq 1 ]; then
  say "oc2 build"
  STEP=$((STEP + 1))
  in_ct "$STAGE" "$OC2_NAME" <<'SH' || die "oc2 build"
cd "$1/$2" || exit 1
if ! bun checks/pin.ts --link > "$1/oc2-link.log" 2>&1; then
  tail -20 "$1/oc2-link.log" >&2
  exit 1
fi
cd "$1/$2/project" || exit 1
if ! cargo build --offline > "$1/oc2-build.log" 2>&1; then
  tail -40 "$1/oc2-build.log" >&2
  exit 1
fi
# As with the Lean build and the tests: a zero exit with no completion line means
# the build this step reports is not one that finished, and the daemon the checks
# would run may be the previous one. Cargo prints its status words right-aligned in
# a fixed field, so the real line is `    Finished dev [unoptimized + debuginfo]
# target(s) in 1.2s` — the anchor allows that leading space and still demands a
# line only a completed build produces, so an empty or truncated log fails by name
# instead of printing whatever happens to be on its last line.
if ! grep -qE '^[[:space:]]*Finished' "$1/oc2-build.log"; then
  echo "FAIL oc2 build: the build produced no completion line; the daemon the checks would run may be stale" >&2
  tail -20 "$1/oc2-build.log" >&2
  exit 1
fi
tail -1 "$1/oc2-build.log"
if ! cargo build --release --offline --bin folder-oc2d > "$1/oc2-release-build.log" 2>&1; then
  tail -40 "$1/oc2-release-build.log" >&2
  exit 1
fi
if ! grep -qE '^[[:space:]]*Finished' "$1/oc2-release-build.log"; then
  echo "FAIL oc2 release build: no completion line" >&2
  tail -20 "$1/oc2-release-build.log" >&2
  exit 1
fi
tail -1 "$1/oc2-release-build.log"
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
  # the end. Status 3 is the one exception: the body ran every check and passed
  # them, but declared the host non-exclusive, so the run is diagnostic and the
  # ending line must say that instead of claiming evidence. The status is not taken
  # on trust either — the body's `host-dirty:` marker has to be in its output — so
  # its stdout is captured here instead of streamed.
  oc2_status=0
  oc2_log=$(in_ct "$STAGE" "$OC2_NAME" "$CHECK_BUDGET_S" "${CHECKS[@]}" <<'SH'
stage="$1"; sibling="$2"; budget="$3"
cd "$stage/$sibling" || exit 1
shift 3
# Set when this run accepted a non-exclusive host, so the ending can say so; it
# leaves the body as exit status 3, because the ending line is the parent's.
host_dirty=0
# `folder-oc2d` is the product's binary name in this workspace, so the probe is
# name-exact on purpose: it asks about the one daemon a check here leaves behind.
# A probe that cannot answer is a bound failure, never a pass — its silence is
# trusted only when pgrep really said "no match" (status 1). Returns the pids on
# one line, nothing when there are none, and 2 after explaining why on stderr.
probe_daemons() {
  if ! command -v pgrep >/dev/null 2>&1; then
    echo "FAIL bound: pgrep is not available on this host (status 127: command not found), so the folder-oc2d probe cannot answer; no check verdict from this run is a verdict" >&2
    return 2
  fi
  found=$(pgrep -x folder-oc2d 2>/dev/null)
  status=$?
  case "$status" in
    (0) printf '%s\n' "$found" ;;
    (1) : ;;
    (*)
      echo "FAIL bound: pgrep -x folder-oc2d exited $status instead of 0 (match) or 1 (no match), so the folder-oc2d probe cannot answer; no check verdict from this run is a verdict" >&2
      return 2
      ;;
  esac
  return 0
}
# Count and list come from one probe result, so a message's "N" and its pids
# always describe the same observation.
count_pids() {
  count=0
  pids=
  for pid in $1; do
    count=$((count + 1))
    pids="${pids:+$pids }$pid"
  done
}
# Pre-flight, before the first check: a daemon already alive here was started by
# something else, so a check this run makes would observe it and no verdict from
# that check would be its own. FOLDER_ALLOW_BUSY_HOST=1 is the named downgrade to a
# diagnostic run; there is no silent one.
if ! alive=$(probe_daemons); then
  exit 1
fi
if [ -n "$alive" ]; then
  count_pids "$alive"
  if [ "${FOLDER_ALLOW_BUSY_HOST:-}" = 1 ]; then
    host_dirty=1
    echo "host-dirty: $count folder-oc2d process(es) were already alive before this run (pids: $pids) — FOLDER_ALLOW_BUSY_HOST=1, so this run is diagnostic, not evidence"
  else
    echo "FAIL bound: $count folder-oc2d process(es) are already alive before this run (pids: $pids): a check would observe a daemon this run did not start, so no check verdict from it is a verdict" >&2
    exit 1
  fi
fi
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
# The grace below steps in 100 ms, and it is proved here with the other timing
# tools, the same way the bound itself is proved: a probe that only read sleep's
# exit status would pass a host whose sleep returns at once, and the grace would
# then run twenty near-instant steps while its message still claimed 2000 ms. So
# the interval is measured, not assumed, and a host that cannot be timed — no
# nanosecond clock, a sleep that refuses a fraction, a sleep that does not wait —
# fails by name instead of quietly shortening the grace.
probe=
t0=$(date +%s%N 2>/dev/null)
case "$t0" in
  (''|*[!0-9]*) probe="date +%s%N printed no nanosecond count" ;;
esac
if [ -z "$probe" ]; then
  sleep 0.1 2>/dev/null || probe="sleep 0.1 failed (status $?)"
fi
t1=
if [ -z "$probe" ]; then
  t1=$(date +%s%N 2>/dev/null)
  case "$t1" in
    (''|*[!0-9]*) probe="date +%s%N printed no nanosecond count" ;;
  esac
fi
if [ -n "$probe" ]; then
  echo "FAIL bound: this host cannot time a 100 ms interval ($probe), so the daemon grace cannot be timed; no check verdict from this run is a verdict" >&2
  exit 1
fi
grain=$(( (t1 - t0) / 1000000 ))
if [ "$grain" -lt 50 ]; then
  echo "FAIL bound: this host's sleep 0.1 returned after ${grain}ms, not the 100 ms interval the daemon grace steps in; a grace built on it would be shorter than the 2 s it reports, so no check verdict from this run is a verdict" >&2
  exit 1
fi
# How long the end-of-run probe watches for a daemon that is not visible yet. The
# per-check probe covers every check but the last, and the last check can start a
# daemon and return in the same instant, so that daemon exists only after the run
# has taken its single look: the end probe watches this long instead, in the same
# 100 ms steps, and a clean run pays it once. Far shorter than the 2 s grace a
# daemon that is already visible gets, and re-timed by the grain probe above.
end_watch=500
# A daemon is not a leftover the instant a check returns. A check that starts one
# and lets it exit leaves it running for tens of milliseconds, so asking once
# condemned a check that had already cleaned up — a false verdict on a real run.
# This wait answers both questions the two probes ask (did a check leave a daemon,
# and is one still alive after the last check) in one place, and it can only let a
# process leave, never excuse one that stayed: a pid seen at the end of the wait is
# a survivor exactly as before. A probe that cannot answer is still a bound
# failure. Sets `wait_pids` to the pids still alive, empty when they all went away.
wait_gone() {
  wait_pids="$1"
  waited=0
  while [ "$waited" -lt 2000 ]; do
    sleep 0.1
    waited=$((waited + 100))
    if ! seen=$(probe_daemons); then
      return 2
    fi
    count_pids "$seen"
    if [ "$count" -eq 0 ]; then
      wait_pids=
      return 0
    fi
    wait_pids="$pids"
  done
  return 0
}
# A check that starts a daemon and exits leaves it running: the bound ends the
# check's process group, not a process that left it. The note now fails the run
# instead of annotating it — while a survivor is alive the next run on this host
# observes it, so this run's verdicts are not evidence until the host is cleared.
# The 2 s grace is for a daemon already exiting; wait_gone tells a slow exit from a
# survivor, and a process that stays through the whole wait is caught by the last
# observation, so the grace cannot hide one.
leftover_fail() {
  watch=0
  if ! leftover=$(probe_daemons); then
    exit 1
  fi
  if [ -z "$leftover" ]; then
    # Nothing visible yet is not the same as nothing there: a check that starts a
    # daemon and returns in the same instant leaves that daemon to appear after the
    # check's own exit, where one sighting would miss it and the run would end
    # claiming evidence while a daemon it never named is alive. Watch the bounded
    # moment above, then decide on what the watch saw.
    while [ "$watch" -lt "$end_watch" ]; do
      if ! sleep 0.1 2>/dev/null; then
        echo "FAIL bound: this host's sleep 0.1 failed while watching for a daemon after the last check, so the end probe cannot be timed; no check verdict from this run is a verdict" >&2
        exit 1
      fi
      watch=$((watch + 100))
      if ! leftover=$(probe_daemons); then
        exit 1
      fi
      if [ -n "$leftover" ]; then
        break
      fi
    done
  fi
  if [ -z "$leftover" ]; then
    return 0
  fi
  if ! wait_gone "$leftover"; then
    exit 1
  fi
  if [ -z "$wait_pids" ]; then
    return 0
  fi
  count_pids "$wait_pids"
  alive_for=$((watch + waited))
  echo "note: $count folder-oc2d process(es) still alive ${alive_for}ms after the last check returned (pids: $pids) — a later run on this host is not evidence until they are gone"
  # A run that already declared itself diagnostic has no evidence to withdraw, and
  # the survivor may be the daemon the operator accepted as pre-existing: the note
  # stays informative and the exit status is unchanged.
  if [ "${FOLDER_ALLOW_BUSY_HOST:-}" = 1 ]; then
    return 0
  fi
  echo "FAIL bound: $count folder-oc2d process(es) survived the checks (pids: $pids), still alive ${alive_for}ms after the last check returned: this run's verdicts are not evidence until the host is cleared" >&2
  exit 1
}
for f in "$@"; do
  # A check that never returns is not a verdict: it is a gate that cannot say
  # anything. The bound is external to the check on purpose — a check whose own
  # event loop has stopped cannot time itself out, so the watchdog has to be the
  # process that spawns it. Exceeding the bound fails by name with the log tail,
  # the same shape as any other failure, and says how long it waited.
  if timeout -k 10 "$budget" bun "checks/$f.ts" > "$stage/check-$f.log" 2>&1; then
    echo "ok   $f"
    # A check that leaves a daemon alive contaminates every check after it, and a
    # daemon that exits before the final probe would leave this run claiming
    # evidence it never had: probe now and fail naming the check that left it. A
    # diagnostic run claims nothing and already accepted the daemon this probe
    # would see at pre-flight, so it is exempt by construction.
    if [ "$host_dirty" -eq 0 ]; then
      if ! after=$(probe_daemons); then
        exit 1
      fi
      if [ -n "$after" ]; then
        # One sighting is not a leak: the daemon may still be exiting, and the
        # message says how long it was given so a reader can tell the two apart.
        if ! wait_gone "$after"; then
          exit 1
        fi
        if [ -n "$wait_pids" ]; then
          count_pids "$wait_pids"
          echo "FAIL bound: check $f left $count folder-oc2d process(es) alive (pids: $pids), still alive 2000ms after the check returned: the checks after it would observe a daemon this run did not start, so their verdicts are not evidence" >&2
          exit 1
        fi
      fi
    fi
  else
    status=$?
    case "$status" in
      (124)
        echo "FAIL $f: the check did not finish within ${budget}s (status 124: the bound expired); this is a hang, not a verdict — a budget under which any check expires is suspect before the check is" >&2
        ;;
      (137)
        echo "FAIL $f: the check or the bound was killed with SIGKILL from outside this script (status 137: the bound's own expiry, including its -k escalation, exits 124, so this was no expiry of this bound); no verdict was produced" >&2
        ;;
      (125 | 126 | 127)
        echo "FAIL $f: the bound could not run the check (status $status: the timing tool or the interpreter refused the invocation); this is not the check's verdict" >&2
        ;;
      (*)
        if [ "$status" -ge 128 ]; then
          echo "FAIL $f: the check died from signal $((status - 128)) (status $status: 128 + the signal, a death by signal and not an exit); this is not the check's own verdict" >&2
        else
          echo "FAIL $f" >&2
        fi
        ;;
    esac
    tail -30 "$stage/check-$f.log" >&2
    leftover_fail
    exit 1
  fi
done
leftover_fail
# The diagnostic state crosses the heredoc boundary as the exit status: the ending
# line is the parent's, so a non-exclusive host must not end in the same `evidence:`
# claim a clean exclusive run makes. Everything else that failed already exited
# non-zero above, so 0 here means every step this body ran passed.
if [ "$host_dirty" -eq 1 ]; then
  exit 3
fi
SH
  ) || oc2_status=$?
  if [ -n "$oc2_log" ]; then printf '%s\n' "$oc2_log"; fi
  if [ "$oc2_status" -eq 3 ]; then
    # A bare 3 is not a diagnostic run: the marker the body prints before it is
    # what says the host condition was reported, so a transport failure that also
    # exits 3 cannot be read as one.
    case "$oc2_log" in
      *"host-dirty: "*)
        HOST_DIRTY=1
        ;;
      (*)
        die "oc2: the child exited 3 without reporting a host condition; this is not the checks' verdict"
        ;;
    esac
  elif [ "$oc2_status" -ne 0 ]; then
    die "oc2 checks"
  fi
fi

# ---------------------------------------------------------------- done
ELAPSED=$(( $(date +%s) - START ))
if [ "$TOTAL_DIRTY" -gt 0 ]; then
  printf '\niteration: %d steps passed in %ds at folder %s' "$STEP" "$ELAPSED" "$HEAD_REV"
  if [ "$RUN_OC2" -eq 1 ]; then printf ' / folder-oc2 %s' "$OC2_REV"; fi
  printf '\n'
  printf '%s uncommitted path(s) were packed: this result is not evidence for %s\n' \
    "$TOTAL_DIRTY" "$HEAD_REV" >&2
  printf 'commit and run ./verify.sh --evidence to state it as evidence\n' >&2
else
  if [ "$HOST_DIRTY" -eq 1 ]; then
    # A non-exclusive host cannot produce evidence, whatever --evidence said: a
    # check may have observed a daemon this run did not start. The ending names the
    # run for what it is instead of making the promise --evidence makes.
    printf '\ndiagnostic: %d steps passed in %ds at folder %s' "$STEP" "$ELAPSED" "$HEAD_REV"
    if [ "$RUN_OC2" -eq 1 ]; then printf ' / folder-oc2 %s' "$OC2_REV"; fi
    printf ' (the host was not exclusive; this run is not evidence)\n'
  elif [ "$EVIDENCE" -eq 1 ]; then
    printf '\nevidence: %d steps passed in %ds at folder %s clean' "$STEP" "$ELAPSED" "$HEAD_REV"
    if [ "$RUN_OC2" -eq 1 ]; then printf ' / folder-oc2 %s clean' "$OC2_REV"; fi
    printf '\n'
  else
    # A clean tree run without --evidence is still not a statement about the
    # commit: only --evidence promises that, so this line must not use the word.
    printf '\nclean: %d steps passed in %ds at folder %s, no uncommitted path(s)' "$STEP" "$ELAPSED" "$HEAD_REV"
    if [ "$RUN_OC2" -eq 1 ]; then printf ' / folder-oc2 %s' "$OC2_REV"; fi
    printf '\n'
    printf 'run ./verify.sh --evidence to state this result as evidence\n' >&2
  fi
fi

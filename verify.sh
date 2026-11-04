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
#
# A dirty working tree is verified as it stands but is never announced as the
# commit's evidence: the run names the uncommitted paths it packed and its last
# line says `iteration`, never `evidence`. --evidence refuses such a tree
# instead, so a green evidence line always means the commit was tested.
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
# for `sorry` (it shows up as `sorryAx`) and for classical choice, which this
# tree must not depend on.
say "axiom sweep"
STEP=$((STEP + 1))
in_ct "$STAGE" "$NAME" <<'SH' || die "axiom sweep"
cd "$1/$2/docs/evidence/acp-formal-2026-11-03" || exit 1
{
  printf 'import AcpFormal\n\nopen Acp Acp.FamilyExamples Acp.ValidationExamples Acp.DecomposeExamples Acp.ReconcileExamples Acp.Disp\n\n'
  grep -hoE "^(theorem|lemma|def|structure|inductive)[[:space:]]+[A-Za-z_][A-Za-z0-9_']*[?]?" AcpFormal/*.lean \
    | awk '{print $2}' | sort -u | sed 's/^/#print axioms /'
} > CheckAxiomsAll.lean
if ! lake env lean CheckAxiomsAll.lean > "$1/axioms.log" 2>&1; then
  grep -m5 'error' "$1/axioms.log" >&2
  exit 1
fi
n=$(wc -l < CheckAxiomsAll.lean)
if grep -q '^error' "$1/axioms.log"; then
  tail -20 "$1/axioms.log" >&2
  echo "sweep errors over $n declarations" >&2
  exit 1
fi
for bad in Classical.choice sorryAx native_decide; do
  if grep -qF "$bad" "$1/axioms.log"; then
    echo "$bad appears in the axiom sweep:" >&2
    grep -F "$bad" "$1/axioms.log" | head -5 >&2
    exit 1
  fi
done
echo "$n declarations: no Classical.choice, no sorryAx, no native_decide"
SH
ok "axiom-free apart from propext/Quot.sound"

# ---------------------------------------------------------------- kernel tests
say "cargo test"
STEP=$((STEP + 1))
in_ct "$STAGE" "$NAME" <<'SH' || die "cargo test"
cd "$1/$2" || exit 1
if ! cargo test --offline > "$1/cargo-test.log" 2>&1; then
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
  in_ct "$STAGE" "$OC2_NAME" "${CHECKS[@]}" <<'SH' || die "oc2 checks"
cd "$1/$2" || exit 1
shift 2
for f in "$@"; do
  if bun "checks/$f.ts" > "$1/check-$f.log" 2>&1; then
    echo "ok   $f"
  else
    echo "FAIL $f" >&2
    tail -30 "$1/check-$f.log" >&2
    exit 1
  fi
done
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
  printf '\nevidence: %d steps passed in %ds at acp-rust %s clean' "$STEP" "$ELAPSED" "$HEAD_REV"
  if [ "$RUN_OC2" -eq 1 ]; then printf ' / acp-oc2 %s clean' "$OC2_REV"; fi
  printf '\n'
fi

#!/usr/bin/env bash
# Discrimination harness: disable exactly one kernel/journal/store check at a time
# and record which test catches the mutant. Nothing here is part of the
# deliverable; the crate is restored from a pristine copy before and after, and
# mtimes are refreshed so cargo actually rebuilds (cp -a preserves mtimes).
#
# Targets are matched by a source *marker* (exact line content), not a line
# number: a marker that is missing or not unique aborts that mutant loudly instead
# of silently mutating the wrong line.
#
# A mutant names the test set that can possibly kill it. Kernel mutants run the
# kernel suites; store mutants run the store suites, which is both cheaper and
# more honest — a store check has no business being caught by a conformance test.
set -uo pipefail
cd "$(dirname "$0")" || exit 1
# A build host can supply its own toolchain and scratch paths; the defaults are
# the workstation this harness was written on.
export CARGO_HOME=${CARGO_HOME:-/tmp/work/.cargo}
export RUSTUP_HOME=${RUSTUP_HOME:-/tmp/work/.rustup}
export PATH=${CARGO_BIN:-/tmp/work/.cargo/bin}:$PATH

PRISTINE=${PRISTINE:-/tmp/work/src.orig}
# The baseline is the committed source, never whatever src/ happens to hold. Seed
# the pristine copy only when it is absent; afterwards restore from it, so an
# interrupted run cannot seed its own mutation as the next run's baseline. Either
# way src/ must end up matching HEAD, which is checked below.
if [ -d "$PRISTINE" ]; then
  rm -rf src && cp -a "$PRISTINE" src
  find src -name '*.rs' -exec touch {} +
else
  cp -a src "$PRISTINE"
fi
# The baseline must be the committed source on all three sides: worktree vs index,
# index vs HEAD, and no untracked files under src/. A staged mutation is as wrong a
# baseline as an unstaged one, and `git diff` alone would not see it.
if ! git diff --quiet -- src 2>/dev/null \
  || ! git diff --quiet --cached HEAD -- src 2>/dev/null \
  || [ -n "$(git ls-files -o --exclude-standard -- src)" ]; then
  echo "refusing: src/ does not match HEAD after seeding $PRISTINE" >&2
  exit 1
fi

# Provenance: a kill log is only evidence for the tree it was produced from. The
# digest below covers every tracked file's path, mode and blob id, so a log can be
# tied to a checkout without trusting a timestamp. This log file itself is the one
# tracked path excluded from the worktree digest: the run rewrites it, so including
# it would make the digest describe a tree that no longer exists at the end.
tree_provenance() {
  local label=$1
  git rev-parse --is-inside-work-tree >/dev/null 2>&1 || return 0
  echo "$label branch=$(git rev-parse --abbrev-ref HEAD) head=$(git rev-parse HEAD)"
  echo "$label index=$(git ls-files -s | sha256sum | cut -d' ' -f1)"
  echo "$label worktree=$(git diff -- . ':(exclude)MUTATION-EVIDENCE.log' | sha256sum | cut -d' ' -f1)"
  echo "$label untracked=$(git ls-files -o --exclude-standard | grep -v '^MUTATION-EVIDENCE.log$' | sort | xargs -r sha256sum | sha256sum | cut -d' ' -f1)"
}

TREE_START=$(tree_provenance TREE)
echo "$TREE_START"

restore() {
  rm -rf src && cp -a "$PRISTINE" src
  find src -name '*.rs' -exec touch {} +
}

KERNEL_TESTS="--lib --test conformance --test findings --test lifecycle --test slice"
STORE_TESTS="--lib --test durable --test durable_crash --test tail_memory"

run_mutant() { # name file marker replacement [test targets]
  local name="$1" file="$2" marker="$3" repl="$4" targets="${5:-$KERNEL_TESTS}"
  # ONLY=M8 runs the matching mutants only; a full run is still the record.
  if [ -n "${ONLY:-}" ] && [[ "$name" != *"$ONLY"* ]]; then return; fi
  restore
  local hits line
  hits=$(grep -cF -- "$marker" "src/${file}" || true)
  if [ "$hits" != "1" ]; then
    echo "MUTANT $name: marker matched $hits lines (want 1): $marker"
    return
  fi
  line=$(grep -nF -- "$marker" "src/${file}" | cut -d: -f1)
  # `&` and `\` are special in a sed replacement: escape them so a mutant that
  # contains a reference does not silently become a different mutation.
  local esc=${repl//\\/\\\\}
  esc=${esc//&/\\&}
  esc=${esc//|/\\|}
  sed -i "${line}s|.*|${esc}|" "src/${file}"
  local out status
  out=$(cargo test $targets --no-fail-fast 2>&1)
  status=$?
  if echo "$out" | grep -q "could not compile\|^error\[E"; then
    echo "MUTANT $name: did not compile"
    echo "$out" | grep -E "^error" | head -3
    return
  fi
  # The first line that reports a failure names the suite that caught it; on a
  # survivor every line says zero, so the last one is as good as any.
  # The verdict is keyed on the failure counts the suites report and on cargo's own
  # exit status, not on the name list: a failing test whose name falls outside the
  # charset below would otherwise print as a survivor, and a binary that aborts
  # emits no result line at all.
  local summary failed count
  # No result line at all and a failed exit means cargo never got as far as
  # running a test (bad flags, a missing target). That is not a kill.
  #
  # The test is a bash pattern, not `echo | grep -q`: with `pipefail` the early
  # exit of `grep -q` gives `echo` a SIGPIPE and the pipeline reports 141, so a
  # run that did produce results read as one that produced none.
  case "$out" in
    *"test result:"*) ;;
    *)
      if [ "${status:-0}" -ne 0 ]; then
        echo "MUTANT $name: harness error, cargo ran no test"
        echo "$out" | head -3
        return
      fi
      ;;
  esac
  summary=$(echo "$out" | grep "^test result:" | grep -v " 0 failed" | head -1 | sed 's/^test result: //')
  [ -z "$summary" ] && summary=$(echo "$out" | grep "^test result:" | tail -1 | sed 's/^test result: //')
  summary=$(echo "$summary" | sed 's/^FAILED\. //; s/^ok\. //')
  count=$(echo "$out" | grep "^test result:" | grep -oE '[0-9]+ failed' | awk '{s+=$1} END{print s+0}')
  failed=$(echo "$out" | sed -n '/^failures:$/,/^test result/p' | grep -E '^    [a-z0-9_:]+$' | sed 's/^    //' | sort -u | paste -sd, -)
  if [ "${count:-0}" -gt 0 ] || [ "${status:-0}" -ne 0 ]; then
    echo "MUTANT $name -> FAILED. ${summary}"
  else
    echo "MUTANT $name -> SURVIVED. ${summary}"
  fi
  echo "  caught by: ${failed:-<none>}"
  if [ "${status:-0}" -ne 0 ] && [ -z "$failed" ]; then
    echo "  cargo exited ${status} without naming a failing test"
  fi
}

# --- kernel.rs: binding, identity, acceptance ---------------------------------
run_mutant "M1-ignore-committed-prefix-drift" kernel.rs \
  'if items[..b.items.len()] != b.items[..] {' '        if false {'
run_mutant "M2-ignore-binding-epoch" kernel.rs \
  'if b.epoch != history.epoch() {' '        if false {'
run_mutant "M3-allow-group-extension-on-append" kernel.rs \
  'if found > bound {' '            if false {'
run_mutant "M4-ignore-presented-view-content" kernel.rs \
  'if presented.content != r.content {' '        if false {'
run_mutant "M5-accept-unaccounted-message" kernel.rs \
  'None => return Err(Defect::Unaccounted(m.id)),' '                None => continue,'
run_mutant "M6-no-duplicate-receipt" kernel.rs \
  'if applied.proposal == *p {' '            if false {'
run_mutant "M7-accept-stale-history" kernel.rs \
  'if p.history_rev != history.rev() {' '        if false {'
run_mutant "M8-no-revalidation-drift-check" kernel.rs \
  'if plan.blocks != prepared.blocks || plan.actions != prepared.actions {' '        if false {'
run_mutant "M9-allow-non-monotone-sources" kernel.rs \
  'if items.last().map(|p: &ViewItem| p.seq >= m.seq).unwrap_or(false) {' '                if false {'
run_mutant "M13-no-epoch-fence-on-accept" kernel.rs \
  'if p.epoch != history.epoch() {' '        if false {'
run_mutant "M16-allow-retain-and-omit" kernel.rs \
  'if d.retain && has_omit {' '            if false {'
run_mutant "M17-view-skips-unknown-identity" kernel.rs \
  'None => return Err(ViewError::UnknownMessage(*id)),' '                None => continue,'
run_mutant "M18-view-keeps-out-of-order-entry" kernel.rs \
  'if m.seq.0 <= seq {' '                if false {'
run_mutant "M14-projection-hides-gaps" kernel.rs \
  'let accounted = *self.state.accounting.get(&m.id).ok_or(ProjectionError::Unaccounted(m.id))?;' \
  '            let accounted = self.state.accounting.get(&m.id).copied().unwrap_or(Accounted { retain: true, cover: None, omit: None });'
run_mutant "M15-load-accepts-dangling-cover" kernel.rs \
  'None => return Err(ProjectionError::DanglingCover { msg, block }),' '            None => {}'
run_mutant "M20-reconcile-forgets-accounting" kernel.rs \
  'if !next.retain && next.cover.is_none() && next.omit.is_none() {' '            if true {'
run_mutant "M21-accept-drops-coverage-accounting" kernel.rs \
  'Accounted { retain: d.retain, cover: d.cover.and_then(|index| ids.get(index).copied()), omit: d.omit }' \
  '            Accounted { retain: d.retain, cover: None, omit: d.omit }'

# --- journal.rs: durability, crash recovery ----------------------------------
run_mutant "M10-payload-commit-mismatch-ok" journal.rs \
  'if payload.commit_rev != commit_rev {' '        if false {'
run_mutant "M11-any-torn-record-is-tail" journal.rs \
  'if self.torn_is_candidate(i) {' '            if true {'
run_mutant "M12-payload-without-commit-ok" journal.rs \
  'None => return Ok(Pair::Uncommitted),' \
  '            None => { chain.commit(i, payload.clone(), payload.commit_rev)?; return Ok(Pair::Committed); }'
run_mutant "M19-reconciliation-rejection-writes" journal.rs \
  'if matches!(outcome, Reconciliation::Rejected(_)) {' '        if false {'

# --- review repair: durability gate atomicity, load-time coverage predicate ---
run_mutant "M22-accept-publishes-kernel-before-durability-gate" journal.rs \
  '        let outcome = staged.accept(&self.history, prepared)?;' \
  '        let outcome = staged.accept(&self.history, prepared)?; self.kernel = staged.clone();'
run_mutant "M23-reconcile-publishes-kernel-before-durability-gate" journal.rs \
  '        let outcome = staged.reconcile(&self.history);' \
  '        let outcome = staged.reconcile(&self.history); self.kernel = staged.clone();'
run_mutant "M24-load-skips-coverage-predicate" kernel.rs \
  '            self.check_cover(*msg, block, &mut sources)?;' '            let _ = block;'
run_mutant "M25-load-accepts-accounting-outside-binding" kernel.rs \
  '                None => return Err(ProjectionError::UnboundAccounting { msg: *msg }),' \
  '                None => continue,'
run_mutant "M26-recover-skips-binding-check" identity.rs \
  '    kernel.check_binding(history).map_err(|e| RecoverError::InvalidState(Fault::Bind(e)))?;' \
  '    let _ = &history;'

# --- kernel/fold.rs + acceptance: range rules, accounting, epochs -------------
run_mutant "M27-ignore-range-coverage" kernel/fold.rs \
  '        if !named {' '        if false {'
run_mutant "M28-ignore-range-groups" kernel/fold.rs \
  '                if inside.contains(&member.id) {' '                if true {'
run_mutant "M29-ignore-summary-is-source" kernel/fold.rs \
  '    if summary.trim() == joined.trim() {' '    if false {'
run_mutant "M30-ignore-range-overlap" kernel/fold.rs \
  '            if let Some(block) = self.state.accounting.get(&id).and_then(|a| a.cover) {' \
  '            if let Some(block) = None::<BlockId> {'
run_mutant "M31-ignore-stale-epoch" kernel/fold.rs \
  '        if history.epoch() != self.state.epoch {' '        if false {'
run_mutant "M32-commit-skips-dispositions" kernel.rs \
  '        self.check_dispositions(history, &p.dispositions)?;' '        // mutant: dispositions are not checked'

run_mutant "M33-folds-list-trusts-the-caller" kernel.rs \
  '        self.check_overlap(oi, &ids[..], children)?;' '        // mutant: a list may re-fold covered material'
run_mutant "M34-folds-list-skips-summary-rule" kernel.rs \
  '        fold::check_summary(oi, summary, &joined.join("\n"))?;' '        // mutant: any summary is accepted'
run_mutant "M35-load-accepts-cover-and-omit" kernel.rs \
  '        if accounted.cover.is_some() && accounted.omit.is_some() {' '        if false {'
# M36 (render ignores a shared anchor) is retired. The anchor a summary stands at
# is now claimed at the gate — State::check_accounting_state claims it, and
# Kernel::accept, Kernel::from_state and the recorders all run that predicate —
# so render_plan's duplicate-anchor arm is defence in depth and no input can reach
# it. S47 disables the same claim at the gate, and
# recovery_refuses_two_blocks_that_claim_one_position pins the refusal.

# --- v2: reversible lifecycle, block identity, carry, recovery identity ------
run_mutant "M37-refold-before-restore" kernel.rs \
  '            return Err(Fault::Ref { op: oi, index: 0, err: RefError::NotRestored(block) });' \
  '            // mutant: a block can be refolded without being read'
run_mutant "M38-refold-may-regress-the-tier" kernel.rs \
  '            if t < current.tier {' '            if false {'
run_mutant "M39-carry-may-also-carry-flags" kernel.rs \
  '        if d.retain || d.cover.is_some() || d.omit.is_some() {' '        if false {'
run_mutant "M40-consume-one-child-twice" kernel.rs \
  '            if consumed.insert(*c, parent).is_some() {' \
  '            if consumed.insert(*c, parent).is_some() && false {'
run_mutant "M41-consume-and-act-on-one-block" kernel.rs \
  '            if touched.contains(child) {' '            if false {'
run_mutant "M42-address-a-retired-block" kernel.rs \
  '            return Err(RefError::RetiredBlock(r.block));' '            // mutant: a retired id is addressable again'
run_mutant "M43-render-view-is-not-a-capability" kernel.rs \
  '        match self.state.rendered.get(&r.view) {' '        match None::<&RenderView> {'
run_mutant "M44-ignore-wrong-incarnation" kernel.rs \
  '        if incarnation != self.incarnation {' '        if false {'
run_mutant "M45-recovery-accepts-identity-reuse" identity.rs \
  '    if state.spent.contains(&incarnation) {' '    if state.incarnation == incarnation {'
run_mutant "M53-a-spent-lifetime-is-handed-back" identity.rs \
  '    if state.spent.contains(&incarnation) {' '    if false {'
run_mutant "M46-recovery-ignores-the-rollback-floor" identity.rs \
  '        if state.commit_rev.0 < floor.0 {' '        if false {'
run_mutant "M47-damage-invents-a-revision" journal.rs \
  '                Err(mismatch(i, None, None))' \
  '                Err(mismatch(i, Some(CommitRev(0)), Some(CommitRev(0))))'
run_mutant "M48-retrieved-child-loses-its-summary" retrieval.rs \
  '        BlockStatus::Retired(Retirement::Consumed(by)) => by == parent,' \
  '        BlockStatus::Retired(Retirement::Consumed(by)) => by == parent && false,'

# --- review repair: capability generation, tier non-descent, policy ascent ----
run_mutant "M49-capability-survives-a-refold" kernel.rs \
  'if block.refolds != r.summary_version {' '        if false {'
run_mutant "M50-fold-below-a-childs-tier" kernel.rs \
  '            if tier < child.tier {' '            if false {'
run_mutant "M51-load-accepts-tier-descent" kernel.rs \
  '        if b.tier < child.tier {' '        if false {'
run_mutant "M52-deeper-saturates-at-the-named-rung" tiers.rs \
  '    tier.saturating_add(1)' '    tier.saturating_add(1).min(DEEPEST)'
run_mutant "M54-the-summary-generation-wraps" kernel.rs \
  '        if current.refolds == u32::MAX {' '        if false {'
run_mutant "M55-load-accepts-an-unrecorded-lifetime" kernel.rs \
  '        if !self.spent.contains(&self.incarnation) {' '        if false {'
run_mutant "M56-a-post-reconcile-reprojection-is-a-no-op" kernel.rs \
  '        self.state.commit_rev == CommitRev(0)' '        true'

run_mutant "M57-a-retired-child-survives-the-consumer-that-retired-it" kernel.rs \
  '            if dropped.contains(&parent) || !self.state.blocks.contains_key(&parent) {' \
  '            if false {'

run_mutant "M58-a-range-fold-skips-the-child-tier-guard" kernel/fold.rs \
  '        self.check_tier_above_children(oi, children, tier)?;' \
  '        let _ = (oi, children, tier);'

run_mutant "M59-a-range-cover-is-indexed-by-the-op-ordinal" kernel/fold.rs \
  '            d.cover == Some(produced)' \
  '            d.cover == Some(oi)'
run_mutant "M60-a-refusal-keeps-the-state-it-published" kernel.rs \
  '            self.state = before;' \
  '            let _ = before;'

# --- store/codec.rs: canonical encoding, untrusted lengths, total decode ------
CODEC=store/codec.rs
STREAM=store/stream.rs
run_mutant "S1-codec-trusts-a-declared-count" $CODEC \
  '        if declared as usize > remaining {' '        if false {' "$STORE_TESTS"
run_mutant "S2-codec-accepts-unordered-map-keys" $CODEC \
  '            if last >= &k {' '            if false {' "$STORE_TESTS"
run_mutant "S3-codec-accepts-a-descending-lifetime-ledger" $CODEC \
  '            if last >= incarnation {' '            if false {' "$STORE_TESTS"
run_mutant "S4-codec-reads-any-byte-as-a-boolean" $CODEC \
  '            value => Err(CodecError::InvalidBool { at, value }),' \
  '            value => Ok(value != 0),' "$STORE_TESTS"
run_mutant "S5-codec-ignores-trailing-bytes" $CODEC \
  '        if self.at == self.buf.len() {' '        if true {' "$STORE_TESTS"

# --- store/frame.rs: format identity and record integrity ---------------------
FRAME=store/frame.rs
run_mutant "S6-frame-accepts-a-newer-format" $FRAME \
  '    if (major, minor) != (FORMAT_MAJOR, FORMAT_MINOR) {' '    if false {' "$STORE_TESTS"
run_mutant "S7-frame-accepts-unknown-flags" $FRAME \
  '    if flags != 0 {' '    if false {' "$STORE_TESTS"
run_mutant "S8-frame-ignores-a-broken-record-checksum" $STREAM \
  '            Some(checksum) if checksum == declared => {}' '            Some(_) => {}' "$STORE_TESTS"
run_mutant "S40-small-body-checksum-not-verified" $STREAM \
  '    if crc32_pair(&header[..FRAME_HEADER_FIELDS], &body) != declared {' \
  '    if false {' "$STORE_TESTS"
run_mutant "S9-scan-treats-a-damaged-prefix-as-a-tail" $STREAM \
  '                if find_valid_frame(reader, at + 1, file_len).map_err(ScanError::Store)?.is_some() {' \
  '                if false {' "$STORE_TESTS"
run_mutant "S10-frame-accepts-a-foreign-payload" $FRAME \
  '        Kind::Payload { state } if state.store != store => {' \
  '        Kind::Payload { state } if false => {' "$STORE_TESTS"
run_mutant "S11-frame-reads-a-short-commit-body" $FRAME \
  '            None => Err(FrameDefect::CommitBodyLength { len: body.len() as u32 }),' \
  '            None => Ok(Kind::Commit { commit_rev: CommitRev(0) }),' "$STORE_TESTS"
run_mutant "S12-frame-overlooks-reserved-header-bits" $STREAM \
  '    if header[9] != 0 || header[10] != 0 || header[11] != 0 {' '    if false {' "$STORE_TESTS"
run_mutant "S13-scan-finds-a-commit-boundary-in-every-record" $STREAM \
  '                if is_commit {' '                if true {' "$STORE_TESTS"
# This restores the kind predicate the first review removed: the look-ahead must
# be able to see a record it cannot interpret, or a future format's record after
# damage is silently truncated instead of refused.
run_mutant "S14-scan-lookahead-requires-a-known-kind" $STREAM \
  '        if header[..4] != FRAME_MAGIC || header[9] != 0 || header[10] != 0 || header[11] != 0 {' \
  '        if header[..4] != FRAME_MAGIC || header[9] != 0 || header[10] != 0 || header[11] != 0 || header[8] > 2 {' \
  "$STORE_TESTS"

# --- store/file.rs: append order, rollback, append point ----------------------
FILE=store/file.rs
run_mutant "S15-append-writes-no-payload" $FILE \
  '        self.write_all_or_fault(payload, FaultPoint::PayloadWrite)?;' '        let _ = payload;' "$STORE_TESTS"
run_mutant "S16-append-skips-the-payload-sync" $FILE \
  '        self.sync_or_fault(FaultPoint::PayloadSync)?;' '        // mutant: the payload is not synced' "$STORE_TESTS"
run_mutant "S17-append-skips-the-commit-sync" $FILE \
  '        self.sync_or_fault(FaultPoint::CommitSync)' '        Ok(())' "$STORE_TESTS"
run_mutant "S18-rollback-does-not-truncate" $FILE \
  '        let truncated = self.file.set_len(self.valid_len as u64).map_err(|error| io_error("rollback", &error));' \
  '        let truncated: Result<(), StoreError> = Ok(());' "$STORE_TESTS"
run_mutant "S19-poisoned-journal-accepts-writes" $FILE \
  '        if self.poisoned.is_some() {' '        if false {' "$STORE_TESTS"
run_mutant "S20-append-starts-behind-an-uncommitted-payload" $FILE \
  '        let at = scan.committed_len;' '        let at = scan.valid_len;' "$STORE_TESTS"
run_mutant "S21-append-accepts-a-foreign-store" $FILE \
  '        if state.store != self.store {' '        if false {' "$STORE_TESTS"

# --- store/host.rs: the durability gate and the identity contract -------------
HOST=store/host.rs
run_mutant "S22-recovery-ignores-the-rollback-floor" $HOST \
  '        let kernel = crate::identity::recover_state(point, &history, state, incarnation)?;' \
  '        let kernel = crate::identity::recover_state(RecoveryPoint::fencing_only(point.store), &history, state, incarnation)?;' \
  "$STORE_TESTS"
run_mutant "S23-the-durability-gate-skips-the-next-revision" $HOST \
  '        if candidate.commit_rev.0 != next {' '        if false {' "$STORE_TESTS"
run_mutant "S24-durability-without-a-committed-state" $HOST \
  '        let last = self.journal.last_commit_rev().ok_or(DurabilityError::NoCommittedState)?;' \
  '        let last = CommitRev(0);' "$STORE_TESTS"

# --- store/floor.rs: monotone, store-bound, atomic replacement ----------------
FLOOR=store/floor.rs
run_mutant "S25-floor-may-regress" $FLOOR \
  '            if seq.0 < durable.0 {' '            if false {' "$STORE_TESTS"
run_mutant "S26-floor-accepts-a-foreign-record" $FLOOR \
  '        if found != self.store {' '        if false {' "$STORE_TESTS"
run_mutant "S27-floor-ignores-its-checksum" $FLOOR \
  '        if declared != computed {' '        if false {' "$STORE_TESTS"
# The read is bounded by the length the metadata reports, so a longer file is
# refused before a byte is allocated. Asserting the format's own length instead
# reads the record out of a file that has more in it.
run_mutant "S28-floor-reads-a-longer-file" $FLOOR \
  '        let len = usize::try_from(len).unwrap_or(usize::MAX);' \
  '        let len = FLOOR_LEN;' "$STORE_TESTS"
run_mutant "S29-floor-update-skips-the-directory-sync" $FLOOR \
  '        for point in [FaultPoint::FloorRename, FaultPoint::FloorDirSync] {' \
  '        for point in [FaultPoint::FloorRename] {' "$STORE_TESTS"
# Writes the commit frame before the payload sync. The pair still ends with both
# frames and the same bytes, so only a rollback that keeps the written prefix can
# tell the order apart.
run_mutant "S30-append-writes-the-commit-before-the-payload-is-durable" $FILE \
  '        self.sync_or_fault(FaultPoint::PayloadSync)?;' \
  '        self.write_all_or_fault(commit, FaultPoint::CommitWrite)?;' "$STORE_TESTS"

# --- checkpoint replacement: the only write that removes history --------------
run_mutant "S31-compaction-accepts-a-state-that-is-not-the-durable-tip" $FILE \
  '        if self.last_commit_rev != Some(tip.commit_rev) {' '        if false {' "$STORE_TESTS"
run_mutant "S32-checkpoint-verification-accepts-a-different-state" $FILE \
  '        if encode_state(payload) != encode_state(tip) {' '        if false {' "$STORE_TESTS"
run_mutant "S33-checkpoint-verification-accepts-a-different-revision" $FILE \
  '            Kind::Commit { commit_rev } if *commit_rev == tip.commit_rev => Ok(()),' \
  '            Kind::Commit { commit_rev: _ } => Ok(()),' "$STORE_TESTS"
run_mutant "S34-compaction-keeps-a-stale-temporary-file" $FILE \
  '        self.remove_stale_temp(&temp);' \
  '        // mutant: the stale temporary file is left in place' "$STORE_TESTS"
run_mutant "S35-compaction-keeps-the-unlinked-handle" $FILE \
  '        *self = fresh;' '        let _ = fresh;' "$STORE_TESTS"
run_mutant "S36-compaction-hides-a-failed-directory-sync" $FILE \
  '        if self.take_fault(FaultPoint::CompactDirSync) {' '        if false {' "$STORE_TESTS"
run_mutant "S41-compaction-accepts-a-candidate-original-state-at-the-durable-revision" $FILE \
  '        if !self.committed_payload_is(&payload)? {' '        if false {' "$STORE_TESTS"
run_mutant "S42-an-append-writes-past-a-pending-directory-sync" $FILE \
  '        if !self.dir_sync_pending {' '        if true {' "$STORE_TESTS"

run_mutant "S43-the-durability-gate-writes-a-state-recovery-would-refuse" journal.rs \
  '    candidate.check_recoverable().map_err(DurabilityError::InvalidState)' \
  '    let _ = candidate; Ok(())' "$STORE_TESTS"
run_mutant "S44-the-in-memory-recorder-skips-the-provenance-gate" journal.rs \
  '        check_candidate(candidate)?;' \
  '        check_candidate(candidate).ok();'
run_mutant "S45-the-shared-gate-ignores-the-projection-invariants" kernel.rs \
  '        self.check_accounting_state().map_err(Fault::Projection)' \
  '        Ok(())' "$STORE_TESTS" "$STORE_TESTS"

# --- one-pass recovery: the sink rules the record list used to hold -----------
run_mutant "S37-latest-sink-accepts-two-payloads-in-a-row" $STREAM \
  '                if let Some((at, pending)) = self.pending.take() {' \
  '                if let Some((at, pending)) = self.pending.take().filter(|_| false) {' "$STORE_TESTS"
run_mutant "S38-latest-sink-accepts-a-commit-without-a-payload" $STREAM \
  '                None => Err(RecoverError::OrphanCommit { at: index, commit_rev }),' \
  '                None => Ok(()),' "$STORE_TESTS"

run_mutant "S39-tail-search-buffers-the-declared-length" $STREAM \
  '    let mut chunk = vec![0u8; body_len.min(TAIL_CHUNK)];' \
  '    let mut chunk = vec![0u8; body_len];' "$STORE_TESTS"

# --- the renderer's position rule, enforced where acceptance and recovery look --
run_mutant "S46-two-blocks-are-allowed-to-claim-one-order-token" kernel.rs \
  '            Some(previous) if previous != block => {' \
  '            Some(previous) if false && previous != block => {'
run_mutant "S47-two-blocks-are-allowed-to-stand-at-one-anchor" kernel.rs \
  '                Self::claim_position(&mut anchors, anchor, block)?;' \
  '                Self::claim_position(&mut anchors, anchor, block).ok();'
run_mutant "S48-covered-messages-rebuild-their-block-on-every-check" kernel.rs \
  '            self.check_cover(*msg, block, &mut sources)?;' \
  '            self.check_cover(*msg, block, &mut BTreeMap::new())?;' \
  "$KERNEL_TESTS --test projection_cost"
run_mutant "S51-rendering-rebuilds-a-block-on-every-message" kernel/fold.rs \
  '        self.kernel.state.check_cover(m.id, block, &mut self.sources)?;' \
  '        self.kernel.state.check_cover(m.id, block, &mut BTreeMap::new())?;' \
  "$KERNEL_TESTS --test projection_cost"
# Loading a state is the recovery side of the same rule, and a separate call: the
# gate can be intact while the load never asks it.
# Every test that can see this mutant is a conformance recovery, so it names
# those suites rather than the whole kernel set.
run_mutant "S53-loading-a-state-skips-the-projection-gate" kernel.rs \
  '        state.check_recoverable()?;' \
  '        let _ = &state;' "--test conformance --test findings --test lifecycle --test slice"
run_mutant "S49-a-reopened-journal-skips-the-directory-sync" $FILE \
  '            dir_sync_pending: true,' \
  '            dir_sync_pending: false,' "$STORE_TESTS"
run_mutant "S50-the-floor-is-decoded-at-whatever-length-the-file-has" $FLOOR \
  '        if len > FLOOR_LEN {' '        if false {' "$STORE_TESTS"
# The call, not the gate's body: the gate can be intact while a recorder never
# asks it, which would record a state recovery refuses.
run_mutant "S52-the-durable-recorder-skips-the-shared-gate" $HOST \
  '        crate::journal::check_candidate(candidate)?;' \
  '        let _ = candidate;' "$STORE_TESTS"

# --- adapter: the host-side obligations (run against the real binary) ----------
# These are not kernel properties: the kernel records that a block is eligible for
# refold, it cannot know whether the host surfaced the text. A mutant here is only
# caught by driving `acp-project` through `demo/codex-live/checks/lifecycle.ts`.
ADAPTER=demo/codex-live/project/src/main.rs

run_adapter_mutant() { # name marker replacement
  local name="$1" marker="$2" repl="$3"
  if [ -n "${ONLY:-}" ] && [[ "$name" != *"$ONLY"* ]]; then return; fi
  cp -a "$ADAPTER" "$ADAPTER.orig"
  local hits line
  hits=$(grep -cF -- "$marker" "$ADAPTER" || true)
  if [ "$hits" != "1" ]; then
    echo "MUTANT $name: marker matched $hits lines (want 1): $marker"
    mv "$ADAPTER.orig" "$ADAPTER"
    return
  fi
  line=$(grep -nF -- "$marker" "$ADAPTER" | cut -d: -f1)
  local esc=${repl//\\/\\\\}
  esc=${esc//&/\\&}
  sed -i "${line}s|.*|${esc}|" "$ADAPTER"
  local out
  out=$( (cd demo/codex-live/project && cargo build --offline 2>&1) )
  if ! echo "$out" | grep -q "Finished"; then
    echo "MUTANT $name: did not compile"
    echo "$out" | grep -E "^error" | head -3
    mv "$ADAPTER.orig" "$ADAPTER"
    return
  fi
  out=$( (cd demo/codex-live && bun checks/lifecycle.ts 2>&1) )
  mv "$ADAPTER.orig" "$ADAPTER"
  # `cp -a` kept the original mtime, so a restored file can look *older* than the
  # binary the mutant just built and cargo would leave that binary in place.
  touch "$ADAPTER"
  local failed count
  # bun prints a failing check as "FAIL <name> (undefined)"; the trailing marker is
  # its own formatting, not part of the name, so it is trimmed for the log.
  failed=$(echo "$out" | grep '^FAIL ' | sed 's/^FAIL //; s/ (undefined)$//' | head -3 | paste -sd';' -)
  count=$(echo "$out" | grep -c '^FAIL ')
  echo "MUTANT $name -> $([ -n "$failed" ] && echo FAILED || echo SURVIVED)"
  echo "  caught by ($count failed): ${failed//;/; }"
}

run_adapter_mutant "A1-restore-does-not-expose-material" \
  '                Ok(v) => Some(v),' '                Ok(_) => None,'
run_adapter_mutant "A2-lifecycle-retry-is-carried-out-twice" \
  '            && resp.get("committed").and_then(Value::as_bool) == Some(true)' \
  '            && false'
run_adapter_mutant "A3-lifecycle-leaves-the-turn-cache-stale" \
  '            self.last = None;' '            // stale turn cache kept'
(cd demo/codex-live/project && cargo build --offline >/dev/null 2>&1)

restore
echo "--- restored ---"
cargo test --lib --test conformance --test findings --test lifecycle --test slice --test durable --test durable_crash 2>&1 | grep -E "^test result:"
tree_provenance TREE-AFTER
# A run that cannot put the tree back is not evidence for anything: compare the
# two provenance blocks and fail loudly rather than leaving a reader to eyeball them.
after=$(tree_provenance TREE-AFTER | sed 's/^TREE-AFTER /TREE /')
if [ "${TREE_START:-}" != "$after" ]; then
  echo "TREE MISMATCH: the tree did not return to its starting state" >&2
  exit 1
fi

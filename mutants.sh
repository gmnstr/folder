#!/usr/bin/env bash
# Discrimination harness: disable exactly one kernel/journal check at a time and
# record which conformance tests catch the mutant. Nothing here is part of the
# deliverable; the crate is restored from a pristine copy before and after, and
# mtimes are refreshed so cargo actually rebuilds (cp -a preserves mtimes).
#
# Targets are matched by a source *marker* (exact line content), not a line
# number: a marker that is missing or not unique aborts that mutant loudly instead
# of silently mutating the wrong line.
set -uo pipefail
cd "$(dirname "$0")" || exit 1
# A build host can supply its own toolchain and scratch paths; the defaults are
# the workstation this harness was written on.
export CARGO_HOME=${CARGO_HOME:-/tmp/work/.cargo}
export RUSTUP_HOME=${RUSTUP_HOME:-/tmp/work/.rustup}
export PATH=${CARGO_BIN:-/tmp/work/.cargo/bin}:$PATH

PRISTINE=${PRISTINE:-/tmp/work/src.orig}
rm -rf "$PRISTINE" && cp -a src "$PRISTINE"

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

tree_provenance TREE

restore() {
  rm -rf src && cp -a "$PRISTINE" src
  find src -name '*.rs' -exec touch {} +
}

run_mutant() { # name file marker replacement
  local name="$1" file="$2" marker="$3" repl="$4"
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
  sed -i "${line}s|.*|${esc}|" "src/${file}"
  local out
  out=$(cargo test --lib --test conformance --test findings --test lifecycle --test slice 2>&1)
  if echo "$out" | grep -q "could not compile\|^error\[E"; then
    echo "MUTANT $name: did not compile"
    echo "$out" | grep -E "^error" | head -3
    return
  fi
  local summary failed
  summary=$(echo "$out" | grep "^test result:" | tail -1 | sed 's/^test result: //')
  failed=$(echo "$out" | sed -n '/^failures:$/,/^test result/p' | grep -E '^    [a-z_:]+$' | sed 's/^    //' | sort -u | paste -sd, -)
  echo "MUTANT $name -> ${summary}"
  echo "  caught by: ${failed:-<none>}"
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
  '            None => return Ok(Pair::Committed { state: payload.clone(), rev: payload.commit_rev.0 }),'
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
  '        if !self.transitive_sources(block).contains(&msg) {' '        if false {'
run_mutant "M25-load-accepts-accounting-outside-binding" kernel.rs \
  '            if !bound.contains(msg) {' '            if false {'
run_mutant "M26-recover-skips-binding-check" identity.rs \
  'kernel.check_binding(&history).map_err(|e| RecoverError::InvalidState(Fault::Bind(e)))?;' \
  '        let _ = &history;'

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
run_mutant "M36-render-ignores-a-shared-anchor" kernel/fold.rs \
  '                    return Err(ProjectionError::DuplicateBlockPosition { first: previous, second: block });' \
  '                    let _ = previous;'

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
  failed=$(echo "$out" | grep '^FAIL ' | sed 's/^FAIL //' | head -3 | paste -sd'; ' -)
  count=$(echo "$out" | grep -c '^FAIL ')
  echo "MUTANT $name -> $([ -n "$failed" ] && echo FAILED || echo SURVIVED)"
  echo "  caught by ($count failed): ${failed:-<none>}"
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
cargo test --lib --test conformance --test findings --test lifecycle --test slice 2>&1 | grep -E "^test result:"
tree_provenance TREE-AFTER

# A3 reference precedence — revision round (assertion labels + recovered-kernel case)

Date: 2026-10-31
Baseline: commit `7c28f19` ("Clarify roadmap safety and milestone criteria") in `<repo>`
Scope: test-only. `src/` is byte-identical to the baseline; no contract documents were edited; nothing was committed.

This file is the follow-up to `docs/evidence/2026-10-31-a3-reference-precedence-tests.md`, which is kept
**unchanged and historical**. Where the two disagree, this file wins: it records a corrected label and an
additional test, not a correction of the earlier measurements.

## 1. What this round changed

Targeted review of the first delta raised two points. Both are addressed here.

### 1.1 Assertion labels now use the variants the code actually returns

Four assertion messages in `tests/conformance.rs` were renamed. The expected/actual `RefError` values were already
correct; only the human-readable strings were wrong, and two of them quoted recovery-level names
(`RecoverError::ForeignStore`, `RecoverError::IdentityReuse`) that the reference validator never produces.

| Location | Was | Now |
| --- | --- | --- |
| `tests/conformance.rs:2018` | `"ForeignKey precedes IdentityReuse"` | `"WrongStore precedes WrongIncarnation"` |
| `tests/conformance.rs:2093` | `"ForeignKey precedes IdentityReuse"` | `"WrongStore precedes WrongIncarnation"` |
| `tests/conformance.rs:2029` | `"the incarnation check precedes the epoch check"` | `"WrongIncarnation precedes WrongEpoch"` |
| `tests/conformance.rs:2102` | `"the incarnation check precedes the epoch check"` | `"WrongIncarnation precedes WrongEpoch"` |

The last two were renamed in the same pass so that every precedence message names `RefError` variants; leaving
check-function names in the other two would have re-opened the same review point.

Consequence for the historical record: the mutation A output quoted in the earlier evidence file contains the
string `ForeignKey precedes IdentityReuse`. That string existed at the time and is **not** falsified — it is the
pre-revision label. The assertion it belongs to now reads `WrongStore precedes WrongIncarnation`. Nothing else in
the earlier file is affected by the rename.

### 1.2 New recovered-kernel case: `a_restart_names_the_dead_lifetime_before_the_view_it_dropped`

> **Corrected after review.** The test was later renamed to
> `a_restart_names_the_dead_lifetime_before_the_view_it_never_committed`, and the causal claim in the fixture
> explanation below is wrong. This section is kept as the record of the bytes that were tested in round b; the
> correction, the exact tested-vs-corrected diff and the re-verification are in §9.

Added to `tests/findings.rs:208-264`, directly beside the existing restart-prior-art tests. It reuses that file's
existing fixtures (`hist`, `commit_range`) and the same recovery call shape as
`a_restart_refuses_a_capability_issued_by_the_dead_lifetime` (`tests/findings.rs:159-206`); no new helper was
introduced.

Why a new case was needed: the conformance tests build wrongness by editing a live reference, so they show ordering
inside one validator call but say nothing about a reference issued by a genuinely dead host lifetime. The recovery
path is where A3 matters operationally — a capability carried across a restart is wrong in more than one way at
once, and the caller must be told the lifetime is dead rather than handed a "stale view" story.

Fixture (all values genuine, none constructed by hand):

1. `hist(4)` → `Host::bootstrap`.
2. `commit_range(&mut host, &h, 1, 0, 1, "the opening pair", 1)` folds messages 0..1 into a block.
3. `issue_view(&h)` → `view`, then `view(view).msg_ref_at(2)` → `issued`: a real `MsgRef` from `ViewId(1)`.
4. `dead = host.kernel.identity().1` — the live lifetime.
5. `Host::recover(RecoveryPoint::fencing_only(StoreId(0)), h.clone(), host.log.clone(), Incarnation::new(7))` →
   `restarted`; `revived = restarted.kernel.identity().1`, asserted `!= dead`.

The two faults carried by `issued` are both genuine, and neither is injected:

- **stale incarnation** — `issued.incarnation == dead`, the lifetime recovery fenced off;
- **dropped view** — reconciliation clears issued views (`self.state.views.clear(); self.state.rendered.clear();`,
  `src/kernel.rs:1152-1153`), so `ViewId(1)` is genuinely unknown to the recovered kernel.
  *Superseded (§9): recovery never runs reconciliation. `ViewId(1)` is unknown because it was issued after the last
  committed payload and therefore never entered the recovered state at all — it is absent, not discarded.*

Assertions, in order:

| Purpose | Assertion | Expected |
| --- | --- | --- |
| A3 precedence | `restarted.kernel.validate_ref(&h, &issued)` | `Err(RefError::WrongIncarnation { expected: revived, found: dead })` |
| control: second fault is real | same ref with `incarnation = revived`, i.e. `relived` | `Err(RefError::UnknownView(view))` |
| no accepted-state mutation | `restarted.kernel.state()` vs `before` cloned before any validation | equal |
| valid reference still accepted | freshly issued ref from the recovered lifetime | `Ok(())` |

Because `h` is unchanged and `validate_ref` compares the epoch against `history.epoch()`, the epoch of `issued` is
still correct — the masking fault is the incarnation alone, and the reported error is exactly the identity one. The
control proves the second fault is independently detected rather than merely asserted: mutating the presentation
check (below, mutation E) leaves the primary assertion green and turns the control red.

## 2. Verification environment

Isolation: a **new** checkout `<workdir>/verify-7c28f19-a3-precedence-b` in the test container (Debian 12, 4 cores),
reached via `ssh -i <ssh-key> <lab-host>` then `<in-container>`.
Its absence was confirmed before creation (`test -e … → present_exit=1`). The round-a checkout
`<workdir>/verify-7c28f19-a3-precedence-a` was not touched. No Rust compilation or test ran on the vault host.

Staged tree: 353 files from `git ls-files` of the working tree (baseline + uncommitted test delta), tarred with
`--owner=0 --group=0 --numeric-owner`. Byte verification inside the test container: `sha256sum -c <workdir>/tree-manifest-b.tsv
--quiet` → `manifest_exit=0`, and `find . -type f | wc -l` → `353`.

| Artifact | sha256 |
| --- | --- |
| `acp-rust-7c28f19-a3-precedence-b.tar.gz` | `4526fd904975ed68f31e8fed46010a0ff5aa460f1acc67f534b04d5f6d4e0367` |
| `tree-manifest-b.tsv` (353 lines) | `e4cb7f4ce0dc11417a2a2ce2f8503800637cd0a0b90bf6959b5727a62f6e6e1b` |
| `a3b-scripts.tar.gz` | `359de033240cfc155bfa20c9f5b46df39244ebcd1629eb8e87c2fba0afa15303` |
| `src/kernel.rs` (in tree, and in every restore) | `783c91fc1f2e42cb3f38517e0c9155f212f6bf97468630cf2cf222b395266a3c` |
| `tests/conformance.rs` | `756c97c0edadc6ca2df3c3524c0b5d31f2d2f43e4f37e92d86c72b002550cbb3` |
| `tests/findings.rs` | `ab0162c6ad3e811b9c5a0eac202f3f8fed238861f658a048bf4beb0aaaf6734e` |

`src/kernel.rs`'s hash is identical to the round-a manifest line: production source did not change in this round.

Command environment for every cargo invocation inside the test container:

```
env -u CARGO_TARGET_DIR CARGO_HOME=<workdir>/.cargo RUSTUP_HOME=<workdir>/.rustup \
  PATH=<workdir>/.cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin \
  cargo test …
```

Toolchain `cargo 1.99.1` / `rustc 1.99.1`; no registry dependencies.

## 3. Focused results (round b)

```
cargo test --test conformance reference_reports_the_first_wrong_field
  bounded_conformance_exit=0
  test a_block_reference_reports_the_first_wrong_field ... ok
  test a_message_reference_reports_the_first_wrong_field ... ok
  test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 65 filtered out

cargo test --test findings a_restart_names_the_dead_lifetime
  bounded_findings_exit=0
  test a_restart_names_the_dead_lifetime_before_the_view_it_dropped ... ok
  test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 11 filtered out
```

Logs: `<workdir>/a3b-bounded-conformance.log`, `<workdir>/a3b-bounded-findings.log`.

## 4. Mutation experiments (isolated checkout only)

Each mutation: back up `src/kernel.rs` to `<workdir>/kernel.rs.a3b-orig`, apply with a perl literal substitution that
dies unless it matches exactly once, run only the focused tests, then restore from backup and require
`sha256sum src/kernel.rs` to equal the manifest line above. Every restore matched.

### 4.1 Mutation C — presentation before identity in `validate_ref`

Diff applied (one added line, confirmed by `diff -u`):

```diff
     pub fn validate_ref(&self, history: &History, r: &MsgRef) -> Result<(), RefError> {
+        self.check_presentation(r)?;
         self.check_scope(r.store, r.incarnation)?;
```

Result — both new surfaces fail:

```
mutated_conformance_exit=101
test a_block_reference_reports_the_first_wrong_field ... ok
test a_message_reference_reports_the_first_wrong_field ... FAILED
thread 'a_message_reference_reports_the_first_wrong_field' panicked at tests/conformance.rs:2006:5:
  left: Err(ViewEpochMismatch { view: ViewId(0), view_epoch: Epoch(1), ref_epoch: Epoch(2) })
 right: Err(WrongEpoch { expected: Epoch(1), found: Epoch(2) })

mutated_findings_exit=101
test a_restart_names_the_dead_lifetime_before_the_view_it_dropped ... FAILED
thread 'a_restart_names_the_dead_lifetime_before_the_view_it_dropped' panicked at tests/findings.rs:237:5:
  left: Err(UnknownView(ViewId(1)))
 right: Err(WrongIncarnation { expected: Incarnation(00000000000000000000000000000007),
                               found: Incarnation(00000000000000000000000000000000) })
```

Reading: the recovered-kernel test fails for exactly the reason it exists — with presentation first, a dead
lifetime is reported as `UnknownView(ViewId(1))`. The message-reference test fails too, because the moved call
also precedes the epoch check, so the `WrongEpoch`-only control degrades to `ViewEpochMismatch`. The block
reference is unaffected, as expected: mutation C touched `validate_ref` only.

### 4.2 Mutation E — accept an unknown view (control-independence check)

Diff applied:

```diff
         match self.state.rendered.get(&r.view) {
             Some(view) => check_render_slot(view, r),
-            None => Err(RefError::UnknownView(r.view)),
+            None => Ok(()),
         }
```

Result — the primary assertion still passes and the control fails:

```
mutated_conformance_exit=0     (2 passed)
mutated_findings_exit=101
thread 'a_restart_names_the_dead_lifetime_before_the_view_it_dropped' panicked at tests/findings.rs:248:5:
  left: Ok(())
 right: Err(UnknownView(ViewId(1)))
```

Reading: the unrecorded view is not merely a consequence of the lifetime check. With `UnknownView` neutered, the
identity assertion is still satisfied (`WrongIncarnation` is returned first), and it is the control that catches
the disappearance — so the control is a genuine independent detector, not a restatement of the primary.
*Wording corrected in §9 ("dropped by recovery" was wrong); the observation and the log above are unchanged.*

### 4.3 Mutation D — not a demonstration (false negative, recorded as such)

Attempt: delete `self.state.views.clear();` from reconciliation (`src/kernel.rs:1152`), leaving
`blocks.retain` and `rendered.clear()` in place, hoping the pre-recovery view would survive and make the control
pass vacuously, thereby proving that the control's `UnknownView` depends on that line.

Outcome: **no change** — `mutated_conformance_exit=0`, `mutated_findings_exit=0`. The pre-recovery view is still
unknown to the recovered kernel with that statement removed, so this experiment demonstrates nothing and is not
claimed as evidence. Lesson: the view's absence after recovery does not depend on that single `clear()` call
(views are not restored across recovery at all), so the control's sensitivity had to be shown from the
presentation side — which is what mutation E does.
*Superseded in wording (§9): the true reason is that a view issued after the last commit never entered a committed
payload, so recovery — which rebuilds from that payload and never runs reconciliation — has no record of it.
Committed views do remain loadable across recovery (I10); mutation D failed for that reason, not because views are
blanket-dropped.*

## 5. Full suite (clean rebuild of the restored tree)

`cargo clean` first, because an earlier round hit a stale-artifact trap: `cp -p` preserved the backup's older
mtime, so cargo reused a mutated test binary while `src/kernel.rs` was already byte-identical to the baseline.

```
--- kernel.rs hash before clean rebuild ---
783c91fc1f2e42cb3f38517e0c9155f212f6bf97468630cf2cf222b395266a3c  src/kernel.rs
full_test_clean_exit=0

unittests src/lib.rs                        37 passed; 0 failed
unittests src/bin/acp-fold-demo.rs           0 passed; 0 failed
unittests src/bin/acp-lifecycle-demo.rs      0 passed; 0 failed
tests/conformance.rs                        67 passed; 0 failed
tests/durable.rs                            50 passed; 0 failed
tests/durable_crash.rs                       2 passed; 0 failed
tests/findings.rs                           12 passed; 0 failed
tests/lifecycle.rs                          28 passed; 0 failed
tests/projection_cost.rs                     4 passed; 0 failed
tests/slice.rs                              29 passed; 0 failed
tests/tail_memory.rs                         1 passed; 0 failed
Doc-tests acp_txn                            1 passed; 0 failed
```

231 tests, 0 failed (round a: 230; the increase is the one added findings test). Log: `<workdir>/a3b-full-clean.log`.

## 6. State of the working tree after this round

```
 M tests/conformance.rs     (+159 lines: the A3 precedence section, labels corrected)
 M tests/findings.rs        (+57 lines: a_restart_names_the_dead_lifetime_before_the_view_it_dropped)
?? docs/evidence/2026-10-31-a3-reference-precedence-tests.md      (round a, historical)
?? docs/evidence/2026-10-31-a3-reference-precedence-revision.md   (this file)
```

The four files owned by another worker (`docs/evidence/2026-10-31-baseline-7c28f19-cargo-test.log`,
`…-tree-manifest.tsv`, `…-baseline-7c28f19.md`, `docs/phase1-baseline-review-7c28f19.md`) are untouched. Nothing is
staged or committed.

*The block above is the round-b state. After the review correction `tests/findings.rs` is `+62` lines and carries
the renamed test; current hashes are in §9.3.*

## 7. Limits and unaddressed findings

- Only two orderings were demonstrated by mutation in this round — presentation-before-identity (C) and a neutered
  unknown-view rejection (E). Mutation D is recorded as a failed demonstration, not as evidence.
- The recovered-kernel test covers `MsgRef` only. `BlockRef` precedence is covered by the conformance test, but no
  recovered-kernel block case exists; blocks whose epoch is rewritten during reconciliation
  (`src/kernel.rs:1148`) would make an epoch-based variant awkward, and it was not attempted.
- Not covered anywhere: `ForeignStore` at recovery, `RetiredBlock` / `AnchorMoved` / `SummarySuperseded` relative
  to identity, and precedence between view-level errors themselves.
- Side effect to disclose: an early command in this round ran `chmod +x <workdir>/*.sh` inside the test container, which may have
  widened execute bits on unrelated pre-existing helper scripts in `<workdir>`. File contents and ownership were not
  modified. The measured scope, and precisely how far certainty reaches, is in §8.
- The `<workdir>/verify-7c28f19-a3-precedence-b` checkout and `<workdir>/a3b-*` logs remain in the test container; they are scratch, not
  evidence, and are reproducible from the hashes above.

## 8. Scope of the `<workdir>/*.sh` chmod (read-only inventory, appended after review)

The disclosure in §7 was qualitative. This section replaces it with a measured inventory. Nothing was changed to
produce it: the only commands run were `stat -c '%n|%a|%U:%G|%s|%y|%z' <workdir>/*.sh`, `sha256sum <workdir>/*.sh` and
`ls -1 <workdir>/*.sh | wc -l` inside the test container (plus `sha256sum` of my local script copies in
`/tmp/work/acp-rust-a3-precedence/`). No mode was restored or altered, and no prior mode is asserted anywhere below.

### 8.1 Method

`chmod` updates ctime and never mtime, so ctime is the discriminator and mtime preserves each file's own creation
time. The glob `<workdir>/*.sh` is non-recursive, so only top-level `<workdir>` entries could match; scripts that my second
`tar -xzf … -C <workdir>` placed there afterwards are outside the affected set and are visible as a second ctime
cluster.

### 8.2 Result

Current state of `<workdir>/*.sh` in the test container: **111 files**, split into exactly two ctime clusters and two modes.

| Cluster | ctime | Count | Mode | Timestamp in glob | Class |
| --- | --- | --- | --- | --- | --- |
| A | `2026-10-31 21:13:21.638–.649` | **106** | `755` | yes — this is the chmod | affected |
| B | `2026-10-31 21:13:26.584` | 5 | `644` | no — created 5 s later by the re-extraction | mine, unaffected |

Cluster A is the exact affected set: 106 files, all currently `755`. Cluster B is `m-apply-b.sh`,
`m-restore-b.sh`, `m-test-b.sh`, `run-bounded-b.sh`, `run-full-clean-b.sh` — the round-b helper scripts, created
after the chmod ran, which is consistent with their untouched `644`.

Ownership of cluster A: `root:root` for 103 files; `m-apply.sh`, `m-restore.sh` and `m-test.sh` report
`UNKNOWN:users`, i.e. a uid/gid absent from the test container's passwd/group databases — the ownership the copy step gave those
three in round a, not a chmod effect (chmod never changes ownership). Cluster B is `root:root` throughout.

All 106 affected files, `755`:

```
a3_mut_a1.sh              a3_mut_a2.sh              build.sh
deploy-kernel.sh          disk.sh                   disk2.sh
disk3.sh                  dist-verify.sh            exp-2026-10-31-setup.sh
exp-2026-10-31-setup2.sh  live-fold.sh              m-apply.sh        (UNKNOWN:users)
m-restore.sh  (UNKNOWN:users)                       m-test.sh         (UNKNOWN:users)
prep.sh                   probe_a1c.sh              r10-diag1.sh
r10-live-1.sh             r10-live-2.sh             r10-live-3.sh
r10-live-4.sh             r10-live-5.sh             r10-live-7.sh
r10-live-8.sh             r10-live-9.sh             r10-live-10.sh
r10-live-11.sh            r10-live-12.sh            r10-live-13.sh
r10-live-14.sh            r10-live-assemble.sh      r10-live-config.sh
r10-live-seed.sh          r10-nest1.sh              r10-nest2.sh
r10-proof.sh              r10-proof2.sh             r10-proof3.sh
r10m-acp.sh               r10m-sidecar.sh           r10n-acp.sh
r10n-check.sh             r10n-sidecar.sh           r10p-gate.sh
r10r-gate.sh              r10s-gate.sh              r10t-build.sh
r10t-gate.sh              r10u-build.sh             r10u-gate.sh
r10v-build.sh             r10v-gate.sh              r11-build.sh
r11-kernel-delta.sh       r11-kernel-delta2.sh      r11-kernel-delta3.sh
r11-kernel-delta4.sh      r11-kernel-delta5.sh      r11-kernel-delta6.sh
r11-kernel-delta7.sh      r11-kernel-delta8.sh      r11-kernel-verify.sh
r11-kernel-verify2.sh     r11-kernel-verify3.sh     r11-kernel-verify4.sh
r11-kernel-verify5.sh     r11-kernel-verify6.sh     r11-kernel-verify7.sh
r11-kernel-verify8.sh     r11-probe.sh              r11-probe2.sh
r11-probe2-cont.sh        r11-probe3.sh             r11-probe4.sh
r11a-gate.sh              r11b-gate.sh              r11c-gate.sh
r11d-gate.sh              r11e-gate.sh              r11f-gate.sh
r11g-gate.sh              r11j-gate.sh              r11k-gate.sh
r11l-gate.sh              r11m-gate.sh              r11n-gate.sh
r11o-gate.sh              r11p-gate.sh              r6-gates.sh
r6-tests.sh               r6b-gates.sh              r7-gates.sh
r8-build.sh               r9-gate.sh               run-bounded-a3.sh
run-full-a3.sh            run-full-clean-a3.sh      stage-acp.sh
stage-j1.sh               stage-one.sh              t19_verify.sh
t32-cases.sh              t32-matrix.sh             t35-digits.sh
t35-matrix.sh             t5-matrix.sh
```

### 8.3 Mine vs pre-existing — what can be proven

`sha256sum` of each remote file was compared against sha256 of my local copies in
`/tmp/work/acp-rust-a3-precedence/`. Exactly 11 remote files match a local copy, and no others do:

| Remote | Local | sha256 |
| --- | --- | --- |
| `run-bounded-a3.sh` | `run-bounded.sh` | `8b76d8645ad611a988ea1e2f515973d97acd37d5899df62ee1ed668b85fd6f98` |
| `run-full-a3.sh` | `run-full.sh` | `3f32dca376a4e034ecb0684cf08b706d2af3147011ab1ed3f55474d0f11a5d86` |
| `run-full-clean-a3.sh` | `run-full-clean.sh` | `10583aa604633a24b698c3037d3d6085306efd54c3c438d8ed9fd18e800fba10` |
| `m-apply.sh` | `m-apply.sh` | `1559ff87297b28544b3b939e6460ab010c0bac5393e10d589710e3b2527c898f` |
| `m-test.sh` | `m-test.sh` | `6e789f79145acbbbb66b9e86573b10e3fb7d06b31769e12c4a5db9cb4aeba890` |
| `m-restore.sh` | `m-restore.sh` | `6222f23be6a3e39aed9d55fdc27b747b262c4c7de40967cdcf7f6e8c8296d8da` |
| `run-bounded-b.sh` | `run-bounded-b.sh` | `e0b6ff6d495504393777df397fec7892a90af427d21de9bcebb783e385bfff32` (cluster B) |
| `run-full-clean-b.sh` | `run-full-clean-b.sh` | `f66c7ee656b5a23175414e9759b05c63c133f2a793cb27139eee10b6783046e6` (cluster B) |
| `m-apply-b.sh` | `m-apply-b.sh` | `6cba3fbaedfe0df6a29986a5f610e5804c296b6684c6755b1f5283a25a1e0af9` (cluster B) |
| `m-test-b.sh` | `m-test-b.sh` | `4581ffbe02a4c9de7bd23b13fc9f4e1960913253464f785725f80c623fa38eda` (cluster B) |
| `m-restore-b.sh` | `m-restore-b.sh` | `f670f9bf38a74f3fb44b2348df0a8b253c89879631e30d95f64a1ad811d575a2` (cluster B) |

So, of the 106 affected files, **6 are provably mine** (`run-bounded-a3.sh`, `run-full-a3.sh`,
`run-full-clean-a3.sh`, `m-apply.sh`, `m-test.sh`, `m-restore.sh` — byte-identical to my local copies) and **100 are
not mine**. Authorship of those 100 is **not** established by me: they carry mtimes from 2026-10-13 15:24 through
2026-10-31 21:06 — i.e. all predate the 21:13:21 chmod, and at least two of them (`exp-2026-10-31-setup.sh` at
21:05:45 and `exp-2026-10-31-setup2.sh` at 21:06:04) were written in the middle of my own round-a window,
indicating a concurrent session working in the test container `<workdir>`. I make no claim about who wrote them.

### 8.4 What the change to each affected file was, and what remains unknown

`chmod +x` is additive: it can only add execute bits, so no read or write permission on any of the 106 files could
have been removed or granted. Since every affected file now reads `755`, whose read/write bits are `644`, the
read/write class of every affected file is provably unchanged and was `rw-r--r--` before the chmod as well.

The residual uncertainty is the execute bit only: for each of the 106 files the prior mode is one of
`644` (the chmod added `+x`) or a mode that already carried some or all execute bits — most plausibly already `755`
(the chmod then changed no permission at all, only ctime). There is no snapshot, package database entry or copy of
these helper scripts that records their pre-chmod mode, so **which of the two cases applies per file cannot be
established**, and no attempt was made to infer or restore it. That uncertainty is the whole of the harm here:
worst case, execute permission was granted to group and other on 106 throwaway helper scripts in a root-only
directory; file contents and ownership were not affected, and no file gained read or write access.

Deliberately not done: nothing was restored or normalised; no `chmod` ran in this inventory; `.bash_history` or other
operator/other-worker data was not read to reconstruct intent.

## 9. Correction: the view is unrecorded, not dropped (appended after review)

An independent review of the revised delta found a **material error in explanation** in §1.2 and §4.3, not in the
tests' behaviour. This section states what was wrong, gives the corrected mechanism with code references, separates
the bytes that were tested from the bytes after correction, and records the re-verification.

### 9.1 What was wrong

Three statements in this file were wrong about *why* the recovered kernel does not know `ViewId(1)`:

1. the test name `…before_the_view_it_dropped` (chosen in §1.2),
2. the §1.2 bullet crediting reconciliation's `self.state.views.clear(); self.state.rendered.clear();`
   (`src/kernel.rs:1152-1153`) with the disappearance,
3. the §4.3 lesson "views are not restored across recovery at all".

The behaviour asserted by the test was and remains correct: a reference issued before the restart is refused with
`WrongIncarnation`, and correcting only the incarnation exposes a second, independently detected fault (`UnknownView`).
Only the account of where that second fault comes from was wrong.

### 9.2 The corrected mechanism

- Recovery never calls `Kernel::reconcile`. The call chain is `Host::recover` (`src/journal.rs:375`,
  `src/store/host.rs:131`) → `identity::recover` (`src/identity.rs:130-139`) → `recover_state`
  (`src/identity.rs:147-158`: `Kernel::from_state`, `check`, `adopt`, `check_binding`). The `views.clear()` /
  `rendered.clear()` pair at `src/kernel.rs:1152-1153` belongs to `pub fn reconcile(&mut self, history: &History)
  -> Reconciliation` (`src/kernel.rs:1119`), which that chain does not enter.
- Recovery rebuilds from the last committed payload: `Log::recover` (`src/journal.rs:231-243`) walks committed
  payload/commit pairs and returns `chain.into_state()`; a torn or commit-less tail is discarded.
- `issue_view` registers a view in the live kernel only. `issue_view` (`src/kernel.rs:694-697`) delegates to
  `issue_filtered_view` (`src/kernel.rs:707-738`), which does `let id = ViewId(self.state.next_view);
  self.state.next_view += 1; self.state.views.insert(id, View { … });` (`src/kernel.rs:724-737`) and writes no
  journal record.
- In the fixture the view is issued **after** the last commit of the dead lifetime, so that view id never entered any
  committed payload and the recovered kernel holds no record of it. It is **absent**, not discarded. The source
  already states the underlying rule at `src/identity.rs:100-104`: view ids issued after the last commit were never
  durable, so a recovered allocator may legitimately reissue such a number; unique *authority* comes from the
  incarnation tag, not from that cursor.
- `check_presentation` (`src/kernel.rs:788-796`) falls through to `Err(RefError::UnknownView(r.view))` when the
  view appears in neither `state.views` nor `state.rendered` — which is the state the recovered kernel is in here.
- Committed views do remain loadable across recovery (contract I10); the corrected statement does not claim that
  recovery discards views in general, and §4.3's mutation-D false negative now has its true explanation: deleting
  `views.clear()` changed nothing because that line was never the reason.

### 9.3 Test change — comment-only, on identical expressions

`tests/findings.rs` was edited; the test was renamed and its prose corrected:

| Before (tested in round b) | After (corrected) |
| --- | --- |
| `fn a_restart_names_the_dead_lifetime_before_the_view_it_dropped()` | `fn a_restart_names_the_dead_lifetime_before_the_view_it_never_committed()` |
| `// … it cites a view the recovery dropped.` | `// … it cites a view that never reached a committed payload.` plus four explanatory lines citing `src/kernel.rs:724-737`, `Log::recover` (`src/journal.rs:231-243`) and "recovery never runs reconciliation" |
| `// Two faults at once: the dead lifetime and the view the recovery dropped.` | `// Two faults at once: the dead lifetime and the view that was never committed.` |
| `"the dead lifetime is named before the dropped view"` | `"the dead lifetime is named before the unrecorded view"` |
| `"the dropped view is rejected on its own once the lifetime is corrected"` | `"the unrecorded view is rejected on its own once the lifetime is corrected"` |

The tested bytes were reconstructed from the round-b package and compared byte-for-byte:

```
$ sha256sum /tmp/work/acp-rust-a3-precedence/tested-b/tests/findings.rs
ab0162c6ad3e811b9c5a0eac202f3f8fed238861f658a048bf4beb0aaaf6734e   (round-b manifest value)

$ diff -u …/tested-b/tests/findings.rs tests/findings.rs
--- …/tested-b/tests/findings.rs
+++ tests/findings.rs
@@ -206,14 +206,19 @@
-fn a_restart_names_the_dead_lifetime_before_the_view_it_dropped() {
+fn a_restart_names_the_dead_lifetime_before_the_view_it_never_committed() {
     // … (comment lines only)
@@ -233,22 +238,22 @@
-    // Two faults at once: the dead lifetime and the view the recovery dropped.
+    // Two faults at once: the dead lifetime and the view that was never committed.
-        "the dead lifetime is named before the dropped view"
+        "the dead lifetime is named before the unrecorded view"
-    // wrong, and wrong for the second reason — so the dropped view is a real,
+    // wrong, and wrong for the second reason — so the unrecorded view is a real,
-        "the dropped view is rejected on its own once the lifetime is corrected"
+        "the unrecorded view is rejected on its own once the lifetime is corrected"
```

Every statement that executes is byte-identical: `Host::recover(RecoveryPoint::fencing_only(StoreId(0)), h.clone(),
host.log.clone(), Incarnation::new(7))`, the `assert_ne!(revived, dead, …)`, the primary
`assert_eq!(restarted.kernel.validate_ref(&h, &issued), Err(RefError::WrongIncarnation { expected: revived, found:
dead }), …)`, the control `relived.incarnation = revived;` with `Err(RefError::UnknownView(view))`, the
`assert_eq!(restarted.kernel.state(), &before, …)` invariance check and the fresh-reference `Ok(())` check. No
semantics, assertions, fixtures, thresholds or production code changed.

Hashes:

| Path | Round b (tested) | After correction |
| --- | --- | --- |
| `tests/findings.rs` | `ab0162c6ad3e811b9c5a0eac202f3f8fed238861f658a048bf4beb0aaaf6734e` (626 lines) | `1ece93536a25a3a7a6344ecf079e95fd5dcde7e90f69f677d30bcd64d8f2133c` (631 lines) |
| `tests/conformance.rs` | `756c97c0edadc6ca2df3c3524c0b5d31f2d2f43e4f37e92d86c72b002550cbb3` | unchanged |
| `src/kernel.rs` | `783c91fc1f2e42cb3f38517e0c9155f212f6bf97468630cf2cf222b395266a3c` | unchanged |

### 9.4 Re-verification (new isolated checkout c)

A new checkout was used because checkout b still holds the pre-correction bytes. Absence was confirmed before
creation (`<in-container> test -e <workdir>/verify-7c28f19-a3-precedence-c` → `present_exit=1`), and this round ran no
`chmod`; the scripts were extracted at `<workdir>`, not inside the checkout.

| Artifact | sha256 |
| --- | --- |
| package `acp-rust-7c28f19-a3-precedence-c.tar.gz` (992818 bytes, 353 tracked paths) | `032538f4655aab50d99ba76e4b142f5968b679a10645ccdb791f5a8fc4f85c94` |
| `tree-manifest-c.tsv` (353 lines) | `35f72c2449f8d846c140bfb823ddfff65afc3dc30240a78ed1089bfd9f64634b` |
| `a3c-scripts.tar.gz` (`run-bounded-c.sh`, `run-full-clean-c.sh`) | `e7e2fdcb3d03f2987e4bdf18ea69f750701b263ca29a9ba40e90a65a24cf9385` |

Inside the test container: `sha256sum -c <workdir>/tree-manifest-c.tsv --quiet` → `manifest_exit=0`; `find . -type f | wc -l`
→ `353`; `tests/findings.rs` = `1ece9353…133c`, `src/kernel.rs` = `783c91fc…266a3c`.

Focused, both filters `a_restart_names_the_dead_lifetime` (still matches the renamed test) and
`reference_reports_the_first_wrong_field`:

```
Compiling acp-transaction-prototype v0.1.0 (<workdir>/verify-7c28f19-a3-precedence-c)
test a_message_reference_reports_the_first_wrong_field ... ok
test a_block_reference_reports_the_first_wrong_field ... ok
test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 65 filtered out

test a_restart_names_the_dead_lifetime_before_the_view_it_never_committed ... ok
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 11 filtered out
```

Full suite after `cargo clean` (clean build, so the stale-artifact trap of §5 cannot apply):

```
full_test_clean_exit=0
lib 37 passed   acp-fold-demo 0   acp-lifecycle-demo 0   conformance 67   durable 50
durable_crash 2   findings 12   lifecycle 28   projection_cost 4   slice 29
tail_memory 1   Doc-tests acp_txn 1        → 231 tests, 0 failed
```

Log: `<workdir>/a3c-full-clean.log`. Environment prefix, identical to §2:
`env -u CARGO_TARGET_DIR CARGO_HOME=<workdir>/.cargo RUSTUP_HOME=<workdir>/.rustup PATH=<workdir>/.cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin`.
No cargo command has ever run on the host that holds the vault.

### 9.5 What this correction does not touch

The earlier sections stand as the historical record of what was run and what it printed, including the round-b
hashes, mutation A/C/D/E outputs and the pre-correction panic strings. They are not rewritten; where their
explanation was wrong, the stale text is marked *superseded (§9)* in place and left visible. The mutation results
themselves are unaffected: C and E moved or neutered checks and produced their exact `left`/`right` values against
byte-identical assertions; D remains recorded as a false negative whose true reason §9.2 now supplies.

Limitations carried forward: the recovered-kernel case is `MsgRef` only; `ForeignStore` at recovery,
`RetiredBlock`/`AnchorMoved`/`SummarySuperseded` relative to identity, and precedence among view-level errors are
still untested; and the `<workdir>/*.sh` execute-bit uncertainty of §8 is unchanged by this round.


# Test container — store-layer stale-floor conformance test

Date: 2026-11-01
Host: the test container (`<in-container>` from the lab host), work root `<workdir>/acp-floor-1`
Branch: `feat/kernel-reversible-lifecycle`, base commit `f893e4f` + uncommitted Phase 2 discovery/inspection/status changes + this round's changes.

## Finding under test

Logged during the Phase 2 coverage review (pre-existing store/identity layer, not introduced by
the discovery slices):

- `src/store/host.rs:180-187` — `persist_floor` is caller-driven and is **not** called from
  `DurableHost::accept` (`src/store/host.rs:211-225`).
- `src/store/host.rs:166-171` — `recovery_point()` reports the live `commit_rev`
  (`floor_value()` is `RollbackSeq(state.commit_rev.0)`), so a caller that hands that point
  straight back to `recover` can never observe a rollback.
- `src/identity.rs:83-90` — `check` compares the recovered revision with `point.rollback_floor`;
  the verdict therefore depends entirely on the caller having supplied the *persisted* value.

## What was added

`tests/durable.rs`: `a_persisted_floor_detects_a_restore_that_a_live_position_would_accept`.

It builds the real shape rather than an artificial floor:

1. bootstrap, fold one span (commit rev 1), persist the floor (1), snapshot the journal bytes;
2. fold a second span (commit rev 2), persist the floor (2);
3. restore the snapshot — the journal is now one commit behind a floor that outlived it;
4. reopen with the point the live host reported at rev 1 → **accepted**, which is the hazard the
   finding names;
5. reopen with the value read back from the floor file → `RecoverError::RollbackDetected
   { durable: RollbackSeq(1), floor: RollbackSeq(2) }`.

The two assertions are the discrimination: the same journal recovers cleanly against one value and
is refused against the other, so the test measures which value the fence is built from.

`src/store/host.rs`: documentation only (no behaviour change). `DurableHost::recovery_point` now
states that what it reports is the position durable *now*, so handing it back to `recover`
re-derives the fence from the state it judges and can never report a rollback; the value becomes a
fence only once written outside the journal by `persist_floor`.

## Outcome

The test passed as written against unmodified recovery code. No implementation defect was found:
`identity::check` already compares against the floor it is given, and `persist_floor` already writes
a monotone value outside the journal. The Medium is therefore **a caller-contract gap, closed by
evidence and by the doc sentence**, not a code defect — the store layer behaves as
`docs/recovery-contract-spec.md` G2 requires, and the contract now says out loud which value the
caller must supply.

## Environment and invocation

    ssh -i <ssh-key> <lab-host> \
      '<in-container> sh -c "cd <workdir>/acp-floor-1 && \
        env PATH=<workdir>/.cargo/bin:/usr/bin:/bin CARGO_HOME=<workdir>/.cargo \
            RUSTUP_HOME=<workdir>/.rustup cargo test --offline --locked"'

Staging: tarball `/tmp/work/acp-floor-1.tar.gz` (worktree minus `./target`, `./.git`),
sha256 `8611c5ba5ecd3febf2624c02dad3e9cbd7ed290fd1a2197cc3fa2bd4f8c19b54`, scp to the node then
`<copy-to-container>`, extracted to `<workdir>/acp-floor-1`. The two changed files were then re-pushed after
this round's edits and the guest hashes confirmed equal to the vault copies.

Guest disk was at 98 %; space was recovered by deleting only build output —
`<workdir>/acp-cleanup-540188a/target`, `<workdir>/acp-mutant-a/target`, `<workdir>/acp-mutant-b/target`.
No log, source tree or tarball was removed.

## Results — `<workdir>/acp-floor-2.log`

`cargo test --offline --locked`: exit 0, `grep -c warning` = 0.

| target | passed | failed |
| --- | --- | --- |
| `src/lib.rs` (unit tests, incl. `discovery::tests`) | 91 | 0 |
| bin `acp-fold-demo` | 0 | 0 |
| bin `acp-lifecycle-demo` | 0 | 0 |
| `conformance` | 67 | 0 |
| `durable` | **51** | 0 |
| `durable_crash` | 2 | 0 |
| `findings` | 12 | 0 |
| `lifecycle` | 30 | 0 |
| `projection_cost` | 4 | 0 |
| `slice` | 29 | 0 |
| `tail_memory` | 1 | 0 |
| doc-tests | 1 | 0 |
| **total** | **288** | **0** |

`--test durable` alone: 51 passed, 0 failed (50 before this round).

**Baseline, stated explicitly.** 288 is the whole suite *as it stood when this run was
taken*. `docs/evidence/2026-11-01-discovery-status.md` records 287 for its own run —
taken before this test existed, with `tests/durable.rs` at 50. A later round reviewed the
test below and, while adding a status test of its own, re-ran the whole suite at **289**
(durable still 51). The figures differ because the tree grew between runs; nothing was
re-counted or rewritten.

## TASK C re-verification (same day, later round)

The review found that the comment on the test below overclaimed — "a live-host point cannot
see the restored-away commit" is true only of a point captured *before* the lost commit. The
comment now says what the test actually discriminates (a stale capture versus the persisted
floor), and the re-taken contrast is pinned by a third reopen that must report
`RollbackDetected`. Re-run on the re-staged tree
(`/tmp/work/acp-floor-fix-1.tar.gz` sha256
`05e20394831bbc8f3264917da84e3bf8476fe45dc72ae34016d456a9156a14e0`, guest
`<workdir>/acp-floor-fix-1/acp-rust`, log `<workdir>/acp-floor-fix-2.log`): exit 0, zero warnings,
**289 runs, 0 failed** (lib 92, bins 0/0, conformance 67, durable 51, durable_crash 2,
findings 12, lifecycle 30, projection_cost 4, slice 29, tail_memory 1, doctests 1).
Tested hashes: `tests/durable.rs`
`a819206cd4550533e147c38ba10a78c0504210ede408daa815481430844e20b2`, `src/store/host.rs`
`e7a5bad85a8375fb526476c5055953320788e388df08e86a990946bb7954d781` (unchanged),
`src/discovery.rs` `036c969ddb2bab0aff7bb7692d242388b16ffaf94cc56f92bee05606ce48358d`,
`docs/discovery-contract.md` `4db4f2e7d668aec7da067281fb45ac704a1dc4e5f02082ed67b8086d1e9266ed`.

Two mutants of the new contrast, applied to the guest tree only and reverted afterwards
(guest hashes re-checked equal to the vault copies):

| mutant | change | result | killed by |
| --- | --- | --- | --- |
| M-u2 | capture `retaken_point = stale_point` (a point that does not track later commits) | 0 passed, 1 failed | the capture assertion — `left: RollbackSeq(1) / right: RollbackSeq(2)` |
| M-u3 | third reopen passes `stale_point.0` instead of `retaken_point.0` | 0 passed, 1 failed | the third reopen — `left: None / right: Some(Recover(RollbackDetected { durable: RollbackSeq(1), floor: RollbackSeq(2) }))`, "a point re-taken after the lost commit reports it, so liveness is not the difference" |

**Survived:** none. M-u2 and M-u3 are *fixture* mutants — they change how the test captures a
point, not production code — and that is deliberate: `DurableHost::recovery_point` has no
second sensible implementation to mutate (it returns the live commit by construction), so the
discrimination to demonstrate is that a stale capture and a re-taken capture yield different
verdicts. `M-t1`/`M-t2` above remain the production-code mutants for this surface.

## Tested hashes (vault == guest)

| file | sha256 |
| --- | --- |
| `tests/durable.rs` | `91af0db462967744b74f9e5b2ca5866ded3ba712858015114c8842866f0e9c47` |
| `src/store/host.rs` | `e7a5bad85a8375fb526476c5055953320788e388df08e86a990946bb7954d781` |
| `src/identity.rs` | `c5f653b6a1c9677d93fbcd571795a0742934c5c60c722e60374dab75923c2abf` (unchanged) |
| `src/discovery.rs` | `c450a0e7fca172de54b37cb977ae0e014e9511515792d9430c5ac9486c077591` (unchanged this round) |
| `docs/discovery-contract.md` | `2e51c34a9b4252b9be73240c43149a80cbc13dcc084ae01a3f0b87115f60dbcd` (unchanged this round) |

## Mutants

| id | change | result |
| --- | --- | --- |
| M-t1 | delete the rollback-detection block in `src/identity.rs:83-90` | **killed** by `a_persisted_floor_detects_a_restore_that_a_live_position_would_accept`: `left: None / right: Some(Recover(RollbackDetected { durable: RollbackSeq(1), floor: RollbackSeq(2) }))` |
| M-t2 | `rollback_floor: Some(self.floor_value())` → `rollback_floor: None` in `recovery_point` | **killed** by the same test at the first assertion (`a committed position`), pinning that the point reports the durable commit |

Both mutants were applied to the guest tree only and reverted from the tarball; the guest hashes
above are the post-revert values.

## What this run does not establish

- It does not prove that any particular host actually persists the floor — the store API keeps
  `persist_floor` caller-driven by design (`docs/recovery-contract-spec.md` A6/C1), so a host that
  never calls it still runs G1-only, undetectably.
- It does not exercise the crash paths (payload durable, commit missing) — those live in
  `tests/durable_crash.rs`.
- `cargo fmt --check` is already dirty upstream (`examples/store_scale.rs:107,128,158`); slop-gate
  was not run; no blind review was performed on this round.
- Nothing was committed or pushed; the worktree is left dirty for parent review.

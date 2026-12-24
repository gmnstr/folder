# Test container — read-only structural status for the discovery layer

**Date:** 2026-11-01
**Host:** the test container via `<in-container>` from `<lab-host>`
**Branch:** `feat/kernel-reversible-lifecycle` at `f893e4f` + the uncommitted status slice
**Scope:** TASK A of the Phase 2 follow-on — smallest read-only structural-status API

## What was added

* `src/discovery.rs` — `StructuralStatus { address, projection_slots, blocks, tiers }`,
  `StatusAddress { store, incarnation, epoch, history_rev, kernel_rev }`,
  `BlockCounts { shown, hidden, retired_unfolded, retired_consumed }`, and
  `pub fn status(kernel, history) -> Result<StructuralStatus, Error>`.
* `docs/discovery-contract.md` — new §8 "Structural status" (written before the code),
  the acceptance mapping renumbered to §9 with three new rows.
* Eight tests: `a_status_describes_the_rendered_projection`,
  `an_empty_projection_has_nothing_to_count`,
  `a_hidden_block_is_counted_as_structure_not_material`,
  `a_consumed_child_is_counted_retired_not_listed_as_a_block`,
  `an_unfolded_block_retires_its_rung`, `status_refuses_a_history_that_does_not_bind`,
  `an_unreconciled_rewrite_has_no_status`, `status_is_a_read_that_mints_nothing`.

`status` renders first (`Error::Unrenderable`), then checks the binding
(`Error::Unbound`), then makes one pass over the accepted blocks. It issues no view,
mints no ref, touches no kernel code, and reports counts rather than contents —
retired blocks are counted and never described.

## Environment

```
scp -i <ssh-key> \
    /tmp/work/acp-status-1.tar.gz <lab-host>:/tmp/acp-status-1.tar.gz
ssh <lab-host> '<copy-to-container> /tmp/acp-status-1.tar.gz <workdir>/acp-status-1.tar.gz'
<in-container> sh -c 'tar -xzf <workdir>/acp-status-1.tar.gz -C <workdir>/acp-status-1'
```

* staging tarball `acp-status-1.tar.gz`, sha256
  `c9d9353a61dd989d8ce4c661efc26ddf96e8feebc3236ddcc17a6ad201c20636` (1.1 MiB,
  worktree at `f893e4f` + the status slice, `target/` and `.git/` excluded)
* work root `<workdir>/acp-status-1/acp-rust`
* `PATH=<workdir>/.cargo/bin:/usr/bin:/bin CARGO_HOME=<workdir>/.cargo RUSTUP_HOME=<workdir>/.rustup`

## Command

```
cd <workdir>/acp-status-1/acp-rust
env PATH=<workdir>/.cargo/bin:/usr/bin:/bin CARGO_HOME=<workdir>/.cargo \
    RUSTUP_HOME=<workdir>/.rustup cargo test --offline --locked
```

Log: `<workdir>/acp-status-3.log` (the verifying run, after the mutants were reverted
and the mtimes refreshed).

## Tested artefacts (vault == guest sha256)

| file | sha256 |
| --- | --- |
| `src/discovery.rs` | `c450a0e7fca172de54b37cb977ae0e014e9511515792d9430c5ac9486c077591` |
| `docs/discovery-contract.md` | `2e51c34a9b4252b9be73240c43149a80cbc13dcc084ae01a3f0b87115f60dbcd` |
| `src/lib.rs` (unchanged) | `ecbbfe0b3f91f57ad3724a6669cf24e01d1bcbb284a367279916fa042327c59b` |
| `src/kernel/fold.rs` (unchanged) | `25ce607b67f11297b02050a8cc41134f1070f131ad9d66ee023a412dad7ed31a` |

## Results

`exit=0`, zero warnings (`grep -c warning` → `0`).

| target | passed | failed |
| --- | --- | --- |
| `src/lib.rs` (includes 54 `discovery::tests`) | 91 | 0 |
| `src/bin/acp-fold-demo.rs` | 0 | 0 |
| `src/bin/acp-lifecycle-demo.rs` | 0 | 0 |
| `tests/conformance.rs` | 67 | 0 |
| `tests/durable.rs` | 50 | 0 |
| `tests/durable_crash.rs` | 2 | 0 |
| `tests/findings.rs` | 12 | 0 |
| `tests/lifecycle.rs` | 30 | 0 |
| `tests/projection_cost.rs` | 4 | 0 |
| `tests/slice.rs` | 29 | 0 |
| `tests/tail_memory.rs` | 1 | 0 |
| doctests | 1 | 0 |
| **total** | **287** | **0** |

Growth of the library target: 62 lib tests at `da4a09c` (25 of them `discovery::tests`),
83 at `f893e4f` (46 discovery tests), 91 now (37 pre-existing plus 54 discovery tests);
this round added the eight status tests.

**Baseline, stated explicitly.** 287 is the whole suite *as it stood when this run was
taken*: `tests/durable.rs` held 50 tests. `docs/evidence/2026-11-01-store-stale-floor.md`
records 288 — the same suite after `a_persisted_floor_detects_a_restore_that_a_live_position_would_accept`
joined that target (51). A later round added
`the_tiers_are_reported_in_ascending_order_not_creation_order` and re-ran the whole suite at
**289** with 92 library tests (see below). The three figures differ because the tree grew
between runs, not because any count was revised.

## Discrimination mutants

Applied to the guest copy only, run with
`cargo test --offline --locked --lib discovery`, and reverted from the tarball
after each (`touch src/discovery.rs` before the next run, see below).

| mutant | change | result | killed by |
| --- | --- | --- | --- |
| M-s1 | delete `kernel.check_binding(history).map_err(Error::Unbound)?;` from `status` | 53 passed, 1 failed | `status_refuses_a_history_that_does_not_bind` |
| M-s2 | count a hidden block as shown (`blocks.hidden += 1` → `blocks.shown += 1`) | 53 passed, 1 failed | `a_hidden_block_is_counted_as_structure_not_material` |
| M-s3 | count a consumed block as unfolded | 53 passed, 1 failed | `a_consumed_child_is_counted_retired_not_listed_as_a_block` |
| M-s4 | swap the two fences: `check_binding` before `render` | 53 passed, 1 failed | `an_unreconciled_rewrite_has_no_status` (`Unbound(EpochDiverged …)` vs the expected `Unrenderable(StaleEpoch …)`) |

M-s4 is the interesting one: it shows the render-before-binding order is load-bearing,
not cosmetic — with the order swapped an unreconciled rewrite is reported as a binding
failure instead of an unreconcilable projection.

**Survived:** none of the four; each was killed by exactly one named test, and no
other test moved.

**False positive worth recording.** The first attempt at M-s3 deleted the match arm
outright, which does not compile (`error[E0004]: non-exhaustive patterns:
BlockStatus::Retired(kernel::Retirement::Consumed(_)) not covered`) — replaced with the
miscount above. Restoring a file with `tar -xzf` also restores the archive's mtime,
which is older than the built artefact, so cargo skipped the rebuild and re-ran the
**mutant** binary against a pristine tree, reporting a spurious failure. The verifying
run therefore `touch`es the restored files first; every mutant run used `sed`, whose
mtime is newer, so those results are genuine.

## Disk

The guest `/` (`/dev/loop1`, 40 GiB) was at 8 KiB free from earlier run trees. Two
build-only `target/` directories from inspection rounds 1–2 were removed to recover
1.0 GiB; no source, document or log was deleted, and `<workdir>/acp-inspect-3.log`,
`<workdir>/acp-inspect-4.log` and the tarballs remain in place.

## What this run does not establish

* No compressible-region policy and no budget/token estimate: both are Phase 3 and are
  explicitly named as out of scope in §8's non-claims.
* No ranking, index, embeddings or per-message enumeration; `projection_slots` and the
  block counts are totals, not lists of identities.
* Retired blocks are counted but never described (D6/D9), and the status discloses no
  summary text at all — a block whose summary the projection hides is counted under
  `hidden`, never quoted.
* `cargo fmt --check` is already dirty upstream (`examples/store_scale.rs:107,128,158`);
  this slice does not reformat the repository.
* No slop-gate run and no independent blind review of this round.
* Nothing was committed or pushed; the worktree is left dirty for review.

## TASK C re-verification (same day, later round)

The review of this slice asked for a status test with two rungs, and while adding it the
guest tree was re-staged and the whole suite re-run. Snapshot
`/tmp/work/acp-floor-fix-1.tar.gz` sha256
`05e20394831bbc8f3264917da84e3bf8476fe45dc72ae34016d456a9156a14e0`, extracted to
`<workdir>/acp-floor-fix-1/acp-rust`; build log `<workdir>/acp-floor-fix-2.log`.

| target | passed | failed |
| --- | --- | --- |
| `src/lib.rs` (includes 55 `discovery::tests`) | 92 | 0 |
| `src/bin/acp-fold-demo.rs` | 0 | 0 |
| `src/bin/acp-lifecycle-demo.rs` | 0 | 0 |
| `tests/conformance.rs` | 67 | 0 |
| `tests/durable.rs` | 51 | 0 |
| `tests/durable_crash.rs` | 2 | 0 |
| `tests/findings.rs` | 12 | 0 |
| `tests/lifecycle.rs` | 30 | 0 |
| `tests/projection_cost.rs` | 4 | 0 |
| `tests/slice.rs` | 29 | 0 |
| `tests/tail_memory.rs` | 1 | 0 |
| doctests | 1 | 0 |
| **total** | **289** | **0** |

`exit=0`, zero warnings. Tested hashes: `src/discovery.rs`
`036c969ddb2bab0aff7bb7692d242388b16ffaf94cc56f92bee05606ce48358d`,
`tests/durable.rs` `a819206cd4550533e147c38ba10a78c0504210ede408daa815481430844e20b2`,
`src/store/host.rs` `e7a5bad85a8375fb526476c5055953320788e388df08e86a990946bb7954d781`,
`docs/discovery-contract.md` `4db4f2e7d668aec7da067281fb45ac704a1dc4e5f02082ed67b8086d1e9266ed`;
the guest tree matched all four before the run and again after the mutants were reverted.

Mutant M-u1 deleted `tiers.sort_unstable();` (guest `src/discovery.rs:501`): the new test
failed with `left: [(2, 1), (1, 1)] / right: [(1, 1), (2, 1)]`, so the sort is load-bearing
— `BTreeMap<BlockId, Block>` visits the deeper block first because it was allocated first.
No other status test moved, which is the point: only a two-rung projection exercises the order.

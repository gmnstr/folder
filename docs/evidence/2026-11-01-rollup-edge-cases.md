# Test container — rollup edge cases (three advisory fixes)

- Date: 2026-11-01
- Base: `af4557a phase3: hierarchical rollup slice and narrowed freshness guarantee`
- Branch: `feat/kernel-reversible-lifecycle`
- Guest: the test container (`ssh <lab-host>` → `<in-container>`)
- Toolchain: `rustc 1.99.1 (58cf8f9c3 2026-10-13)`, `cargo 1.99.1 (5f94df478 2026-08-27)`
- Kernel files `src/kernel.rs`, `src/kernel/fold.rs`, `src/tiers.rs`: **unchanged**, `git diff
  --stat HEAD --` over them is empty. No commit, no push.

## What changed

Three advisory-layer fixes in `src/selection.rs`, all inside `rollup` / `Rollup::proposal`,
plus three discriminating tests and the docs that describe them.

**1. A fan-in cap below two is the off switch.** `rollup` now opens with

```rust
if policy.max_children < 2 {
    return None;
}
```

Before this, a cap of zero never matched the equality test in the group loop, so zero read as
"no cap" while one read as "no rollup" — the same knob meant two different things. Both mean
*no rollup selection*, which is the only way to switch the policy off, and the `RollupPolicy`
doc says so.

**2. A block at `u8::MAX` is a barrier, not a candidate.** The row-collection loop skips it:

```rust
if block.tier == u8::MAX {
    continue;
}
```

Nothing can be nested above it, and its covered extent still separates the groups either side,
so it must not end the scan. Before this, `build_rollup`'s `?` on
`tiers::for_children_checked` returned `None` for the *first* eligible group containing such a
block, which aborted the whole scan and hid every legal rollup behind it. Retrying on `None`
was rejected: it re-admits the offending rows and can skip a legal shorter window.

**3. A refolded child invalidates the rollup that named it.** Rows now carry `block.refolds`,
`Rollup` carries `pub versions: Vec<u32>` (one per child, same order), and
`Rollup::proposal` refuses a child whose count moved:

```rust
if self.versions[at] != block.refolds {
    return Err(SelectionError::RollupSummaryMoved { block: *child });
}
```

This is a **compile-time API break**: `Rollup` is a public struct with public fields, so any
external constructor written as a struct literal no longer compiles until it names `versions`.
The four literals in `tests/policy.rs` were updated with `versions: vec![0, 0]`; code that builds
a rollup through `rollup()` is unaffected, and that is the intended way to obtain one.

A refold keeps the block active, keeps its epoch, keeps its coverage and only replaces its
summary (`b.refolds += 1` in `apply_action`), so every other check in `proposal` passed and a
plan naming superseded child text was handed out. The remedy differs from a moved block — read
the child again and rewrite the parent summary — hence a distinct variant rather than
`RollupMoved`. `self.tier` is still recomputed from the children and never compared.

## After review

A blind review accepted the slice with four Low findings; three changed code or text and one
confirmed nothing needed to change.

- **`versions` length.** `Rollup::proposal` now refuses a versions vector whose length differs
  from `children.len()` before it inspects any child, with `RollupMoved` rather than
  `RollupSummaryMoved`: a short vector cannot describe these children and a long one describes
  children this rollup does not name, so neither is "the child's text moved" — the remedy is to
  pick again, not to re-read a child. The variant needs a block, so it carries the first child,
  which is the only child the vector is guaranteed to disagree with first. Discriminating test:
  `a_rollup_with_versions_of_the_wrong_length_is_refused_as_moved` (short and long, both distinct
  from the refold case, with the untouched pick still usable afterwards).
- **Compile-time break.** Documented above: adding `pub versions` breaks external struct-literal
  construction of `Rollup`.
- **Cap-1 wording.** `a_rollup_policy_below_two_children_is_off` now says that cap 0 is off
  *because of the guard* while cap 1 is off *by scan structure* — the group loop breaks before a
  group can reach two children, so `build_rollup` is never asked. The assertion is unchanged; the
  comment no longer implies the guard is what stops both.
- **No change** to the `versions` check itself or the `u8::MAX` skip: both are advisory
  restatements of a kernel that would accept the plan, and the reviewer confirmed the
  justification holds.

## Verification on the test container — before review

Command (fresh `target/`, no `CARGO_TARGET_DIR`):

```sh
cd <workdir>/acp-edge-1 && env -u CARGO_TARGET_DIR CARGO_HOME=<workdir>/.cargo \
  RUSTUP_HOME=<workdir>/.rustup PATH=<workdir>/.cargo/bin:$PATH cargo test --offline --locked
```

```
EXIT=0
^warning lines: 0
lib.rs            92 passed
acp-fold-demo      0 passed
acp-lifecycle-demo 0 passed
conformance       67 passed
durable           51 passed
durable_crash      2 passed
findings          12 passed
lifecycle         30 passed
policy            40 passed   (was 37; +3 new)
projection_cost    4 passed
slice             29 passed
tail_memory        1 passed
doc-tests          1 passed
total            329 passed, 0 failed
```

Baseline at `af4557a` was 326. Full log: `2026-11-01-rollup-edge-full.log`.

## Re-run after review

The review fixes add the length check and one test, and nothing else touches behaviour. New guest
directory `<workdir>/acp-edge-2`, fresh `target/`, tarball
`/tmp/work/acp-select-impl/review-fixes-1.tar.gz` sha256
`ce76a2c8b482b826accfd0339ba9d7666d57730eb1a09735eab14004f1c663b5`, verified identical at another container,
node `<workdir>` and guest `<workdir>`, guest sha256 matched the local ones before the run.

```
EXIT=0
^warning lines: 0
lib.rs            92 passed
acp-fold-demo      0 passed
acp-lifecycle-demo 0 passed
conformance       67 passed
durable           51 passed
durable_crash      2 passed
findings          12 passed
lifecycle         30 passed
policy            41 passed   (was 40; +1 new)
projection_cost    4 passed
slice             29 passed
tail_memory        1 passed
doc-tests          1 passed
total            330 passed, 0 failed
```

Log: `2026-11-01-rollup-edge-review-full.log`.

**Mutation.** Removing the length check (`if self.versions.len() != self.children.len() {` →
`if false {`; mutant `src/selection.rs` sha256
`05302d82037822a8a1200298c71fa84694be8d4685ac5af3e025cdf932fa5179`) gives

```
test result: FAILED. 40 passed; 1 failed
---- a_rollup_with_versions_of_the_wrong_length_is_refused_as_moved stdout ----
thread 'a_rollup_with_versions_of_the_wrong_length_is_refused_as_moved' (477449) panicked at src/selection.rs:791:29:
index out of bounds: the len is 1 but the index is 1
```

— only the new test fails, and it fails by indexing past a short vector, which is exactly the
state the guard exists to make impossible. Source restored and re-hashed as `cbf2edb9…`. Log:
`2026-11-01-rollup-edge-review-mutation.log`.

This evidence document was edited after the run (the sections above); no source or test file
changed after the tarball that was run, and both source hashes are identical locally and on the
guest.

## Discrimination (mutation)

Each mutation was applied in place on the guest, the policy target run, and the source restored
and re-hashed as `587030f5…` afterwards. Each failed exactly one test and nothing else.

| mutation | mutant `src/selection.rs` sha256 | result |
| --- | --- | --- |
| A — remove the `u8::MAX` skip | `03bc35d051de47293fff7e631c1e3cde42b0d7d1231f19743f982f29ba4e362e` | `FAILED. 39 passed; 1 failed` — only `a_top_of_scale_block_does_not_starve_later_pairs` (`tests/policy.rs:1372:69: the pair behind it`) |
| B — `Some(_version) => {}` (comparison removed) | `5130322dcb14e8e18b9386449b1078d96ea43e9c56e8276976ed5615320dc5b7` | `FAILED. 39 passed; 1 failed` — only `a_refolded_child_refuses_the_stale_rollup` (`tests/policy.rs:1425:14`, `unwrap_err()` on an `Ok(ProposalDef { … summary: "all four", tier: 2 … })`) |
| C — remove the `max_children < 2` guard | `be30108fada9607e7f0a126418bb50e5d094a04b127519a4450a0f54e2f2e4f5` | `FAILED. 39 passed; 1 failed` — only `a_rollup_policy_below_two_children_is_off` (`tests/policy.rs:1345:5: a cap of zero selects nothing; it is not an unbounded fan-in`) |

Logs: `2026-11-01-rollup-edge-mutation-{a,b,c}.log`.

## The new tests

Before review, three:

- `a_rollup_policy_below_two_children_is_off` — cap 0 → `None`, cap 1 → `None`, cap 2 → `Some`.
- `a_top_of_scale_block_does_not_starve_later_pairs` — a `u8::MAX` block, then pairs over
  messages 3–4 and 5–6; the picked rollup is the pair behind it, and never contains the top.
- `a_refolded_child_refuses_the_stale_rollup` — two adjacent blocks, `rollup()`, restore, then
  `Op::Refold` of the first child; the pre-refold `Rollup` answers
  `SelectionError::RollupSummaryMoved { block }`, while a fresh `rollup()` (`versions == [1, 0]`)
  proposes cleanly.

After review, one more:

- `a_rollup_with_versions_of_the_wrong_length_is_refused_as_moved` — the same pair, then copies of
  the pick with one version too few and one too many; both answer
  `SelectionError::RollupMoved { block: first }` rather than the refold's remedy, and the
  untouched pick still proposes.

`Op::Refold` requires `BlockStatus::restored`, so the fixture restores the block in an earlier
proposal — the same shape as `tests/lifecycle.rs`.

## Transport

- dirty-worktree tar `/tmp/work/acp-select-impl/edge-1.tar.gz`
  sha256 `8d02e95a6f499b15adf32f42e02f600796bba1a98e45fd0b750b464092062b7f`,
  verified identical at another container, node `<workdir>` and guest `<workdir>`
- extracted to a new guest directory `<workdir>/acp-edge-1`, `chown -R root:root`, `touch`ed,
  built with a fresh `target/`
- one command per shell call; `<copy-to-container>` keeps uid 1001, hence the `chown`

## Hashes

| file | as reviewed | final after review |
| --- | --- | --- |
| `src/selection.rs` | `587030f54c2ec4bb0d43bcaf568207b4cd3a9e39a1c4d2c30dfc1934ef4ce0c3` | `cbf2edb979f0a769ab94abcf30345cd81d08ffc434f33868fea8fb2929be6df6` |
| `tests/policy.rs` | `3cb5e4d3a3279a6073dac2e7fa575336ef916aefcc4a501c0282a108a515b098` | `919e8ccc135c8845fb7bac98e459fbe0630539c9cb4757086e344c27d9b3f22c` |
| `docs/advisory-selection.md` | `2899710acf3b1a372f56b11fa18548b28a9604642e607fe29ef5ce0eb662259b` | unchanged |
| tarball | `8d02e95a6f499b15adf32f42e02f600796bba1a98e45fd0b750b464092062b7f` | `ce76a2c8b482b826accfd0339ba9d7666d57730eb1a09735eab14004f1c663b5` |
| mutant (guard removed) | — | `05302d82037822a8a1200298c71fa84694be8d4685ac5af3e025cdf932fa5179` |

Logs: `2026-11-01-rollup-edge-full.log`,
`2026-11-01-rollup-edge-mutation-{a,b,c}.log`,
`2026-11-01-rollup-edge-review-full.log`,
`2026-11-01-rollup-edge-review-mutation.log`.

## What was not done

- No commit, push, branch or worktree operation. `HEAD` is still `af4557a`.
- No kernel change. `src/kernel.rs`, `src/kernel/fold.rs`, `src/tiers.rs` are byte-identical to
  `HEAD`.
- `rollup` still does not rank groups by budget, age or estimated release, and still plans one
  level per call — both are the previous slice's documented non-goals.
- A `u8::MAX` block is skipped by *selection*, but a caller who writes that rollup by hand can
  still commit it (`for_children_checked` is not the kernel's rule); this round does not add a
  kernel rule.
- `cargo clippy` was not run this round: it is not a gate here and the previous run named only
  pre-existing warnings in other targets.

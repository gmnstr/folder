# Test container evidence — the rollup slice (one level over blocks that already exist)

Date: 2026-11-01. Branch `feat/kernel-reversible-lifecycle`, base commit `0987f78`.
All Rust execution on the test container (`<in-container>`), `--offline --locked`, no local build.
Working tree left uncommitted: the parent commits.

## What was added

**`src/selection.rs`** — the rollup slice, additive to the advisory API:

- `RollupPolicy { max_children }` (default 2; a cap of one is a legitimate off switch).
- `Rollup { children, covered, tier }`.
- `Rollup::proposal(&kernel, &history, id, base_view, summary) -> Result<ProposalDef, SelectionError>`
  — re-checks every child (still present, still active, still in this epoch, still covering the
  stretch the rollup saw), requires the children to be adjacent in history order, recomputes the
  tier from the children with `tiers::for_children_checked`, routes the summary through
  `kernel::fold::summary_refusal`, and emits one
  `Op::Fold { sources: vec![], children, summary, tier }` with `Disposition::carry` for every
  message.
- `rollup(&kernel, &history, &RollupPolicy) -> Option<Rollup>` — one ordered pass over the live
  blocks, greedy adjacency grouping, one level per call.
- `SelectionError::{RollupTooSmall, RollupMoved, RollupNotContiguous, TierExhausted}`.
- The module doc's "Tiers" section now names the two jobs (span = selection, rollup = hierarchy)
  instead of saying hierarchy is not produced here.

**No kernel change.** No new dependency, no public API beyond the four items above, no tree
planner, and the window search is not reused: a rollup reads the accounting, not the projection.

## Why adjacency is the policy's rule and not the kernel's

Measured on the test container with a standalone probe at `0987f78` (scenario 3b, probe outside the repo):

```
3b children = BlockId(1) (m1..m2) and BlockId(2) (m5..m6), messages three and four loose
3b non-adjacent = Committed BlockId(3)
3b parent covers = [MsgId(1), MsgId(2), MsgId(5), MsgId(6)]
3b render slots = ["b3", "m3", "m4", "m7", "m8"]
```

The kernel accepts non-adjacent children, and the block it makes stands for a stretch that
contains material it does not cover. That shape is the one this layer refuses to produce, so
`rollup` only groups adjacent blocks and `Rollup::proposal` refuses a hand-built one
(`a_rollup_over_non_adjacent_blocks_is_refused`). The kernel behaviour itself is pinned
separately, as characterisation:
`the_kernel_still_accepts_a_rollup_the_policy_would_refuse`.

Adjacent children behave as `tests/lifecycle.rs::a_rollup_may_consume_blocks_without_new_material`
already documents: both children end
`BlockStatus::Retired(Retirement::Consumed(parent))` and the covered messages' `cover` moves up
to the parent, so `carry` for every message is the whole disposition list.

## Full suite (the test container)

Command (target dir reused from `review4` to respect ~4.7 GiB free on the guest):

```
<in-container> /bin/sh -c "cd <workdir>/acp-rollup && env \
  CARGO_TARGET_DIR=<workdir>/acp-select-impl/review4/target CARGO_HOME=<workdir>/.cargo \
  RUSTUP_HOME=<workdir>/.rustup PATH=<workdir>/.cargo/bin:$PATH cargo test --offline --locked"
```

`EXIT 0`, no `warning` lines: 92 lib, 0 fold-demo, 0 lifecycle-demo, 67 conformance, 51 durable,
2 durable_crash, 12 findings, 30 lifecycle, **37 policy**, 4 projection_cost, 29 slice,
1 tail_memory, 1 doc-test = **326 passed / 0 failed** (baseline at `0987f78` was 319; the seven
new tests are the policy delta). Log:
`2026-11-01-selection-rollup-full.log`.

## Discrimination: the tier guard

Mutation: both `tiers::for_children_checked(...)?` call sites replaced with the saturating
`tiers::for_children(...)`. `cargo test --test policy` →
`FAILED. 36 passed; 1 failed`, and the one failure is the tier test:

```
a_rollup_at_the_top_of_the_scale_is_refused
  assertion `left == right` failed: no level exists above u8::MAX, so nothing is picked
  left: Some(Rollup { children: [BlockId(1), BlockId(2)], covered: [...], tier: 255 })
  right: None
```

Only that test moves, which is the honest result: `for_children` and `for_children_checked`
agree everywhere except at the top of the scale. Log:
`2026-11-01-selection-rollup-tier-mutation.log`. The source was restored afterwards and
its sha256 re-checked (`04dc95c1…`).

## Hashes

| artefact | sha256 |
| --- | --- |
| `src/selection.rs` | `04dc95c19b3ca5373413bacbfc278988727ea5fbaa2f925e014bee1a6efa001d` |
| `tests/policy.rs` | `1e21a1098451d83bd5180e53ed2ac5af655bb9c3a627dbe7093bc8c98a3324d9` |
| mutation source (`for_children` in both call sites) | `7c2f9c494fe9ecc91d433d88cfe385eb82adab188f1c8027c2199489779a1f08` |
| base archive (`git archive … 0987f78`) | `5dfc46f6adb06d491a2f4763049156085d628ee1ffa6845b9a51b28be0246516` |
| full-suite log | `c7ed4e0bc58ab75e76fe51e38c6d60c6700f86487d6c8a01d1d7b5e57be69e4f` |
| mutation log | `78d254032b9c3a10e6e8b3b9ad3dd0025f7c580b6d32b00cce0c9ff5cc1681e5` |

## What was not done

- No commit, push, branch or worktree operation. `HEAD` stays `0987f78`.
- No kernel change: non-adjacent children remain acceptable to the kernel and the policy simply
  never proposes them.
- No tree planner and no multi-level planning in one call; deeper levels are the host calling
  `rollup` again after the commit.
- `rollup` groups by adjacency and cap only — it does not rank by budget, age or estimated
  release. Choosing among several candidate groups is left to the host.
- A rollup whose children become non-adjacent between `rollup` and `proposal` is refused by
  `proposal` (`RollupNotContiguous`), not re-planned.

The three edge cases found after this document — a cap below two meaning two different things, a
`u8::MAX` block aborting the scan behind it, and a refolded child passing every check — are fixed
and measured in `2026-11-01-rollup-edge-cases.md`. Where the two disagree, that one is
current.

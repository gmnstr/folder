# 2026-11-01 — the test container: selector summary-rule sharing and the window retry

Follow-up to `2026-11-01-selection-freshness.md`. Same base commit
`0f51792 phase3: advisory selection beyond the oldest contiguous prefix`, same working tree,
no commit, no push, no branch or worktree operation. Everything below was built and run on
**the test container only**; nothing was compiled or tested on the host or in the checkout.

The round after this one is `2026-11-01-selection-index.md`: the retry described here is
behaviourally unchanged, but it now asks a per-run index instead of re-reading the history for
every candidate window. Where the two disagree about cost, the index document is current.

## What changed this round

1. **One implementation of the summary rule.** `src/kernel/fold.rs` gains
   `pub(crate) enum SummaryRefusal { Empty, IsSourceText }` and
   `pub(crate) fn summary_refusal(summary: &str, joined: &str) -> Option<SummaryRefusal>`;
   `check_summary` maps that answer onto `RangeError::EmptySummary` /
   `RangeError::SummaryIsSourceText` exactly as before. `src/selection.rs` now asks
   `fold::summary_refusal` and maps it onto `SelectionError::EmptySummary` /
   `SelectionError::SummaryIsSourceText` instead of restating the comparison. `src/kernel.rs`
   changes only `mod fold;` → `pub(crate) mod fold;`.
2. **The retry searches windows, not just the two edges.** `run_candidate` in
   `src/selection.rs` now tries every contiguous window of the run, longest first and
   leftmost first within a length, starting at `min_covered` messages.
3. **A discriminating fixture** for the case the edge-only shrink could not reach:
   `tests/policy.rs::material_between_two_refusals_is_still_proposed`.
4. `docs/advisory-selection.md` records the retry shape, why a pin cannot sit inside a run,
   what the restored block actually does, and why the summary rule is shared while the other
   guards stay local.

The kernel remains the acceptance authority: no rule was removed from it, and the selector
still only decides *when* to ask it a question.

## Duplicate-validation audit

The selector carried exactly one rule the kernel already owned verbatim: the summary check
(empty after trimming, or equal to the joined source text). It is now implemented once, in
`kernel::fold::summary_refusal`, and both callers map its answer. That keeps the kernel
authoritative — `fold::check_summary` still produces the `RangeError` that `prepare` returns —
without a second copy of the comparison drifting.

The other selector guards were **not** collapsed into kernel calls, deliberately:

- group wholeness, accepted covers and the active-block extent are evaluated while *choosing*
  a span, and the retry loop needs a cheap local predicate for each candidate;
- calling into `prepare` to test a candidate would allocate views and proposals per attempt and
  would still need the answer in a shape the loop can branch on.

Those guards mirror kernel rules, and the mirroring is the point: an advisory selector that
proposes spans the kernel then refuses is worse than one that refuses them itself. The kernel
is still the only thing that can accept.

## Reproduced before the fix

Pre-fix source, same commit's `src/selection.rs` with the edge-only shrink, and the new fixture
(`/tmp/work/acp-select-impl/prefix-run-3.log`, copied here as
`2026-11-01-selection-window-repro.log`):

```
thread 'material_between_two_refusals_is_still_proposed' (422822) panicked at tests/policy.rs:357:40:
the material between the two refusals is foldable

test result: FAILED. 24 passed; 1 failed; 0 ignored
```

The fixture: eight messages, `GroupId(7)` over messages six and seven, a fold of messages one
and two (`BlockId(1)`) that is then `Op::Restore`d, so the block's text is back inline and no
accounting entry points at it, then `SelectionPolicy { keep_recent: 2, min_covered: 2 }`. Every
slot renders as a `RenderSlot::Message`, so one run reaches from message one to the cut group;
messages two through five are legal, but every prefix touches the restored block and every
suffix runs into the group. The edge-only shrink therefore proposed nothing.

Worth recording why the first version of this fixture did not reproduce: a *pinned* message
cannot sit inside a run at all. `RenderWalk::push` emits the message verbatim and then the
block's `Rendered::Summary` at the block's anchor, and a summary slot ends the run — so the
first fixture (`pinned_cover` over message one, group over six and seven) passed on the pre-fix
tree with `25 passed; 0 failed`. Only an inert active block — one left `Active` with no cover,
which is what `Op::Restore` produces — leaves a single run standing while refusing spans inside
it.

## The fix

```rust
let shortest = ctx.policy.min_covered.max(1);
for len in (shortest..=run.len()).rev() {
    for start in 0..=run.len() - len {
        if let Some(span) = candidate(ctx, &run[start..start + len]) {
            return Some(span);
        }
    }
}
None
```

Longest first keeps the previous preference for the whole run; leftmost first keeps the result
deterministic (`the_same_projection_selects_the_same_span`). No window is ever widened, and a
window that fails one rule is simply not returned — every retry still only drops messages.

## Verification

Full suite, final tree, the test container (`2026-11-01-selection-window-cargo-test.log`):

| target | passed |
| --- | --- |
| lib (`src/lib.rs`) | 92 |
| `acp-fold-demo`, `acp-lifecycle-demo` | 0, 0 |
| `conformance` | 67 |
| `durable` | 51 |
| `durable_crash` | 2 |
| `findings` | 12 |
| `lifecycle` | 30 |
| `policy` | 25 |
| `projection_cost` | 4 |
| `slice` | 29 |
| `tail_memory` | 1 |
| doc-tests | 1 |
| **total** | **314 passed, 0 failed, 0 warnings** |

Baseline at `0f51792` was 304; this round adds one policy test (25, was 24).

## Discrimination

Mutation run (`2026-11-01-selection-window-mutation.log`): `run_candidate` replaced by the
previous edge-only shrink, everything else untouched — `cargo test --test policy` gives
`test result: FAILED. 24 passed; 1 failed`, and the single failure is
`material_between_two_refusals_is_still_proposed` at `tests/policy.rs:357`. The fixture fails
exactly when the window search is removed.

Earlier round's mutations (kept here for the record): deleting the render-view revision change
plus the accounting comparison plus the retry gives `16 passed; 6 failed`; deleting only the
right-hand retry and truncating each `SourceMessage` to its first line gives `22 passed;
2 failed`, naming `a_group_cut_by_the_recent_tail_does_not_starve_the_prefix` and
`a_newline_inside_a_message_is_not_a_message_boundary`.

## Documentation accuracy

- **Partial overlap of a restored block** — still permitted and still left to the kernel, and
  the doc says so: `check_span_blocks` refuses only a block that lies *wholly* inside the span,
  so a span that clips a restored block is accepted. `material_between_two_refusals_is_still_proposed`
  now demonstrates that half as well (messages two through five overlap `BlockId(1)` in part
  and commit as `BlockId(2)`), alongside `a_restored_block_is_never_inside_the_proposed_span`
  for the refusal half.
- **Restating a pin as a pinned cover** — still deferred, and the doc now states the reason
  plainly: a message retained without any cover is indistinguishable from never-bound material,
  so the selector cannot tell the two apart, while restating it as a *pinned* cover would be a
  new kernel capability. No kernel change was made for it.
- **"A pin sits inside a run"** — corrected. The doc previously implied the retry exists to
  step over a pin inside a run; the retry exists because a refusal need not sit at an edge, and
  a pin is never the reason, since its block's summary slot already ends the run.

## Environment

`rustc 1.99.1 (58cf8f9c3 2026-10-13)`, `cargo 1.99.1 (5f94df478 2026-08-27)` on the test container, reached
as `ssh <lab-host>` → `<in-container>`. Source shipped as
`tar czf … --exclude=./target --exclude=./.git --exclude=./demo/codex-live`, then
`env -u CARGO_TARGET_DIR CARGO_HOME=<workdir>/.cargo RUSTUP_HOME=<workdir>/.rustup PATH=<workdir>/.cargo/bin:$PATH cargo test --offline --locked`.
The crate has no dependencies, so `--offline --locked` performs no network access. The logged
run is the final tree, shipped as
`/tmp/work/acp-select-impl/review-4.tar.gz` sha256
`15e5787d7fcb639728bd50a27fa3e76f15e7fa3ac8526e867731b833555d6b51`; the code-identical
predecessors `review-3.tar.gz` sha256
`f27e9c98120a61c52ae0e80f571dc4fc1b65b6cec3a8d446e87ecf10bf9e86f6` and `review-2.tar.gz`
sha256 `9aef7b8f9b82b873677b3e58a6cc189b7e377e6283d3496b41f1d3787ef40ce1` gave the same
314-passed result.

## Hashes

| file | sha256 |
| --- | --- |
| `src/selection.rs` | `8e88fb1065c87abc48de2ad0343429897057150dbf7efe3a0ad6486c8951a903` |
| `src/kernel.rs` | `61b6a62910849451ba147046d2028f210355ed991c1d29472e6fa05664e6a231` |
| `src/kernel/fold.rs` | `a32b57a71868cb406e518e6c0b8e982f50f901e95cb74e5f0bc37023d3698bfb` |
| `tests/policy.rs` | `825f3959ace14bd2f7bd506accb46234f3059148d84a5713276b739f16e139e1` |
| `docs/advisory-selection.md` | `36569d5a770c47851af4d6422b5b660eb33d2e70c29e20aa32065608a30b64ad` |
| `docs/evidence/2026-11-01-selection-window-repro.log` | `c9cce4b6cabe4d845d3edfeae27a4f017b175805a17c575026447b6859b4cd44` |
| `docs/evidence/2026-11-01-selection-window-cargo-test.log` | `9dcbd40a89ae92f12f39adb649767146cf266c446b4ce741f7c5b61fbb377668` |
| `docs/evidence/2026-11-01-selection-window-mutation.log` | `f0dc5224b5c6c85ea8639c28f08e413025c95f9a528a0e09706f019a3a01d24a` |

## What was not done

- No commit, push, branch, merge or worktree operation.
- Clippy and `fmt` were not re-run: neither is a gate here and the previous slice's clippy run
  named only pre-existing warnings in `tests/durable.rs`, `tests/conformance.rs` and
  `tests/lifecycle.rs`.
- Partial overlap of a restored block is still permitted (by the kernel and by the selector);
  refusing it would need a rule the kernel does not have.
- Restating a pinned cover remains deferred, as above.
- The window search is `O(n²)` candidate evaluations over one run; runs are bounded by
  `keep_recent`-trimmed slot counts and each candidate is a pure walk over history items, so no
  measurement was taken beyond the suite's timing.

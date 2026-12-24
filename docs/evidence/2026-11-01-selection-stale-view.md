# 2026-11-01 — the test container: a view issued before an omission

Follows `2026-11-01-selection-index.md`. All builds and tests ran on the test container only
(`<workdir>/acp-select-impl/review4`, reused in place, `/` at 4.8 G free). No commit, branch,
worktree or push was made; `HEAD` remains `0f51792`.

## The finding

A render view is a claim about a projection, and a projection can move while the history
revision stands still: a commit that omits a message leaves `history.rev()` alone. A view
issued before that commit still lists the omitted message. Selecting from it snapshots the
accounting *after* the omission — so every entry is already what it will be at `prepare`,
freshness reports `Fresh`, and the span includes material the kernel no longer renders.

That is not merely a bad proposal. It is one the kernel accepts:

```
accounting[MsgId(3)] == Accounted { retain: false, cover: Some(BlockId(1)), omit: None }
```

The omit left no cover, so `RangeError::OverlapsCommitted` does not fire; a plain `cover` over
dropped material is not an overlap, so `prepare` accepts a plan that stands the message again.

Recorded as observed kernel behaviour, not as a property worth preserving. The kernel's own
rules are what they are and this round changes none of them; what the observation establishes
is only that no layer below the selector refuses the resurrection, so the selector has to.
That characterisation lives in its own test,
`tests/policy.rs::the_kernel_still_accepts_a_plan_that_stands_an_omitted_message_again`, with
its own setup: it repeats the omission and then asks the kernel to accept a plan covering the
dropped message. `a_view_issued_before_an_omission_does_not_still_hold_it` is about the
selector only — it asks what the policy proposes and stops there — so it keeps passing whether
or not the kernel ever changes its mind about such a plan. The split is deliberate: a reader
should not have to work out whether a failing assertion is about the policy or about the
kernel, and a future kernel rule should change one test, not two.

## Reproduced before the fix

`tests/policy.rs::a_view_issued_before_an_omission_does_not_still_hold_it`, run against the
source as it stood before this round (log
`2026-11-01-selection-stale-view-repro.log`):

```
thread 'a_view_issued_before_an_omission_does_not_still_hold_it' panicked at tests/policy.rs:968:5:
assertion `left == right` failed: a message the kernel no longer renders is not material the
policy may stand again
  left: [MsgId(1), MsgId(2), MsgId(3), MsgId(4), MsgId(5), MsgId(6)]
 right: [MsgId(4), MsgId(5), MsgId(6)]
test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 28 filtered out
```

The test also pins the kernel's side of it: the plan that would fold messages one to six,
standing `MsgId(3)` again, is accepted by `prepare`/`accept`. The kernel cannot refuse it,
which is what makes the refusal the selector's job.

## The fix

One guard in `src/selection.rs::candidate`, next to the accepted-cover refusal and before any
window can be returned:

```rust
if span_of.iter().any(|m| matches!(ctx.state.accounting.get(&m.id), Some(a) if !a.retain && a.cover.is_none())) {
    return None;
}
```

A message the accounting says is dropped — not retained, not covered, omitted — is not
material, whatever the view still shows. The question is asked of the accounting, per message,
not of the view: it is the one source that is correct even when the projection the view
describes is stale.

The refusal is local, like every other: the window search then retries a shorter window, which
is what makes the surviving span start at message four.

## The independent-commit fixture

`an_independent_commit_leaves_the_selection_usable` used `commit_range`, which restates every
message outside the folded range as `retain`. Message one already carried `BlockId(1)`, so
"restating" it as retained silently dropped that block — a commit that did *not* leave the
selection's material alone, in a fixture whose whole point is that it does. It now builds the
dispositions itself: `cover` for the two messages it folds and `carry` for everything else,
with an assertion that pins what that buys —

```
accounting[MsgId(1)] == Accounted { retain: false, cover: Some(BlockId(1)), omit: None }
```

"the block that was already there is copied, not restated".

Correction worth recording: the first version of that fixture matched `m.seq.0` against
`6 | 7` (array indices) instead of `7 | 8` (order tokens), so it covered the wrong two
messages and left message eight carried. The kernel refused it with
`RangeError::NotContiguous { at: MsgId(8) }` — the span-coverage rule catching dispositions
that do not name what the range folds. Fixed, and the fixture is now a second, small check
that the kernel's own coverage rule still works.

## Docs

`docs/advisory-selection.md`:

- the binding records "the accepted disposition of every message in the span it proposes —
  not of every message in the binding";
- item 4 now bounds the unrelated-commit freedom: it is about commits that restate nothing
  the span covers, it applies to the window between `select` and `prepare` only, and a commit
  between `prepare` and `accept` is fenced by `StaleKernel`;
- a new paragraph states the view-versus-accounting rule and cites the new test.

## Verification

the test container, `cargo test --offline --locked`, log
`2026-11-01-selection-stale-view-full.log`:

| target | tests |
| --- | ---: |
| lib.rs | 92 |
| acp-fold-demo | 0 |
| acp-lifecycle-demo | 0 |
| conformance | 67 |
| durable | 51 |
| durable_crash | 2 |
| findings | 12 |
| lifecycle | 30 |
| policy | 29 |
| projection_cost | 4 |
| slice | 29 |
| tail_memory | 1 |
| doc-tests | 1 |
| **total** | **318 passed, 0 failed** |

No `^warning` lines. `HEAD` is `0f51792`, whose baseline is 304 tests; this round adds one
policy test.

After the delta-review wording pass (comments and assertion messages only — no code, no
kernel rule touched), the final tree was re-run on the same guest, log
`2026-11-01-selection-stale-view-characterisation.log`: 13 `test result:` lines, 318
tests passed, 0 failed, 0 `^warning` lines.

After the split (the kernel characterisation moved into its own test, the selector test left
alone, no code changed), the tree was run again, log
`2026-11-01-selection-stale-view-split.log`: 13 `test result:` lines, **319 passed, 0
failed, 0 `^warning` lines** — the extra test is the extracted characterisation, and `policy`
now reports 30. Both named tests ran in that same run: `a_view_issued_before_an_omission_does_not_still_hold_it ... ok`
and `the_kernel_still_accepts_a_plan_that_stands_an_omitted_message_again ... ok`.

## Hashes

| file | sha256 |
| --- | --- |
| `src/selection.rs` | `547736da60e08df2ff2d8482e1200293f329ab3cfe3643dbe9d7c41482b465b8` |
| `tests/policy.rs` (final, after the split) | `d0f1481de44d39ef4e4c541bc762e8ea6541ffbbf7ebd528c8d21581b60afde0` |
| `tests/policy.rs` (after the wording pass) | `cc0df7a4d720e2eff353522284729c05f7927c3608a995bb9d56f7a2f7e34f01` |
| `tests/policy.rs` (as first verified) | `80206c14530697a3b96b16316303c09c5349f4018e418647dd2bf8046d209264` |
| `docs/advisory-selection.md` (final, after the split) | `e6ffc5474b36e925155abc9c7353f24c156b48b220b7392b61fca90ece92c2ef` |
| `docs/advisory-selection.md` (as first verified) | `1e1d514ba49f405723d2b4873407724060b31e88684a2ac874653b7acb560449` |
| shipped tree archive (two files, first verification) | `d175a33aad643ce4f0f9fc222800000f825d337cb9a7f4ab104fadef567bbf26` |
| shipped tree archive (tests/policy.rs only, final) | `8e421cf339a2b5f2d133ed0d6724d2fa632146b749ffd4ef2875709b8e048d90` |
| shipped tree archive (tests/policy.rs only, after the split) | `2aa002504ced9379b9a71a85a0c77a1de5971d53bd6809766115632e4e57d80f` |
| log, split run | `714fcde0ec7ac4489d59f52a0c1db67762a554f0dfec28e331411a94e5228928` |

## What was not done

- No commit, branch, worktree or push. `HEAD` is still `0f51792`.
- Only the verified high finding was addressed. The pinned-cover restatement and the
  partial-overlap-of-a-restored-block rule are unchanged, deliberate, and documented.
- `cargo clippy` and `cargo fmt` were not re-run: neither is a gate in this repository and
  the previous slice's clippy output named only pre-existing warnings.
- The omission guard is O(len) per candidate window, inside a search that is already O(R²)
  windows; no measurement was taken because the change adds one pass over messages the
  window has just read.
- Independent delta review of this snapshot is still owed.

## Follow-on: the rollup slice

The next slice builds on this one: `docs/evidence/2026-11-01-selection-rollup.md` adds a
`rollup` policy that consumes existing blocks as explicit children, with the same split between
policy and kernel (the kernel accepts non-adjacent children; the policy refuses to propose them).

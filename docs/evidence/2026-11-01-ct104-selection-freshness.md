# CT 104 run — selection freshness, source structure, and the two starvation cases

Date: 2026-11-01. Host: CT 104 (reached through `pct exec 104` on the Proxmox lab host
`10.250.250.6`). Base revision `0f51792` (`phase3: advisory selection beyond the oldest
contiguous prefix`). Nothing was committed or pushed; the worktree is left dirty for review.

This document covers the work that follows `2026-11-01-ct104-advisory-selection.md`. Where the
two disagree, this one is current: the earlier file describes the behaviour of `0f51792`, and
its discrimination list names two tests that this round renamed and re-grounded
(`a_group_cut_by_the_recent_tail_is_not_proposed` → `…_does_not_starve_the_prefix`;
`the_committed_plan_cannot_be_accepted_twice` is now refused by the policy before the kernel
is asked, with the kernel's own rejection kept in the pin test).

The work that follows *this* document is in `2026-11-01-ct104-selection-window.md`: it shares
the summary rule with the kernel instead of restating it, replaces the edge-only retry with a
window search, and adds the fixture for material refused at both ends. Where the two disagree
about the retry, the window document is current.

## What was added

Four files, no kernel rule, no contract file, no new dependency:

- `src/selection.rs` — the module now records the *accounting* it planned from, not just the
  view and revision. `SelectedSpan::accounted` holds the `Accounted` value of every covered
  message at planning time; `Selection::staleness` reports `MaterialMoved { msg, planned,
  found }` for the first message whose accepted disposition changed; `Selection::proposal`
  runs that check as its first statement and refuses with `SelectionError::Stale(..)`, so a
  host cannot reach a plan without it. A refused candidate is retried shorter — one message
  at a time from either end, head first — so a pin at the head of a run and a group that
  crosses the recent tail both stop at the refusal instead of swallowing the unfoldable.
  **That retry description is this document's, and it is superseded:** the retry is now a
  search over every contiguous window of the run, longest first and leftmost first within a
  length, as described in `2026-11-01-ct104-selection-window.md`. The reasoning above still
  holds; the direction it says the retry takes does not.
  `SelectedSpan::sources` carries one `SourceMessage { msg, seq, group, content }` per
  covered message; `source_text` remains exactly the newline join the kernel compares a
  summary against, and is documented as *not* a boundary record.
- `src/kernel.rs` — two lines of behaviour. `issue_render_view` stamps the revision it
  rendered (`history.rev()`) instead of the revision the kernel last accepted, and `accepted`
  became `pub(crate)` so the selection module reads one definition of "what is accepted for
  this message now" instead of re-deriving it.
- `tests/policy.rs` — 15 → 24 tests: the four reproductions below (converted to invariants),
  the carry test that a newer commit's omission reason survives a fold outside it, the
  independent-commit test the documentation already cited, and the two source-structure tests.
- `docs/advisory-selection.md` — the binding section, the retry rule and the structured-source
  paragraph.

`src/policy.rs` and `next_fold` are untouched; `src/lib.rs` is unchanged.

## Reproduced before the change

Each case ran on CT 104 against the **unmodified** `0f51792` tree, and each was recorded as a
green reproduction *before* any source edit — the assertions below are what the old code did.

| case | what was observed on the old code |
| --- | --- |
| omission inside the span | an independent commit omits `MsgId(3)` with `OmitReason::PolicyBudget`; it accepts and the projection stops showing message 3, yet `staleness` is `Fresh` and the fold's plan is **accepted**, leaving `accounting[MsgId(3)] == { retain: false, cover: Some(BlockId(1)), omit: None }` — the fold resurrects dropped material |
| pin inside the span | an independent commit pins `MsgId(3)`; `staleness` is `Fresh` and the plan is only refused by the kernel at `prepare`, as `RangeError::UnnamedBlockInSpan { block: BlockId(1) }` — not `OverlapsCommitted`, because the block lies inside the span |
| pin at the head of a run | a pin on `MsgId(2)` makes the whole run `[m2, m3, m4]` unusable, so `select` proposes nothing, although `commit_range(2, 2, 3, …)` afterwards commits `BlockId(2)` from messages 3 and 4 |
| render-view revision | after appending message 9 to an 8-message history, `issue_render_view` renders nine slots but names `HistoryRev(8)`, so `select` refuses the fresh view as `StaleRevision` |

The first three were recorded through `tests/policy.rs` on the unmodified tree (19 policy tests,
3 of them the new reproductions, all consistent with the defects); the fourth failed with
`left: HistoryRev(8)`, `right: HistoryRev(9)`.

## Results

| target | passed | failed |
| --- | --- | --- |
| `src/lib.rs` (unit) | 92 | 0 |
| `src/bin/acp-fold-demo.rs` | 0 | 0 |
| `src/bin/acp-lifecycle-demo.rs` | 0 | 0 |
| `tests/conformance.rs` | 67 | 0 |
| `tests/durable.rs` | 51 | 0 |
| `tests/durable_crash.rs` | 2 | 0 |
| `tests/findings.rs` | 12 | 0 |
| `tests/lifecycle.rs` | 30 | 0 |
| `tests/policy.rs` | 24 | 0 |
| `tests/projection_cost.rs` | 4 | 0 |
| `tests/slice.rs` | 29 | 0 |
| `tests/tail_memory.rs` | 1 | 0 |
| doc-tests | 1 | 0 |
| **total** | **313** | **0** |

Zero warnings from `cargo test`. The `0f51792` baseline on the same host was 304 (measured
independently before this work); the difference is the nine added policy tests and nothing
else — every pre-existing target is unchanged, which is the evidence that the change did not
disturb the kernel.

## Discrimination

Two mutation runs on CT 104, each a copy of the verified tree with source edits, to show the
new tests fail for the reason they claim and for no other:

1. Three mutations — restore `history_rev: self.state.history_rev`, replace `run_candidate`
   with `candidate`, and disable the accounting comparison — gave `16 passed; 6 failed`, naming
   exactly the four reproductions plus the restored-block test and the replay test.
2. Two mutations — drop the prefix branch of the retry, and take only the first line of each
   message as its structured content — gave `22 passed; 2 failed`, naming exactly
   `a_group_cut_by_the_recent_tail_does_not_starve_the_prefix` and
   `a_newline_inside_a_message_is_not_a_message_boundary`; every other policy test stayed
   green, so the source-structure assertions are not satisfied by a coincidence of content.

The negative cases keep running through the kernel's own rejections where the kernel has one:
`the_kernel_names_a_group_cut_at_the_head` (`RangeError::BoundarySplitsGroup`), the pin test
keeps the kernel's `UnnamedBlockInSpan` for a hand-built span, and `a_render_view_is_not_a_base_view`
(`Defect::UnknownBaseView`).

## Environment

```
tar czf /tmp/work/acp-select-impl/sources-3.tar.gz --exclude=./target --exclude=./.git \
    --exclude=./demo/codex-live -C /mnt/vault/workspaces/acp-rust .
# sha256 400390a48bff7625e336ba07e2eda4ef78826e0fdb4f1d1226a435662d1fa426
scp -i <proxmox key> …/sources-3.tar.gz root@10.250.250.6:/root/
ssh root@10.250.250.6 'pct push 104 /root/sources-3.tar.gz /root/sources-3.tar.gz'
ssh root@10.250.250.6 'pct exec 104 -- tar xzf /root/sources-3.tar.gz -C /root/acp-select-impl/sources3'
ssh root@10.250.250.6 'pct exec 104 -- /bin/sh -c "cd /root/acp-select-impl/sources3 && \
    env -u CARGO_TARGET_DIR CARGO_HOME=/root/.cargo RUSTUP_HOME=/root/.rustup \
    PATH=/root/.cargo/bin:$PATH cargo test --offline --locked"'
```

`rustc 1.99.1 (58cf8f9c3 2026-10-13)`, `cargo 1.99.1 (5f94df478 2026-08-27)`. The crate has no
dependencies, so `--offline --locked` performs no network access. Nothing was built or tested
on any other host.

## Hashes (worktree, after the run)

| file | sha256 |
| --- | --- |
| `src/selection.rs` | `ccd5db1278d216cf8b97317fd90e20372482d4cb015162989fbb3d2c84f0d79a` |
| `src/kernel.rs` | `52f40c820d20aece87546bce26c2c38abfe31ae629987c739bf9d2733efb4b8e` |
| `tests/policy.rs` | `89c7d107aff4f201972df3e46c113b4457492b6acca5cb70ebbd2189edfcc7e2` |
| `docs/advisory-selection.md` | `3434fec210688c7e6c24e5ecc2287cfe4aaccb9a0dc02782f4ae4c51844d4780` |
| `docs/evidence/2026-11-01-ct104-advisory-selection.md` | `ff361e1b0342b848f97f66b7374bdf8e7622fac69c7be7a127c605b07b74075a` |
| `docs/evidence/2026-11-01-ct104-selection-freshness.md` | this file (hashed after the run; the run above is the one reported) |

`git diff --stat` for the tracked files: 5 files, 707 insertions(+), 77 deletions(-), plus the
new evidence file (untracked).

## What was not done

- No commit, no push, no branch, no worktree operation.
- `cargo clippy` and `cargo fmt --check` were not re-run this round; the repository treats
  neither as a gate, and the previous slice's clippy run named only pre-existing warnings. The
  new code stays inside the surrounding style.
- Partial overlap of a restored (active but inert) block is still left to the kernel: the
  selector refuses a span that contains such a block wholly, and a span that overlaps only
  part of one is accepted by `check_span_blocks`. Documented, not changed.
- Restating a pinned message as a *pinned* cover remains deferred; the policy refuses the span
  and retries past it instead.

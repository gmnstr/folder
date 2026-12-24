# Test container — discovery disclosure guard (`BehindSummary` on a block the projection no longer shows)

Date: 2026-11-01
Base commit: `50c44d8` (worktree uncommitted: `M src/lib.rs`, plus untracked
`docs/discovery-contract.md`, `docs/evidence/*`, `src/discovery.rs`)
Trigger: review finding — "`BehindSummary(active block)` may disclose a block the
current render plan does not display, including restored blocks; `docs/discovery-contract.md`
§2 requires the block to be active **and currently disclosed**."

## Environment

the test container (`<in-container>`, reached through `<lab-host>`, no vault mount).
Work root: `<workdir>/acp-discovery-1/acp-rust` (extracted from
`<workdir>/acp-discovery-1.tar.gz`, sha256 `88aa45796ace3c2949a1bb87c071363df50bb3626f0922b6c5b918b2272a8a6c`,
365 files, `target/` and `.git/` excluded).

Every command ran as:

```
<in-container> sh -c "cd <workdir>/acp-discovery-1/acp-rust && \
  env PATH=<workdir>/.cargo/bin:/usr/bin:/bin CARGO_HOME=<workdir>/.cargo \
      RUSTUP_HOME=<workdir>/.rustup cargo test --offline --locked"
```

rustc/cargo 1.99.1, `--offline --locked` (the crate has no dependencies).

## Finding

Restored blocks are **not** the gap. The renderer never reads `Block::restored`
(`grep -n restored src/kernel/fold.rs` → no match); `RenderWalk::push`
(`src/kernel/fold.rs:429-447`) and `Kernel::render_summary` (`fold.rs:381-403`)
build the summary slot from `state.accounting` alone, and
`tests/lifecycle.rs:169-190` asserts `text(&host, &h) == before_text` across a
restore. Restoration is an eligibility flag for `Op::Refold`
(`resolve_refold`, `src/kernel.rs:1353`), not a projection change.

The reachable gap is an **active block whose coverage was withdrawn**. An explicit
`Disposition::retain` on a covered message records `Accounted { retain: true,
cover: None }`; the block is left `BlockStatus::Active` and the projection prints
the message verbatim, so no summary slot stands for the block.
`Kernel::check_accounting_state` (`src/kernel.rs:1616-1657`) accepts this state
explicitly — "a block that no disposition covers any more is inert rather than
contradictory" — and `Defect::UncoveredBlock` applies only to *pending* blocks in
a proposal (`kernel.rs:1506-1511`), never to accepted state.

Before the fix, `search(Scope::BehindSummary(block))` checked only
`state.blocks.get(block)` and `BlockStatus::Retired`, so it answered from
`retrieval::block(.., OneTierUp)` for a block the projection did not show,
contradicting `docs/discovery-contract.md:27-28` ("only while that block is active
and currently disclosed").

## Change

- `src/discovery.rs`
  - `Error::NotDisclosed { block }` — accepted block, not part of the current
    projection.
  - `Disclosure::Hidden` — the "not shown at all" case for freshness.
  - `search` renders once right after `Kernel::check_binding` and the
    `BehindSummary` arm refuses with `Error::NotDisclosed` unless the render output
    contains a `Rendered::Summary` for that block (`shows_summary`).
  - `recheck`'s block arm returns `Freshness::DisclosedDifferently(Disclosure::Hidden)`
    when the block is no longer a summary slot, instead of comparing the text and
    answering `Fresh`.
  - Tests: `a_block_the_projection_no_longer_shows_discloses_nothing` (fold a pair,
    withdraw both covers with `Disposition::retain` in a disposition-only commit,
    assert the block is still `Active`, that `Visible` prints the text verbatim, that
    `BehindSummary` fails `NotDisclosed`, and that the earlier `Source` hit rechecks
    to `DisclosedDifferently(Hidden)`), and
    `restoring_a_block_leaves_it_disclosable_behind_its_summary` (the reviewer's
    hypothesis, answered negatively with the flag asserted).
- `docs/discovery-contract.md` — D3 records that naming a block is necessary but not
  sufficient; §4 adds `Disclosure::Hidden`; §7 adds `Error::NotDisclosed`.

No identity, scope, or host-facing change: no view is minted, nothing is accepted,
`Address` still has no view field.

## Results

Tested hashes (`sha256sum`, guest and vault agree):

| file | sha256 |
| --- | --- |
| `src/discovery.rs` | `fcd8de14b868ca30e788d64507d7ddf6414f557dd3c89a2045a0df8ca0b3e5b0` |
| `docs/discovery-contract.md` | `cf1fc3ec17de0241ae80cb671bb9fd3106cd149e1388f8af9bb82b23eb8d8cbe` |
| `src/lib.rs` | `ecbbfe0b3f91f57ad3724a6669cf24e01d1bcbb284a367279916fa042327c59b` |

Final run, `<workdir>/acp-discovery-6.log`: exit 0, `grep -c warning` → 0.

| target | passed | failed |
| --- | --- | --- |
| lib (`src/lib.rs`, incl. 26 discovery tests) | 64 | 0 |
| conformance | 67 | 0 |
| durable | 50 | 0 |
| durable_crash | 2 | 0 |
| findings | 12 | 0 |
| lifecycle | 30 | 0 |
| projection_cost | 4 | 0 |
| slice | 29 | 0 |
| tail_memory | 1 | 0 |
| doctests | 1 | 0 |
| bin targets (2) | 0 | 0 |
| **total** | **260** | **0** |

## Discrimination mutants (guest-only edits, each reverted)

| mutant | change | result |
| --- | --- | --- |
| M-d | removed the `if !shows_summary(&rendered, block)` refusal in `search` | `a_block_the_projection_no_longer_shows_discloses_nothing` fails; the mutant answered `Hits { found: [Found { status: Source, target: Block { id: BlockId(1) .. }, text: "alpha request\nbeta answer" .. }] }` — the disclosure the finding described |
| M-e | removed the `shown`/`Disclosure::Hidden` guard in `recheck` | same test fails at `assert_eq!(recheck(..), DisclosedDifferently(Hidden))` with `left: Fresh` |

## Not proved / limits

- The guard proves *disclosure alignment*, not history truth: `BehindSummary`
  still reads the block's recorded `sources` (`retrieval::block`), which are the
  bytes recorded when the block was accepted, not a re-read of the history.
- `Visible` scopes remain unchanged in this round; no new scope was added.
- `Scope::Retired` stays deferred (`Error::Unsupported`).
- `cargo fmt --check` is already dirty upstream (`examples/store_scale.rs`), so
  formatting was not enforced; slop-gate and blind review are not part of this
  round. Nothing was committed or pushed.

# Test container evidence — discovery `recheck` verdicts (review round 5)

Date: 2026-11-01
Host: the test container, reached only through
`ssh -i …/<ssh-key> <lab-host> '<in-container> …'`.
Toolchain: rustc/cargo 1.99.1, `PATH=<workdir>/.cargo/bin:/usr/bin:/bin`,
`CARGO_HOME=<workdir>/.cargo`, `RUSTUP_HOME=<workdir>/.rustup`.
Work root inside the guest: `<workdir>/acp-discovery-1/acp-rust` (transferred copy of
`<repo>`, excluding `target/` and `.git/`).
No build was run on the vault host.

## Findings reviewed

A fresh independent review raised two items in `src/discovery.rs`.

1. **Medium — `recheck` collapsed render failures into a disclosure claim.**
   The block arm read
   `kernel.render(history).map(|rendered| shows_summary(&rendered, id)).unwrap_or(false)`,
   so *any* `ProjectionError` became `DisclosedDifferently(Hidden)`.
2. **Low — `block_found` mapped a failing anchor lookup to `Error::Unknown`.**
   `kernel.block_anchor(id).ok_or(Error::Unknown { block })` names a missing block
   for a block that may exist.

## Reachability under the contracts

**Item 1 is reachable.** `recheck` fences epoch mismatch first, so the reachable
path needs a hit whose `address.epoch` already equals `history.epoch()` while the
kernel's accepted projection still describes another epoch. `Kernel::render`
(src/kernel/fold.rs:313-320) fails exactly there with
`ProjectionError::StaleEpoch { expected, found }`. The old code then answered
`Hidden` — asserting that the projection no longer shows the block, a fact the
kernel had never established. The other render failures (`Unaccounted`,
`DuplicateBlockPosition`, `DanglingCover`) collapsed the same way.

**Item 2 is not reachable, but the shape was wrong.** `Kernel::block_anchor`
(src/kernel.rs:1580-1584) is `self.block_span(id).map(|(first, _)| first)` over
the block's transitive sources; it returns `Some(..)` for every block in accepted
state, including a coverless-but-active block that the earlier M-d run printed as
`anchor: Seq(1)`. So no state made the `ok_or` fire — but keeping a
`Result`-shaped lookup that can only fail by naming an existing block as unknown
was a latent mis-report, so it was removed structurally rather than reworded.

Related evidence found while fixing item 2: `Kernel::render_summary`
(src/kernel/fold.rs:381) sets a summary slot's token from
`self.block_anchor(block)`, i.e. the block's **first transitive source**, not the
position where the summary is printed and not the earliest remaining cover. A
first draft of the anchor fix assumed withdrawal moved the token; the test
`a_summary_hit_follows_its_coverage_when_one_cover_is_withdrawn` failed on the test container
(`<workdir>/acp-discovery-8-lib.log`, exit 101) with
`left: Seq(1) / right: Seq(2)`, which corrected both the code comment and the
contract text.

## Changes

`src/discovery.rs`

- `Freshness::Unverifiable(ProjectionError)` added after
  `Invalidated(Invalidation)`: "The hit cannot be judged against this pair: the
  accepted projection does not render, so neither 'shown' nor 'hidden' is
  established. A render failure is not evidence about disclosure."
- `recheck` block arm now renders once, returns `Unverifiable(error)` on failure,
  returns `DisclosedDifferently(Disclosure::Hidden)` only from a projection that
  did render and has no summary slot for the block, then compares the hit's anchor
  against the token that projection emitted.
- `shows_summary` (bool) replaced by `summary_slot(rendered, block) -> Option<Seq>`
  so the emitted token is reused rather than discarded.
- `block_found(kernel, block, anchor: Seq, scope, status, text) -> Found` — no
  `Result`, no second anchor lookup; callers pass `Rendered::Summary::first_seq`.
- Tests added: `a_projection_that_cannot_be_rendered_is_not_reported_as_hidden`,
  `a_summary_hit_quotes_the_anchor_the_projection_shows`,
  `a_summary_hit_keeps_its_anchor_when_one_cover_is_withdrawn`.

`docs/discovery-contract.md`

- §4 freshness: `Unverifiable` row, `DisclosedDifferently` covers `Hidden` and
  `Omitted`; the `MaterialChanged` row states the anchor is the token the
  projection emits, derived from the block's first transitive source, and that
  withdrawing one cover does not move it.
- §5 identity: a hit quotes the emitted token; a block the projection does not
  show is `Error::NotDisclosed { block }`, never `Error::Unknown`.

## Tested artefacts

| file | sha256 |
| --- | --- |
| `src/discovery.rs` | `e2adb4c3de78c29f00b01914ed30c0f52f9c51dde60c1fe38fc97a17fe3a4c3d` |
| `docs/discovery-contract.md` | `e9e41461a6866ef03b4f1cc3220d65e0adb4f95b0283d1528c13bf47b99a088c` |
| `src/lib.rs` | `ecbbfe0b3f91f57ad3724a6669cf24e01d1bcbb284a367279916fa042327c59b` |
| `src/kernel/fold.rs` | `25ce607b67f11297b02050a8cc41134f1070f131ad9d66ee023a412dad7ed31a` |

Guest hashes for `src/discovery.rs`, `docs/discovery-contract.md` and
`src/kernel/fold.rs` matched these values after transfer.

## Verification

`cargo test --offline --locked` → exit 0, zero warnings, **263 runs, 0 failed**.

| target | passed |
| --- | --- |
| `src/lib.rs` (unit, includes the discovery module's tests) | 67 |
| `src/bin/acp-fold-demo.rs` | 0 |
| `src/bin/acp-lifecycle-demo.rs` | 0 |
| `tests/conformance.rs` | 67 |
| `tests/durable.rs` | 50 |
| `tests/durable_crash.rs` | 2 |
| `tests/findings.rs` | 12 |
| `tests/lifecycle.rs` | 30 |
| `tests/projection_cost.rs` | 4 |
| `tests/slice.rs` | 29 |
| `tests/tail_memory.rs` | 1 |
| doc-tests | 1 |

Logs: `<workdir>/acp-discovery-9.log` (full suite, green), `<workdir>/acp-discovery-10.log`
(full suite after the mutants were reverted, green). Regression run at
`<workdir>/acp-discovery-8-lib.log` is the failed first draft described above.

## Discrimination mutants

| mutant | edit | result |
| --- | --- | --- |
| M-f | `Err(error) => return Freshness::Unverifiable(error),` → `Err(_) => Vec::new(),` (src/discovery.rs:371) | `--lib discovery`: 29 passed, 1 failed — `a_projection_that_cannot_be_rendered_is_not_reported_as_hidden` with `left: DisclosedDifferently(Hidden)`, `right: Unverifiable(StaleEpoch { expected: Epoch(1), found: Epoch(2) })` |
| M-g | src/kernel/fold.rs:381 `first_seq` derived from `plan.get(&block).map(|p| p.at)` before the anchor | `--lib`: 66 passed, 1 failed — `a_summary_hit_keeps_its_anchor_when_one_cover_is_withdrawn` |

Both mutants were reverted; the guest tree was restored from `/tmp/discovery-r5.rs`
and `/tmp/fold-r5.rs` and re-verified green.

## Not established

- No mutant proves that a *host-supplied* history can move a block's anchor; the
  anchor comparison remains a fail-closed guard for that boundary, matching
  `Kernel::validate_block_ref`'s `AnchorMoved`.
- The `Unverifiable` verdict is demonstrated only for `StaleEpoch`; other
  `ProjectionError` variants share the path but are not constructed by a test.
- No index, ranking, embedding or host/provider integration is added; discovery
  remains a pure read over accepted state plus history.
- `cargo fmt --check` is still dirty upstream (`examples/store_scale.rs`), and
  slop-gate was not run for this round.
- No blind review of this round's diff has been performed; nothing is committed.

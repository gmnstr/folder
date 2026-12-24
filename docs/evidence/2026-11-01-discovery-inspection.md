# Test container evidence — block inspection slice (Phase 2)

Date: 2026-11-01
Base commit: `da4a09c Add read-only context discovery slice (Phase 2)` on
`feat/kernel-reversible-lifecycle`

This run adds `discovery::inspect` — a read-only inspection of one accepted block's
structural status — to the discovery slice. Nothing was committed; the worktree is
left dirty for parent review.

## Environment

- Build/test host: the test container reached from the lab host,
  `ssh -o UpdateHostKeys=no -i <ssh-key> <lab-host>`
  then `<in-container> sh -c "…"`.
- Toolchain on the guest: `PATH=<workdir>/.cargo/bin:/usr/bin:/bin`,
  `CARGO_HOME=<workdir>/.cargo`, `RUSTUP_HOME=<workdir>/.rustup`; `rustc`/`cargo` 1.99.1.
- The guest has no vault mount. The worktree was staged as
  `/tmp/work/acp-inspect-1.tar.gz` (`./target` and `./.git` excluded, 366 entries),
  sha256 `cb5be36038adb7a2dd009bece05a5d5208fe35d3733de1a6d619595478aa5e38`,
  copied to the node with `scp` and into the container with `<copy-to-container>`, then
  extracted to `<workdir>/acp-inspect-1`.
- No vault-host Rust toolchain was used. Guest disk: 40 GiB, 3.4 GiB free at start.

## Command

```
cd <workdir>/acp-inspect-1
env PATH=<workdir>/.cargo/bin:/usr/bin:/bin \
    CARGO_HOME=<workdir>/.cargo RUSTUP_HOME=<workdir>/.rustup \
    cargo test --offline --locked
```

Logs: `<workdir>/acp-inspect-1.log` (first run) and `<workdir>/acp-inspect-2.log` (after the
mutants below were reverted). `--offline --locked` resolves because the crate has no
dependencies.

## Tested artefacts

Hashes are identical in the vault worktree and in the guest tree
(`sha256sum` on both sides).

| Artefact | sha256 |
| --- | --- |
| `src/discovery.rs` | `09ebf6c39cedb98cf3e3897eae2840480471e0bc4652a4fa5939215d79f6d038` |
| `docs/discovery-contract.md` | `a2aef52f028dd4d2bd5236460784dde59f715742e9b898c886bbb8a1d8c2bc6b` |
| `src/lib.rs` | `ecbbfe0b3f91f57ad3724a6669cf24e01d1bcbb284a367279916fa042327c59b` |
| `src/kernel/fold.rs` | `25ce607b67f11297b02050a8cc41134f1070f131ad9d66ee023a412dad7ed31a` |

## Results

`exit=0`, zero compiler warnings, **278 tests passed, 0 failed**, 12 targets:

| Target | Passed | Failed |
| --- | --- | --- |
| `src/lib.rs` (includes 46 `discovery::tests`) | 83 | 0 |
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
| doc-tests | 1 | 0 |

The previous run of the committed slice (`docs/evidence/2026-11-01-discovery-hit-authority.md`)
reported 269 runs; this run adds the 10 inspection tests and the three §8 acceptance
rows, and changes no existing test.

## Discrimination mutants

Each mutant was applied to the guest copy only, run with
`cargo test --offline --locked --lib discovery`, and reverted by re-pushing the vault
copy of `src/discovery.rs` (guest hash re-verified afterwards).

| Mutant | Change | Killed by |
| --- | --- | --- |
| M-l | `let hit = shown.map(…)` → `let hit = Some(anchor).map(…)`, so a hidden block carries its summary anyway | `a_block_the_projection_does_not_show_is_inspected_without_its_summary` — `left: Shown / right: Hidden` (44 passed, 1 failed) |
| M-m | `kernel.check_binding(history).map_err(Error::Unbound)?;` deleted from `inspect` | `inspection_refuses_a_history_that_does_not_bind` — expected `Err(Unbound(PrefixDiverged { at: 0 }))` (44 passed, 1 failed) |
| M-n | the `BlockStatus::Retired` early return deleted, so a retired block reports its structure instead of a verdict | `a_retired_block_is_reported_as_a_retirement_not_as_material` (`Ok(Inspection { disclosure: Hidden, tier: 1, covers: [MsgId(1), MsgId(2)], hit: None … })` vs `Err(Unavailable { block: BlockId(1), retirement: Unfolded })`) and `a_consumed_child_reports_its_parent_as_its_retirement` (43 passed, 2 failed) |

After the revert, the full suite re-ran on the restored file: `exit=0`, 0 warnings,
279 passed / 0 failed (the counts in **Results** above are from that restored run;
the first pass reported 278 because the review remediation added one inspection
test, see **Review remediation**).

## Review remediation

A targeted review raised three findings against the first version of §7 and the
code behind it. All three were remediated, docs first:

| # | Finding | Resolution |
| --- | --- | --- |
| 1 | `depths` was `[OneTierUp, Full]` even for a `Hidden` block, while `Scope::BehindSummary` refuses a hidden block with `Error::NotDisclosed` | `depths` now describes what the *current projection* makes available: `[OneTierUp, Full]` when `Shown`, empty when `Hidden` — naming a depth for a hidden block would advertise a read the disclosure rules refuse (§7, D9) |
| 2 | `inspect` fell back to `Seq(0)` when a block had no anchor, silently inventing a token §7 promised would be "the number `Kernel::block_ref` would report" | the fallback is gone: `shown.or_else(|| kernel.block_anchor(block))` or `Error::Unanchored { block }`, documented as an invariant break (`Defect::EmptySources` and `State::check_recoverable` make it unreachable for accepted state) |
| 3 | the hidden inspection test pinned neither depths, anchor nor tier, and the shown test asserted only `hit.address == inspection.address` | both tests now assert explicit values (`anchor: Seq(1)`, `summary_version: 0`, `tier: 1`, `depths`), and a new test pins the anchor across the shown→hidden transition |

Artefacts of this run (vault == guest, verified by `sha256sum` on both sides):

| Artefact | sha256 |
| --- | --- |
| `src/discovery.rs` | `4aaafc93751b720ce0014ce2464415c015f4e57ab480d571a6582d45935f2252` |
| `docs/discovery-contract.md` | `ce48d67365623accc0c79b489ba0108423ed01286df8b06849e41d6b4574433d` |
| `src/lib.rs` | `ecbbfe0b3f91f57ad3724a6669cf24e01d1bcbb284a367279916fa042327c59b` |
| `src/kernel/fold.rs` | `25ce607b67f11297b02050a8cc41134f1070f131ad9d66ee023a412dad7ed31a` |

Staging tarball `/tmp/work/acp-inspect-2.tar.gz`
`cdd0885db7de04e8bc34c85a94a8719f8170bd222b8972a067eb42e9266c75ae`, extracted into
guest `<workdir>/acp-inspect-2`; run log `<workdir>/acp-inspect-3.log` (first pass) and
`<workdir>/acp-inspect-4.log` (after every mutant was reverted), both `exit=0` with zero
warnings.

Mutants for the two new fences, each applied to the guest copy only and reverted from
the vault file:

| Mutant | Change | Killed by |
| --- | --- | --- |
| M-o | `depths` made unconditional again (`vec![OneTierUp, Full]` for a hidden block) | `a_block_the_projection_does_not_show_is_inspected_without_its_summary` — "no depth is reachable for a block the search path refuses" (45 passed, 1 failed) |
| M-q | the anchor lookup dropped: `let anchor = shown.unwrap_or(Seq(0));` | `a_block_the_projection_does_not_show_is_inspected_without_its_summary` and `an_inspection_keeps_the_anchor_when_the_projection_stops_showing_the_block` (44 passed, 2 failed) |
| M-r | the fallback reads the block's **last** recorded source instead of its first (`named.sources.last().map(|item| item.seq)`) | the same two tests (44 passed, 2 failed) |
| M-p | the pre-review shape restored, `shown.unwrap_or_else(|| kernel.block_anchor(block).unwrap_or(Seq(0)))` | **survived** (46 passed): the inner `Seq(0)` is unreachable while the outer lookup succeeds, so it was dead code that could only misreport if the invariant broke — the reason it was removed instead of kept as a fallback, and the reason `Error::Unanchored` names the case instead of defaulting |

## What this run does not establish

- No ranking, scoring, index or embedding search: `inspect` names one block and reads
  accepted structure only.
- Historical/retired material stays unsupported: a retired block yields
  `Error::Unavailable { block, retirement }`, never its recorded sources or summary.
- `Depth::Full` is reported in `depths` only for a block the projection currently
  shows, and is never performed by inspection; `retrieval::block` remains the only
  route to it, and it refuses retired blocks.
- Parent relations are not synthesized: the kernel records children on the parent and
  the child's terminal `Retirement::Consumed(parent)`; there is no `parents` field.
- `cargo fmt -- --check` is not clean in this repository before this change
  (`examples/store_scale.rs`), so formatting was not enforced here.
- `slop-gate` was not run for this slice; no blind review was performed.
- Nothing was committed or pushed.

# Test container evidence — discovery `recheck` binding fence, capability test, `depths` doc

Date: 2026-11-01
Scope: a targeted review of `src/discovery.rs` (F1: `recheck` freshness for block
and behind-summary hits; F2: the capability test and the `Provenance.depths` doc).
No commit, no push.

## Environment

- Guest: the test container (via `<in-container>` on `<lab-host>`); the guest has no
  vault mount, so files are staged with `scp` and `<copy-to-container>`.
- Work root: `<workdir>/acp-discovery-1/acp-rust` (staged from the vault worktree
  snapshot `88aa45796ace3c2949a1bb87c071363df50bb3626f0922b6c5b918b2272a8a6c`,
  365 entries, `target/` and `.git/` excluded).
- Toolchain: `PATH=<workdir>/.cargo/bin:/usr/bin:/bin`, `CARGO_HOME=<workdir>/.cargo`,
  `RUSTUP_HOME=<workdir>/.rustup`, `cargo/rustc 1.99.1`.
- Command: `cargo test --offline --locked` (the crate has no dependencies).

## Findings under review

`recheck` treated the two kinds of hit as if they read the same material:

- A **message** hit compares `hit.text` against `history.get(id).content`, so host
  divergence surfaces as `ContentChanged` / `Reordered`.
- A **block** hit compares the summary (`block.summary`) or the recorded sources
  (`retrieval::block`) — both committed at fold time and never re-read from the
  history. Nothing in that path consulted the history, so a host whose prefix
  diverged **after** `search` still got `Fresh`.

Reachable without corruption: `History::inject_host_content_deviation` rewrites a
message in place without advancing `rev()` (the crate's own host-defect injector),
and any host that hands the kernel a history it is not bound to produces the same
shape (`PrefixDiverged`, `HistoryRegressed`, `EpochDiverged`).

The docs made the same mistake: `docs/discovery-contract.md` claimed `recheck`
reports `ContentChanged` "when history and the hit disagree", which cannot hold for
recorded sources — the disclosed bytes never came from the history.

## Changes

`src/discovery.rs`

- `Freshness::Unbound(BindError)` added after `Unverifiable(ProjectionError)`:
  "The hit quotes accepted-state material — a summary or the sources recorded when
  the block was folded — and the host's history no longer binds to the kernel, so
  that material cannot be called current. `ContentChanged` is not available here:
  the disclosed bytes were never read from the history."
- `recheck`'s `Target::Block` arm runs `Kernel::check_binding` after the projection
  renders and returns `Unbound` on failure. The existing order is preserved:
  retired → `SummaryReplaced` → render/`Unverifiable` → binding/`Unbound` →
  `Hidden` → anchor/`MaterialChanged` → text comparison. An append still leaves the
  prefix intact, so appends keep every hit `Fresh`.
- `a_hit_does_not_validate_as_a_capability` strengthened: it now searches a folded
  projection and fabricates a `MsgRef` from the hit using `ViewId(state.next_view)`
  — an id the kernel would mint next, not the stale `ViewId(0)` of a fixture that
  never minted a view. The refusal is therefore about a live kernel, not an empty
  one.
- New `a_block_hit_is_a_description_of_a_capability_not_a_sandbox` records the
  honest limit instead of implying more: a block hit's `Target::Block` carries the
  same fields `Kernel::block_ref` gives any holder of `&Kernel`, so assembling them
  yields a ref the kernel honours while the block is live; retirement is what makes
  the assembly inert (`RefError::RetiredBlock`), and the hit reports the same
  invalidation.
- `Provenance.depths` documented as "what *could* be read, not what this hit
  disclosed", including why it is identical for every block (`retrieval::block`
  implements both depths and refuses only retired blocks).
- New tests: `a_summary_hit_is_not_fresh_against_a_diverged_history` (→ `Unbound`
  `PrefixDiverged { at: 0 }`), `a_behind_summary_hit_is_not_fresh_against_a_diverged_history`
  (→ `PrefixDiverged { at: 1 }`), `an_append_still_leaves_a_summary_hit_fresh`
  (→ `Fresh`), plus the rewritten capability test above.

`docs/discovery-contract.md`

- §4: new `Unbound(BindError)` row; the "recheck answers about one hit" paragraph
  now states how each hit kind binds to the history, and that an append keeps hits
  `Fresh`.
- §6: the recorded-source bullet attributes `ContentChanged` to message hits and
  `Unbound` to block hits; new bullet "A hit confers no authority" (no view id, so
  a fabricated `MsgRef` fails `UnknownView`/`NotInView`; a block hit's target
  repeats fields `Kernel::block_ref` already exposes; discovery is not a sandbox —
  it guarantees that asking mints no capability and mutates no state).

## Artefacts tested

| path | sha256 |
| --- | --- |
| `src/discovery.rs` | `8186b37f9e1db77f7e92454b0f346f30720c3d7fd19df28a75bcd221f3148b17` |
| `docs/discovery-contract.md` | `70a85d4148aee6a4809ade4fed35de50187832e20e69d1fa6eab1260c31d4d47` |
| `src/lib.rs` | `ecbbfe0b3f91f57ad3724a6669cf24e01d1bcbb284a367279916fa042327c59b` |
| `src/kernel/fold.rs` | `25ce607b67f11297b02050a8cc41134f1070f131ad9d66ee023a412dad7ed31a` |

Guest `sha256sum` matched every row exactly before and after the runs below.

## Results

`<workdir>/acp-discovery-11.log` and `<workdir>/acp-discovery-12.log` (the second after the
mutant revert): `cargo test --offline --locked` → `exit=0`, `grep -c warning` → `0`.

| target | passed |
| --- | --- |
| `src/lib.rs` (unit, incl. 34 `discovery::tests`) | 71 |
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
| **total** | **267 passed, 0 failed** |

## Discrimination mutants

Both ran `cargo test --offline --locked --lib discovery` against a guest file that
was then restored from `/tmp/discovery-r6.rs`.

| mutant | edit | result |
| --- | --- | --- |
| M-h | the three lines `if let Err(error) = kernel.check_binding(history) { return Freshness::Unbound(error); }` deleted | FAILED 2: `a_summary_hit_is_not_fresh_against_a_diverged_history`, `a_behind_summary_hit_is_not_fresh_against_a_diverged_history` (32 passed) — `an_append_still_leaves_a_summary_hit_fresh` still passed, so the fence is about binding, not revision movement |
| M-i | those lines replaced by `if hit.address.history_rev != history.rev() { return Freshness::Unbound(BindError::Truncated { kernel_len: 0, history_len: 0 }); }` | FAILED 3: the two divergence tests plus `an_append_still_leaves_a_summary_hit_fresh` (31 passed) — a revision shortcut is not a binding test and breaks append semantics, which is exactly what the tests pin |

## Not established

- No index, ranking or scoring: matching stays a case-insensitive literal scan in
  projection order.
- `Scope::Retired` remains unsupported (`Error::Unsupported`), per the roadmap's
  optional historical scope.
- `Reordered` and `MaterialChanged` remain fail-closed guards, not demonstrable
  states (see `docs/discovery-contract.md` §4).
- Behind-summary text is the block's recorded material, one tier up; `Depths::Full`
  is described but not exercised by a hit.
- A block hit's identity fields are not secret: `Kernel::block_ref` exposes the same
  fields to any holder of `&Kernel`. Discovery guarantees that asking mints nothing;
  it is not a sandbox.
- Not run: `cargo fmt --check` (the repository is already not rustfmt-clean upstream),
  slop-gate, and any blind review of this round.
- No commit, no push: the worktree carries ` M src/lib.rs` and untracked
  `docs/discovery-contract.md`, `docs/evidence/…`, `src/discovery.rs`.

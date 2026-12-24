# Test container evidence — Phase 2 discovery slice

Date: 2026-11-01. Scope: `src/discovery.rs` (new module), `pub mod discovery;` in
`src/lib.rs`, `docs/discovery-contract.md` (new). No other file changed; phase 1
code was not reopened.

## Environment

- Guest: the test container, reached only through
  `ssh -i …/<ssh-key> <lab-host> '<in-container> sh -c "…"'`.
- Toolchain: `PATH=<workdir>/.cargo/bin:/usr/bin:/bin`, `CARGO_HOME=<workdir>/.cargo`,
  `RUSTUP_HOME=<workdir>/.rustup`, rustc/cargo 1.99.1.
- Work root: `<workdir>/acp-discovery-1/acp-rust` (extracted from
  `<workdir>/acp-discovery-1.tar.gz`, sha256
  `88aa45796ace3c2949a1bb87c071363df50bb3626f0922b6c5b918b2272a8a6c`, 365 files,
  `target/` and `.git/` excluded). The guest has no vault mount.
- Because the snapshot predates the last two edits, `src/discovery.rs` and
  `docs/discovery-contract.md` were re-pushed (`scp` to the lab host, then
  `<copy-to-container>`). The tested tree therefore equals the vault worktree for every
  file that matters; `src/lib.rs` is byte-identical to the snapshot
  (`ecbbfe0b3f91f57ad3724a6669cf24e01d1bcbb284a367279916fa042327c59b`).
- Tested hashes: `src/discovery.rs`
  `7afcfc4886972aa2b0d2e61ba4bf0cb27d0baada0774172ad014ce90e39b2575`,
  `docs/discovery-contract.md`
  `c9d0cb2e556d53413a3a059f931eb77d73a9332f3bcfa6ea1dbcd41b0b5c2845`.
- Command: `cargo test --offline --locked` (the crate has no dependencies).
  Log: `<workdir>/acp-discovery-3.log`.

## Result

Exit 0, **0 warnings**, 258 runs, 0 failed:

| Target | Passed |
| --- | --- |
| lib (`src/lib.rs`, incl. 25 new `discovery::tests`) | 62 |
| conformance | 67 |
| durable | 50 |
| durable_crash | 2 |
| findings | 12 |
| lifecycle | 30 |
| projection_cost | 4 |
| slice | 29 |
| tail_memory | 1 |
| bin targets (2) | 0 |
| doctests | 1 |

## Discrimination mutants (guest only, never written to the vault)

| Mutant | Change | Killed |
| --- | --- | --- |
| M-a | `search` line 239 `check_binding` call removed | `a_diverged_host_is_refused_before_anything_is_disclosed`, `an_unreconciled_rewrite_is_refused` |
| M-b | `BlockStatus::Retired` → `Error::Unavailable` return deleted from the behind-summary scope | `a_retired_block_is_unavailable_behind_its_summary` |
| M-c | `recheck` shortcut added: differing `history_rev` reported as `Stale(Rewrite)` | `an_append_does_not_make_a_hit_stale`, `a_hit_rechecked_against_a_history_that_never_held_it_is_absent` |

The guest tree was restored from the vault copy after each mutant, and the full
suite above is the run on the restored tree.

## What this slice does and does not prove

Proved: `Visible` search answers exactly from `Kernel::render`; behind-summary
search answers from `retrieval::block(.., OneTierUp)` for one named block; both
are pure reads (accepted state and `next_view` unchanged, asserted in tests); a
hit is a description, not a capability (a `MsgRef` fabricated from a hit is
refused with `RefError::UnknownView`); retired material is never disclosed
(`Scope::Retired` is `Error::Unsupported`, a retired block behind its summary is
`Error::Unavailable`); freshness is re-derived rather than read off the stored
revisions.

Not proved / not attempted: no lexical index, ranking or scoring; no historical
or retired scope; `Reordered` and `MaterialChanged` are fail-closed guards that
this crate's own history API cannot reach (documented in
`docs/discovery-contract.md` §4); `BehindSummary` discloses the block's recorded
source text and does not re-read history, so a host that diverges *and* keeps
`rev()` unchanged is caught only by the `Visible` binding check or by `recheck`
on a hit; no provider/model integration, no budget accounting beyond the
existing `budget::estimate_tokens` estimator; `cargo fmt -- --check` is not clean
on this repository already (`examples/store_scale.rs`), so formatting was matched
to the existing wide style instead of rewritten; the slop-gate was not run for
this change (its workflow pins v0.7.2 and the parent authorized nothing beyond
build and test).

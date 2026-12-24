# Test container evidence — discovery hit authority and message-hit binding fence

Round: review finding on module docs (hit/reference overclaim) and on message-target
`recheck` freshness when the host's history diverges elsewhere.

Host: the test container (`<in-container>`), cargo/rustc 1.99.1, `CARGO_HOME=<workdir>/.cargo`,
`RUSTUP_HOME=<workdir>/.rustup`, work root `<workdir>/acp-discovery-1/acp-rust`.
Invocation: `env PATH=<workdir>/.cargo/bin:/usr/bin:/bin … cargo test --offline --locked`.

## Findings and evidence

**(a) Module docs overclaimed that a hit cannot become a reference.**
`src/discovery.rs:3-10` said a search hit "must not become" a reference and cited
`a_hit_does_not_validate_as_a_capability` as pinning "the difference between a
description and a capability". That is true only for messages. A `BlockRef` names no
view: it carries `{ store, incarnation, epoch, block, anchor, summary_version }`
(`src/kernel.rs:100-107`), and `Kernel::block_ref` (`src/kernel.rs:855-865`) hands
exactly those fields to any holder of `&Kernel` for any live block. `Target::Block`
carries the same fields, so a `BlockRef` assembled from a block hit validates while
the block is live and fails `RefError::RetiredBlock` once it retires. The repository
already pinned that path in `a_block_hit_is_a_description_of_a_capability_not_a_sandbox`;
the prose contradicted the test.

**(b) Message-target `recheck` returned `Fresh` across a diverged host history.**
Reproduced before the fix: history `["alpha request", "beta answer"]`, a hit on
`"alpha"`, then `inject_host_content_deviation(MsgId(2), "beta reply")` — which
mutates content **without** advancing `rev()` (`src/history.rs:196-204`) — produced
`Freshness::Fresh`, because the message arm compared only the hit's own bytes and
order token and then read the disclosure from accepted state. The pairing
`(kernel, history)` no longer held: `Kernel::check_binding` reports
`BindError::PrefixDiverged { at: 1 }`. A message hit's disclosure claim rests on
accepted state, so it is current only while that state still describes the history
in hand. The same gap existed at the identity's own byte divergence, except there
`ContentChanged` already answered first — which is the ordering the fix preserves.

## Change

`src/discovery.rs`
- Module doc rewritten: hits are descriptions, discovery issues no view and mints no
  capability — and that is "a statement about what *asking* does, not an
  access-control boundary". States the `BlockRef` assembly path explicitly, with the
  message/block distinction and the two tests that pin each half.
- Message arm of `recheck`: after the identity/order/content checks and before
  `disclosure(...)`, `if let Err(error) = kernel.check_binding(history) { return
  Freshness::Unbound(error); }`. A divergence at the hit's own identity is still
  `ContentChanged`; an append keeps the prefix intact and stays `Fresh`.
- `Freshness::Unbound` doc now covers both hit kinds.
- New test `a_message_hit_is_not_fresh_against_a_history_that_diverged_elsewhere`
  (expects `Unbound(BindError::PrefixDiverged { at: 1 })`).

`docs/discovery-contract.md`
- §3: message-ref guarantee kept, `BlockRef` assembly path stated as a limit, not a
  sandbox; closing sentence covers "a block ref the kernel itself would hand out".
- §4: `Unbound` row and the ordering paragraph cover both hit kinds; message hits run
  `check_binding` only after their own bytes and order token check out.
- §6: "A hit confers no authority that the kernel had not already given."

## Artefacts tested

| file | sha256 |
| --- | --- |
| `src/discovery.rs` | `38dd2ad26bab6be2e90812fcaddf5b2e66308c75ee7557d2fe09b2f711956af6` |
| `docs/discovery-contract.md` | `f11c31fbdefc500fe513be7e84ccde33fc5e36934af45d4abeeea9b45ae568bc` |
| `src/lib.rs` | `ecbbfe0b3f91f57ad3724a6669cf24e01d1bcbb284a367279916fa042327c59b` |
| `src/kernel/fold.rs` | `25ce607b67f11297b02050a8cc41134f1070f131ad9d66ee023a412dad7ed31a` |

Guest `sha256sum` matched the two changed files before every run below.

## Full suite

`cargo test --offline --locked` → `exit=0`, zero warnings, log
`<workdir>/acp-discovery-13.log` (pristine) and `<workdir>/acp-discovery-14.log` (after the
mutant revert). 268 runs, 0 failed:

| target | passed |
| --- | --- |
| lib (37 pre-existing + 35 `discovery::tests`) | 72 |
| bin targets | 0, 0 |
| conformance | 67 |
| durable | 50 |
| durable_crash | 2 |
| findings | 12 |
| lifecycle | 30 |
| projection_cost | 4 |
| slice | 29 |
| tail_memory | 1 |
| further 1-test target | 1 |
| doctests | 1 |

## Discrimination mutants

| mutant | change | result |
| --- | --- | --- |
| M-j | message-arm binding fence deleted (comment + `if let Err …` block) | `--lib discovery`: 34 passed, 1 failed — exactly `a_message_hit_is_not_fresh_against_a_history_that_diverged_elsewhere`, `left: Fresh`, `right: Unbound(PrefixDiverged { at: 1 })` — the reviewed defect reproduced |
| M-k | fence moved **before** the `ContentChanged` comparison | 34 passed, 1 failed — exactly `a_hit_quoted_from_a_diverged_history_is_stale_not_fresh`, `left: Unbound(PrefixDiverged { at: 0 })`, `right: Stale(ContentChanged(MsgId(1)))` — the preserved message verdict is discriminated, not incidental |

Both mutants were reverted by re-pushing the tested file; guest hashes re-verified
afterwards.

## Not established

- No index, ranking, scoring or embeddings — literal case-insensitive substring match
  in projection order, unchanged.
- `Retired` scope remains refused with `Error::Unsupported`; this round did not change
  historical disclosure.
- `StaleReason::Reordered` and `StaleReason::MaterialChanged` remain fail-closed guards
  for host histories that disagree with the binding, not states the crate's own API
  can build.
- `cargo fmt -- --check` is already dirty upstream (`examples/store_scale.rs`), so
  formatting was not enforced; slop-gate was not run (baseline index available in the
  guest); no independent blind review of this round.
- Nothing committed, nothing pushed.

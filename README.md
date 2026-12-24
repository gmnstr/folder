# folder — transactional context kernel prototype

Formerly `acp-rust`; the design was battle-tested in the
[billion-context fork](https://github.com/gmnstr/billion-context).

Smallest executable prototype of the *transactional* half of folder's
context-kernel correctness contract: identity epochs, model-view
identities, commit revisions, append-safe reference validation, rewrite
reconciliation/invalidation, and a crash-recoverable host/kernel binding.

`std`-only Rust. No dependencies. No provider delivery. Durability has two
spellings over the same typed log: `Host` keeps it in memory and models an
ordered append with an atomic commit gate, while `DurableHost` in `src/store/`
writes that same log to a real file — versioned preamble, CRC-framed
payload/commit records, a canonical byte codec, fsync ordering and checkpoint
replacement. Both recorders run the same validity gate before a commit becomes
durable. Compression policy — the prefix default and an advisory span selector
beyond it — token budgeting, tier growth and retrieval are
shipped as pure functions in their own modules, outside the kernel; the kernel
never calls them.

- `docs/contract.md` — the language-independent contract this prototype
  implements (claims C1–C6, the prepare→validate→accept protocol, epochs and
  rewrites, and the discriminating test matrix).
- `REPORT.md` — what survived, what had to change, and what the contract does not
  state but needs.
- `docs/assessment.md` — the shorter engineering assessment: verdict by scenario,
  remaining gaps, and limits.

## Build and test

```
cargo test
```

The whole verification (Lean formalization, its axiom sweep, this suite, and the
OC2 daemon checks) runs through one fail-fast entry point, `./verify.sh`;
`./verify.sh --oc2` adds the sibling's checks. It prints the commit it verified,
so its result describes those bytes and not a hand-copied digest.

A run on a dirty tree describes the packed working copy, not the commit: it names
the uncommitted paths and ends with `iteration`, never `evidence`. A clean run
without the flag says `clean` and is still not a statement about the commit.
`--evidence` refuses a dirty tree in either repository, so a green `evidence:` line
always means that commit was tested. The kernel test step compiles with
`RUSTFLAGS=-Dwarnings`, so "no warnings" is a result of the run rather than
something remembered from an earlier one.

The suite is the library's unit tests (`src/policy.rs`, `src/budget.rs`, `src/tiers.rs`,
`src/retrieval.rs`, `src/discovery.rs`, and the `src/store/` and `src/journal.rs` unit
tests), the integration suites in `tests/`, and one `compile_fail` doctest. Per-suite
counts are deliberately not recorded here: they change with every commit, so read them
from the run itself.

Both integration binaries need no files outside this directory, so each compiled
binary is self-contained:

```
cargo test --no-run --message-format=json | grep -o '"executable":"[^"]*"'
<that path> --list
<that path> --test-threads=1
```

## Review loop

A review round ends when its findings are triaged, not when the list is empty.

Every finding gets one label, by what fixing it would change:

- **behaviour** — a demonstrated wrong behaviour: a case that shows the code doing
  something other than what the contract says. Blocks the round.
- **contract** — the contract, a spec or an evidence claim describes the code as
  doing something it does not do. Blocks the round.
- **documentation** — wording, ordering, a stale count, a reference that no longer
  resolves, a section that no longer matches its own index. Does not block.

An untested path is a **coverage gap**, not a behaviour finding. Missing coverage
says nothing about whether the code is wrong, so it is not evidence of a defect and
does not block on its own: record the gap, label it documentation unless an evidence
claim rests on it (then the claim is the contract finding), and batch it. A finding
that cannot be demonstrated yet is reported as suspected, together with what would
settle it, and stays out of the blocking set until it is demonstrated. A round that
demonstrates nothing does not need a blocker to justify its end.

Behaviour and contract findings are remediated and re-verified in the round. A
documentation finding is recorded and batched: the round closes with it still open,
and the batch is applied at the end of the phase rather than reopening the loop.
Re-review after the round covers a behaviour or contract fix that landed after it;
the documentation batch does not earn another round of its own.

Verification is split the same way. `./verify.sh` is run as often as the tree
changes and says `iteration` while anything is uncommitted. The full evidence
record — a green `evidence:` run on a clean tree in both repositories, naming the
commit it tested — is produced once that pair has stayed stable through a whole
round, not per fix. An earlier green run is a working signal about a tree, not
evidence about a commit.

## Mutation check (do the tests discriminate?)

`./mutants.sh` disables exactly one guard at a time, runs the test sets that can
possibly catch it (library, conformance, findings, lifecycle, slice for the kernel;
library, durable, durable_crash, tail_memory for the store), prints the catching tests, and
restores `src/` from a pristine copy. No survivor is expected — the check is that the
run kills every mutant in the tables below. The tables name the check each mutant is
aimed at catching; `MUTATION-EVIDENCE.log` lists every test that failed. The table
predates frontier decomposition (kernel contract D11/D12): the anchor-uniqueness guard
it once exercised no longer exists and the two rows that named it were re-pointed at the
emission-slot tests, but no mutant aims at `Op::Decompose`, `Block.copied` or the
redistribution loop, so the discrimination of `tests/frontier.rs` is not yet measured.
Re-running `./mutants.sh` against this tree is required before that claim can be made.

The tables name each mutant's disabled guard and the tests that catch it:

| mutant | disabled guard | caught by |
|---|---|---|
| M1 | committed prefix not compared | `identity_alone_does_not_authorise_changed_content` |
| M2 | epoch not fenced in binding check | `rewritten_epoch_rejects_old_references` |
| M3 | group growth on append allowed | `a_published_group_cannot_be_extended_by_appending` |
| M4 | presented view content not compared | `two_views_over_one_history_do_not_alias_even_with_colliding_display_slots` |
| M5 | unaccounted message accepted | `unaccounted_message_is_rejected` |
| M6 | duplicate acceptance not detected | `duplicate_acceptance_…`, `competing_proposals_…`, `retry_after_acknowledgement_loss_…` |
| M7 | stale history accepted | `an_unrelated_append_invalidates_the_prepared_candidate_but_not_the_reference` |
| M8 | candidate not re-derived at accept | `a_candidate_altered_after_validation_is_not_committed` |
| M9 | non-monotone source order allowed | `sources_must_be_declared_in_history_order` |
| M10 | payload/commit revision mismatch accepted | `missing_payload_or_swapped_payloads_are_rejected` |
| M11 | any torn record treated as tail | `torn_or_damaged_interior_record_fails_closed` |
| M12 | materialisation treated as commit | `crash_at_every_record_boundary_…`, `torn_tail_…` |
| M13 | epoch not fenced on accept (receipt wins) | `a_committed_proposal_from_an_older_epoch_is_rejected_not_receipted` |
| M14 | current projection hides gaps | `a_rewrite_that_invalidates_coverage_leaves_an_explicit_gap` |
| M15 | load accepts a dangling coverage entry | `recovery_rejects_a_committed_projection_that_dangles` |
| M16 | retained + omitted accepted | `a_retained_message_cannot_also_be_omitted` |
| M17 | view skips an unknown identity | `a_view_selection_with_an_unknown_identity_is_rejected_atomically` |
| M18 | view keeps an out-of-order entry | `a_view_selection_out_of_history_order_is_rejected_atomically` |
| M19 | rejected reconciliation still journals | `a_reconciliation_attempt_without_a_rewrite_is_reported_and_writes_nothing` |
| M20 | reconcile forgets accepted accounting | `a_rewrite_that_invalidates_coverage_leaves_an_explicit_gap` |
| M21 | accept drops coverage accounting | many (it breaks the accepted-projection invariant) |
| M22 | accept publishes the kernel before the durability gate | `host_accept_rejected_by_the_durability_gate_does_not_advance_the_in_memory_kernel` |
| M23 | reconcile publishes the kernel before the durability gate | `host_reconcile_rejected_by_the_durability_gate_does_not_advance_the_in_memory_kernel` |
| M24 | load skips the coverage predicate | `recovery_rejects_coverage_by_a_block_that_does_not_cover_the_message` |
| M25 | load accepts accounting outside the binding | `recovery_rejects_accounting_for_a_message_outside_the_binding` |
| M26 | recovery skips the history/binding check | `recovery_rejects_a_history_that_contradicts_the_committed_binding`, `recovery_rejects_a_history_that_is_shorter_than_the_committed_binding` |
| M27 | range fold ignores an unnamed message in its span | `fold_rejects_a_non_contiguous_span` |
| M28 | range fold splits a group | `fold_rejects_a_range_that_splits_a_group` |
| M29 | range fold accepts the source text as its summary | `fold_rejects_a_summary_that_is_the_source_text` |
| M30 | range fold overlaps a committed block | `fold_rejects_an_overlapping_range` |
| M31 | render accepts a history from a later epoch | `render_refuses_a_history_from_a_later_epoch` |
| M32 | accept skips the disposition set check | `accept_rejects_a_disposition_for_a_message_outside_the_binding`, `accept_rejects_a_duplicate_disposition`, `accept_rejects_a_proposal_that_forgets_a_bound_message` |
| M33 | list form may re-fold covered material | `fold_list_rejects_sources_a_committed_block_already_covers` |
| M34 | list form skips the summary rule | `fold_list_rejects_a_summary_that_is_the_source_text`, `fold_list_rejects_a_summary_that_is_only_whitespace` |
| M35 | load accepts a disposition that both covers and omits | `recovery_rejects_a_disposition_that_both_covers_and_omits` |
| M36 | *(retired)* render ignores two summaries at one emission slot | the slot rule is enforced before rendering: `recovery_refuses_two_blocks_that_claim_one_position` refuses the state at load. There is no anchor rule to disable any more — two blocks may share a provenance anchor and still render (kernel contract D12) |
| M37 | refold on a block that was never restored | `refold_requires_the_block_to_be_restored_first` |
| M38 | refold may lower the tier | `refold_cannot_regress_the_tier` |
| M39 | a `carry` disposition may also carry flags | `a_carry_disposition_cannot_also_carry_flags` |
| M40 | one child may be consumed twice | `consuming_one_block_twice_is_rejected` |
| M41 | one proposal may consume and act on one block | `consuming_and_acting_on_one_block_in_one_proposal_is_rejected` |
| M42 | a retired block stays addressable | `unfold_retires_the_block_and_stands_its_messages_again` |
| M43 | a render view is not a capability | `a_render_view_freezes_what_the_model_saw_and_stays_citable` |
| M44 | a wrong incarnation is accepted | `a_second_crash_does_not_revive_a_capability_from_the_first` |
| M45 | recovery accepts the identity that issued the capabilities | `recovery_refuses_the_incarnation_that_issued_the_capabilities` |
| M46 | recovery ignores the rollback floor | `recovery_refuses_a_state_behind_the_floor_it_already_observed` |
| M47 | a damaged log invents a revision it never held | `damage_before_the_first_committed_pair_does_not_invent_a_revision` |
| M48 | a consumed child loses its summary in retrieval | `retrieval::tests::a_child_without_a_binding_position_still_renders` |
| M49 | a capability survives a refold that replaced its summary | `a_refold_supersedes_the_capabilities_that_named_the_old_summary` |
| M50 | a fold may sit below a child's tier | `a_parent_folded_below_a_childs_tier_is_rejected` |
| M51 | accepted state may sit below a child's tier | `a_durable_state_that_descends_in_tier_is_refused_at_recovery` |
| M52 | the tier scale saturates at the last named rung | `the_tier_policy_never_lowers_a_block_and_always_clears_its_children` |
| M53 | a lifetime abandoned one recovery ago is handed back | `a_lifetime_from_an_earlier_recovery_is_not_handed_back` |
| M54 | the summary generation wraps instead of refusing | `a_block_at_the_refold_limit_is_refused_rather_than_wrapped` |
| M55 | a payload may wear a lifetime its own ledger never recorded | `a_payload_whose_current_lifetime_is_unrecorded_is_refused` |
| M56 | a post-reconcile all-retain re-projection is swallowed as a no-op | `an_all_retain_reprojection_after_reconciliation_is_a_commit` |
| M57 | a retired child survives the consumer that retired it | `invalidating_a_consuming_parent_drops_the_retired_child_that_names_it` |
| M58 | a range fold skips the child-tier guard | `a_range_fold_refuses_a_parent_below_its_child_tier` |
| M59 | a range cover is indexed by the op ordinal | `a_restore_before_a_range_shifts_the_cover_ordinal` |
| M60 | a refusal keeps the state it published before it checked | `an_exclusion_that_would_strand_a_block_is_refused_and_publishes_nothing` |
| S46 | two blocks may claim one order token | `recovery_refuses_two_blocks_that_claim_one_position` |
| S47 | *(retired)* two blocks may stand at one anchor | no longer a guard: provenance order is not a position, so two blocks may share an anchor and still render at distinct slots (`two_summaries_that_share_a_provenance_anchor_still_render_at_distinct_slots`, kernel contract D12) |
| S48 | covered messages rebuild their block on every check | `validating_a_wide_block_costs_work_proportional_to_its_width`, `validating_a_wide_block_stays_within_a_small_multiple_of_its_width` |
| S51 | rendering rebuilds a block on every message | `rendering_a_wide_block_costs_work_proportional_to_its_width`, `rendering_a_wide_block_stays_within_a_small_multiple_of_its_width` |
| S53 | loading a state skips the projection gate | `recovery_rejects_a_committed_projection_that_dangles`, `recovery_rejects_accounting_for_a_message_outside_the_binding`, `recovery_rejects_coverage_by_a_block_that_does_not_cover_the_message` |

Forty-seven mutants cover the file-backed store in `src/store/` — the canonical codec,
the frame and preamble, the append protocol and its rollback, the recovery
classification and the rollback floor. They run the store's own suites, because a
store check has no business being caught by a conformance test:

| mutant | disabled guard | caught by |
|---|---|---|
| S1 | a declared count may exceed the bytes left | `store::codec::tests::a_declared_length_beyond_the_buffer_is_refused_before_allocating` |
| S2 | map keys need not ascend | `store::codec::tests::duplicate_map_keys_are_not_canonical`, `out_of_order_map_keys_are_not_canonical` |
| S3 | the lifetime ledger may descend | `store::codec::tests::the_spent_ledger_must_ascend` |
| S4 | any byte is a boolean | `store::codec::tests::a_two_is_not_a_bool_and_255_is_not_a_tag` |
| S5 | trailing bytes are ignored | `store::codec::tests::trailing_bytes_are_refused` |
| S6 | the preamble version is not compared | `an_unsupported_major_version_is_refused_explicitly` |
| S7 | unknown preamble flags are accepted | `every_incompatible_format_is_refused_by_name` |
| S8 | a large record body's checksum is not verified | `a_damaged_tail_cannot_make_recovery_allocate_its_declared_length` |
| S9 | a damaged prefix is read as a tail | `an_unknown_kind_frame_after_damage_fails_closed`, `damage_inside_the_committed_prefix_fails_closed`, `store::frame::tests::an_interrupted_write_is_a_tail_but_damage_with_data_after_it_is_a_prefix` |
| S10 | a payload may name another store | `a_preamble_for_another_store_is_refused_and_so_is_a_foreign_payload` |
| S11 | a commit body of any length is accepted | `every_incompatible_format_is_refused_by_name` |
| S12 | reserved header bits are not checked | `every_incompatible_format_is_refused_by_name` |
| S13 | every record closes a commit boundary | `a_payload_without_its_commit_recovers_the_previous_commit`, `an_append_after_an_uncommitted_payload_truncates_to_the_last_commit_boundary`, `store::frame::tests::a_complete_payload_without_a_commit_is_a_candidate_not_damage`, `torn_tail_is_discarded_before_the_next_append` |
| S14 | the look-ahead requires a known record kind | `an_unknown_kind_frame_after_damage_fails_closed` |
| S15 | the payload frame is never written | many (the pair no longer exists) |
| S16 | the payload is not synced before the commit is written | `injected_payload_sync_failure_commits_nothing`, `a_payload_sync_failure_never_leaves_a_commit_behind` |
| S17 | the commit is not synced | `injected_commit_sync_failure_reports_and_never_publishes` |
| S18 | a failed append is not rolled back | `injected_payload_sync_failure_commits_nothing`, `injected_commit_sync_failure_reports_and_never_publishes`, `a_payload_sync_failure_never_leaves_a_commit_behind` |
| S19 | a poisoned journal accepts writes | `a_journal_that_cannot_roll_back_refuses_all_further_writes` |
| S20 | append resumes behind an uncommitted payload | `an_append_after_an_uncommitted_payload_truncates_to_the_last_commit_boundary`, `torn_tail_is_discarded_before_the_next_append` |
| S21 | append accepts a state from another store | `the_durability_gate_refuses_a_revision_that_is_not_the_next_one` |
| S22 | recovery ignores the rollback floor | `a_floor_ahead_of_the_journal_is_a_rollback` |
| S23 | the durability gate skips the next revision | `the_durability_gate_refuses_a_revision_that_is_not_the_next_one` |
| S24 | a journal with no committed state takes a write | `a_journal_without_a_committed_state_cannot_take_a_write`, `the_durability_gate_refuses_a_revision_that_is_not_the_next_one`, and the recovery/equivalence tests |
| S25 | the floor may regress | `floor_write_is_atomic_and_monotone`, `store::floor::tests::a_record_round_trips_and_a_damaged_one_is_an_error` |
| S26 | a floor record may belong to another store | `a_damaged_floor_fails_closed_instead_of_reading_as_absent`, `store::floor::tests::a_record_for_another_store_is_refused` |
| S27 | the floor checksum is not verified | `a_damaged_floor_fails_closed_instead_of_reading_as_absent`, `store::floor::tests::a_record_round_trips_and_a_damaged_one_is_an_error` |
| S28 | a longer floor file is read as a record | `a_damaged_floor_fails_closed_instead_of_reading_as_absent` |
| S29 | the floor rename is not synced through the directory | `an_interrupted_floor_update_keeps_the_previous_floor` |
| S30 | a commit may be written before the payload is durable | `a_payload_sync_failure_never_leaves_a_commit_behind` (the pair's byte order changes too, so the read-back tests catch it as well) |
| S31 | compaction accepts a state that is not the durable tip | `a_checkpoint_of_any_state_but_the_tip_is_refused` |
| S32 | checkpoint verification accepts a different state | `store::file::tests::a_checkpoint_is_only_verified_when_it_is_exactly_the_tip` (same revision, different content) |
| S33 | checkpoint verification accepts a different revision | `store::file::tests::a_checkpoint_is_only_verified_when_it_is_exactly_the_tip` |
| S34 | compaction keeps a stale temporary file | `a_stale_checkpoint_temporary_file_is_removed_before_the_write` |
| S35 | compaction keeps the unlinked handle | `a_replacement_whose_directory_sync_failed_is_reported_and_still_valid`, `an_append_after_compaction_lands_in_the_replaced_file`, `compaction_replaces_the_journal_with_the_committed_state` |
| S36 | compaction hides a failed directory sync | `a_replacement_whose_directory_sync_failed_is_reported_and_still_valid` |
| S37 | the latest sink accepts two payloads in a row | `the_streamed_scan_refuses_the_same_sequences_as_the_log` |
| S38 | the latest sink accepts a commit without a payload | `a_commit_without_a_payload_fails_closed`, `the_streamed_scan_refuses_the_same_sequences_as_the_log` |
| S39 | the tail search buffers the length a damaged header declares | `a_damaged_tail_cannot_make_recovery_allocate_its_declared_length` |
| S40 | a small record body's checksum is not verified | `damage_inside_the_committed_prefix_fails_closed`, `store::frame::tests::an_interrupted_write_is_a_tail_but_damage_with_data_after_it_is_a_prefix` |
| S41 | compaction accepts a candidate at the durable revision in a different state | `a_checkpoint_of_a_different_state_at_the_same_revision_is_refused` |
| S42 | an append writes past a pending directory sync | `a_replacement_whose_directory_sync_failed_is_reported_and_still_valid`, `an_append_after_a_failed_directory_sync_completes_it_before_writing` |
| S43 | the durability gate writes a state recovery would refuse | `the_durability_gate_refuses_a_state_that_recovery_would_reject`, `journal::tests::the_in_memory_host_refuses_a_state_recovery_would_reject` |
| S44 | the in-memory recorder skips the provenance gate | `journal::tests::the_in_memory_host_refuses_a_state_recovery_would_reject` |
| S45 | the shared gate ignores the projection invariants | `the_durability_gate_refuses_a_projection_recovery_would_reject`, `journal::tests::the_in_memory_host_refuses_a_projection_recovery_would_reject` |
| S49 | a reopened journal skips the directory sync it still owes | `a_reopened_journal_discharges_the_directory_sync_before_it_acknowledges` |
| S50 | the floor is decoded at whatever length the file has | `a_floor_record_with_trailing_bytes_is_refused_before_it_is_read`, `a_damaged_floor_fails_closed_instead_of_reading_as_absent` |
| S52 | the durable recorder skips the shared gate | `the_durability_gate_refuses_a_projection_recovery_would_reject`, `the_durability_gate_refuses_a_state_that_recovery_would_reject` |

Two adapter mutants run the same way, against the real `acp-project` binary and
`demo/codex-live/checks/lifecycle.ts` — they are the evidence that the *host*
obligations of findings 2 and 3 are discriminated, not merely the kernel ones:

| mutant | disabled host obligation | caught by |
|---|---|---|
| A1 | a restore does not return the material it exposed | `restore reports the material it exposed` (and the two exposure checks that follow) |
| A2 | a retried lifecycle body is carried out a second time | `a retried lifecycle body replays the original answer` |
| A3 | a committed lifecycle leaves the turn replay cache stale | `a turn after a lifecycle is not replayed from the stale projection cache` |

`ONLY=<name-fragment>` runs a subset (used while re-anchoring a stale marker); a
full run is the record.

Mutants are targeted by exact **source markers**, not line numbers: the harness
aborts loudly if a marker is missing or matches more than one line, and escapes
`&`, `\` and `|` in replacements, so a source shift or a sed metacharacter cannot
turn a mutant into a different mutation. The baseline it restores from is the
committed source: the pristine copy is seeded once, reused after that (so an
interrupted run cannot seed its own mutation as the next baseline), and `src/` must
match `HEAD` on three sides — worktree, index and absence of untracked files — or the
run refuses to start. A mutant counts as killed when a suite reports a non-zero
failure count or cargo exits non-zero; the list of catching tests is printed for
attribution but never decides the verdict. The harness edits and restores `src/` in
place, so run it in a clean checkout of the crate — a copy without git history is
refused rather than measured.

A kill log is evidence only for the tree it was produced from, so the harness
prints the branch, head commit and digests of the index, the working tree and the
untracked set before and after the run (`TREE` / `TREE-AFTER`; the log file itself
is excluded from the worktree digest because the run rewrites it), and exits
non-zero if the two differ. `MUTATION-EVIDENCE.log` is the checked-in log of the
last full run; it is generated with the log path outside the checkout, so its
`TREE` block names a clean tree.

How to read the blind-review record: the pinned copies of `docs/kernel-v2-contract.md`
are the *branch's own* contract, so they show what the branch claims, not what an
independent party decided. `docs/contract.md` and `docs/recovery-contract-spec.md`
predate the branch and were edited only where the recovery spec prescribes; their
base-commit text is `git show 366c7fe:docs/…`.

## Model

Identities, deliberately independent (`src/lib.rs`, `src/kernel.rs`, `src/identity.rs`):

- `Epoch` — one history generation. A rewrite opens a new epoch; an epoch is
  never reused, so a reference from an older generation can never bind.
- `HistoryRev` — advances on append **and** on rewrite. Not a view identity.
- `ViewId` + `View` — a view binds the ordered `ViewItem`s that were actually
  presented (`id`, `seq`, content, group) together with the epoch and history
  revision it was cut from. Display spelling (`m00001`) is compatibility only and
  never resolves to anything (`display_spelling_is_compatibility_only`,
  `unknown_view_is_not_resolvable_by_display_string`).
- `CommitRev` — orders accepted host/kernel bindings, including rewrite
  transitions. Not a message or view count.
- `BlockId` — allocated once per compressed span, never recycled; a retired block
  stays retired (see *Reversible lifecycle*).
- `StoreId` / `Incarnation` / `RollbackSeq` — host namespace, per-recovery
  lifetime, and monotone rollback floor. `Incarnation` is never derived from
  remembered state, which is what makes a restored log unable to revive an
  abandoned capability.

`MsgId`/`Seq` are history-scoped; `Seq` (1-based position) is reassigned by a
rewrite, so a moved message is observably reordered.

## Protocol

```
prepare(history, proposal)  -> Prepared   (mutates nothing)
accept(history, prepared)   -> Committed { commit_rev } | Duplicate { commit_rev } | NoOp
host.accept(prepared)       -> additionally appends payload + commit records
reconcile()                 -> explicit rewrite reconciliation or rejection
```

- `prepare` validates the committed-prefix binding, resolves every reference
  exactly, checks provenance/ordering/group integrity and disposition
  accounting, and returns a candidate. It writes nothing: no block ids, no view
  ids, no revisions (`prepare_mutates_nothing`).
- `accept` requires the captured epoch, history revision and kernel revision to
  still match, then **re-derives** the candidate from the history and refuses
  drift — the host never gets to commit bytes the kernel did not produce
  (`a_candidate_altered_after_validation_is_not_committed`).
- Epoch fencing is checked *before* the idempotency record: a proposal whose token
  was committed in an older epoch is rejected (`EpochMismatch`), never answered
  with its old receipt. The historical receipt remains readable through
  `Kernel::receipt`, which is observational and authorises nothing
  (`a_committed_proposal_from_an_older_epoch_is_rejected_not_receipted`).
- Repeating an acceptance of an identical proposal in the *same* epoch returns its
  receipt (`Duplicate`) and moves no revision; reusing the token for a different
  candidate is a typed rejection (`TokenReused`).
- A no-op proposal returns `NoOp` without advancing anything.
- Acceptance advances `kernel_rev` and `commit_rev` exactly once and records the
  **accepted projection** (`State::accounting`) — the disposition of every bound
  message as of the current commit. `Kernel::projection()` rebuilds the current
  projection from committed state (`Ok(None)` before the first commit), so no
  reader has to guess which past proposal still describes today's view
  (`accepted_projection_is_explicit_and_survives_recovery`). A rewrite that
  invalidates coverage leaves an explicit gap and `projection()` returns
  `Err(Unaccounted)` instead of presenting a stale claim
  (`a_rewrite_that_invalidates_coverage_leaves_an_explicit_gap`).

### View issuance

A view is published only over a selection that resolves completely and is
strictly ascending; an unknown identity or an out-of-order entry rejects the
whole request with a typed error, allocates no view id and presents nothing
(`a_view_selection_with_an_unknown_identity_is_rejected_atomically`,
`a_view_selection_out_of_history_order_is_rejected_atomically`).

### Append safety

The binding is the exact committed history prefix (`Vec<Message>`), so an append
that leaves every bound message identical (id, seq, content, group) keeps the
binding valid *and* keeps issued references resolvable. A prepared candidate
nevertheless becomes stale: it was validated against a history revision that no
longer exists, and must be re-prepared and re-validated
(`an_unrelated_append_invalidates_the_prepared_candidate_but_not_the_reference`).

Group binding is immutable: a published group is complete, so appending a late
member is refused at the API (`append_grouped` → `GroupError::GroupExtended`)
and detected structurally if a host bypasses it
(`a_published_group_cannot_be_extended_by_appending`). A late tool result is
therefore a rewrite, not an append.

### Rewrite

`rewrite` reassigns order tokens, opens a new epoch, and invalidates old
references and pending proposals. `reconcile` keeps a block only when its exact
ordered source list still matches in identity, order token, content **and** group
membership, and when its child blocks survived; otherwise it is invalidated and
the caller must re-project — by folding the corrected span again, or by
restating every surviving message as retained with no block at all, which
commits because the accounting it produces differs from the accepted one.
Consumption is an edge with two ends: a parent is invalidated when a child it
consumed is, and a retired child is invalidated when the block that consumed it
is, because a retired block names its consumer and that name cannot outlive the
block. Dropping the parent alone would leave a retired child pointing at a block
that no longer exists — the shape recovery refuses.
Inserting unrelated content between two retained sources, reordering, changing
content under an unchanged id, or changing grouping each invalidate the block. Rewriting back to earlier bytes resurrects
nothing (`aba_rewrite_back_to_identical_bytes_resurrects_nothing`). A truncated
input window is not evidence of deletion
(`truncated_history_cannot_certify_deletion`).

## Durability model

Two layers, one protocol.

`src/journal.rs` is the in-memory reference model: a `Vec` of

```
Record { seq, torn, kind: Payload { state } | Commit { commit_rev } }
```

with an atomic commit gate. Its medium is an infallible `Vec`, so it assumes
per-record atomicity and cannot fail *between* its two pushes. It is a simulation
of crash behaviour and the normative description of the semantics, not a
durability mechanism.

`src/store/` is the file-backed store: the same protocol over a real file.

* A 36-byte versioned preamble carries the format version, reserved flags and the
  owning `StoreId`, checksummed as a whole. An unknown version is reported as an
  unsupported format, not as corruption; non-zero flags and a foreign `StoreId`
  are refused before any record is interpreted.
* Records are framed as a 16-byte header (magic, body length, kind, zeroed
  reserved bytes) plus body, with CRC-32 over the header and the body, so a torn
  or spliced record cannot be read as a shorter valid one.
* `State` has one canonical encoding: fixed little-endian widths, no varints,
  maps in strictly ascending key order (the decoder refuses out-of-order or
  duplicate keys), explicit option tags. Encoding a decoded state reproduces the
  same bytes.
* Append is payload write → `sync_data` → commit write → `sync_data`, and only
  then does `accept` return. A commit frame can never exist without its payload,
  and the commit is durable before the caller learns it happened.
* An optional rollback floor lives in its own file, replaced by temp file +
  `fsync` + `rename` + directory `fsync`, and it may only move forward, only
  after the commit it names is durable.

`DurableHost` and `Host` produce equal states at every step
(`durable_host_matches_the_in_memory_host_commit_for_commit`), so the durable
store adds framing, synchronisation and a floor without changing what a commit
means.

Recovery in either layer replays payload/commit pairs and requires, for every
pair, that the payload's own `commit_rev` equals the commit record's revision and
that commit revisions are contiguous. A record is tolerated as a torn *tail* only
when nothing frame-shaped follows it; damage anywhere inside a committed prefix
fails closed (`DamagedPrefix`, `PayloadMismatch`), never silently regressing to an
older state. A payload whose commit decision never landed is an uncommitted
candidate: recovery discards it, and the next append truncates it to the last
commit boundary rather than leaving two payloads before one commit.

The commit boundary is all-or-nothing across both layers. Acceptance and
reconciliation mutate a *staged* kernel copy and publish it only after the append
returned `Ok`, so a rejected or failed write leaves the in-memory kernel
byte-identical and the durable position at the previous commit
(`durable_host_matches_the_in_memory_host_commit_for_commit`,
`injected_payload_sync_failure_commits_nothing`). Recovery closes the other half:
a tail payload whose commit decision never landed is discarded, so the two layers
agree again after a restart. Either rule alone would leave a gap; together they
are what "restart yields exactly one complete state" rests on.

**Established on a real filesystem:** truncating a journal at every byte offset
recovers one of the committed states, never a hybrid
(`truncation_at_every_frame_boundary_recovers_one_of_the_committed_states`); a
payload without its commit recovers the previous commit
(`a_payload_without_its_commit_recovers_the_previous_commit`); damage inside the
committed prefix is refused
(`damage_inside_the_committed_prefix_fails_closed`); an unknown record kind with a
valid checksum is refused explicitly
(`an_unknown_frame_kind_with_a_valid_checksum_is_refused_explicitly`); a foreign
store and a foreign payload are refused; recovery performs no write
(`recovery_writes_nothing`); and a process that calls `abort()` after a durable
accept recovers that commit in a fresh process
(`a_process_that_aborts_after_a_durable_accept_leaves_recoverable_state`).

**Simulated only:** every claim about a *failed* write or sync comes from injected
faults (`FaultPoint`), which prove the program's error handling and the order of
its calls, not what the medium does.

**Argued, not measured:** payload-before-commit `sync_data` ordering means a power
loss can only cost the tail; directory `fsync` is taken to have its POSIX
meaning; a single `write` of a frame is never assumed atomic; and one writer per
store is an assumption, not a lock. This host offers no `dm-flakey`, no device
removal and no privileged namespace, so none of that is observed here. CRC-32 is
integrity, not authentication: a writer who can modify the file can forge a
self-consistent history, which still has to pass `Kernel::from_state` and the
identity checks.

Two mechanisms make the store scale, both under the same protocol rather than
beside it.

* **Streaming recovery** (`src/store/stream.rs`). One pass over the file in file
  order hands each record to a sink; `Journal::read_latest` and
  `DurableHost::recover` keep only the last committed state
  (`LatestSink` + `CommittedChain`), so peak memory is a constant multiple of
  one decoded state (5.52–5.58× measured across 2 to 1002 records) instead of
  the whole file and every payload in it. At 250 commits the read pass alone
  peaks at 5.52× the state and the host that adopts its result adds 0.02×, so the
  multiple is read-pass work, not adoption. The
  materialising reader (`Journal::read`, `RecordsSink`) still exists for tests and
  callers that want the records, and runs through the same framing code, so there
  is one scan implementation and not two
  (`the_streamed_scan_agrees_with_the_log_at_every_truncation` compares them at
  every byte offset of a real journal).
* **Checkpoint replacement** (`Journal::compact`). The journal is rewritten as a
  single committed pair holding the current tip: write `<path>.compact.tmp`,
  `fsync`, read it back and require it to decode to exactly that state at exactly
  that revision, `rename` it over the journal, reopen, then sync the directory.
  Before the rename the journal is untouched; after it both the old inode and the
  new file hold the same committed state, so an interruption anywhere in between
  is state-preserving. Compaction is refused for any state that is not the
  durable tip (`NotTheTip`), which is what makes "compaction cannot drop an
  acknowledged commit" a property of the API rather than of the caller's
  discipline. It is manual: nothing decides *when* to compact. Its own memory
  peak is higher than recovery's — 7.90× the state, measured at 250 commits —
  because it holds the encoded tip, the re-read temporary file and the records it
  verifies.

Neither changes what a commit means: a checkpoint carries the whole `State`,
including the incarnation and the spent-lifetime ledger, so a compaction cannot
revive a recovered-away capability, and it does not move `commit_rev`, so the
floor keeps fencing. What is still open is discussed in `docs/durable-store.md`
§7: compaction is manual, a checkpoint is a snapshot rather than a segment
rotation (there is no replay from an older snapshot), and recovery memory is a
constant multiple of the decoded state (5.52–5.58× measured) rather than a
constant, while the file's length no longer sets it.

[`docs/durable-store.md`](docs/durable-store.md) is the reference for the wire
format, the recovery classification rule, the full evidence boundary and the
residual limitations (manual compaction only, no segment rotation, no
cross-process lock, no authentication, device flush semantics assumed,
trusted-assembler surface unchanged).

## Explicit limits

- Selection/projection *metadata* only. No summaries are generated and no
  token accounting exists, so "compression quality" is out of scope by design.
- Views are source-binding snapshots, not the exact model-visible bytes. If a
  host reformats what it presents, the reformatting must be inside the approved
  binding or trigger revalidation.
- The binding stores the history itself, not a locator: recovery can prove the
  prefix because the prefix is present. A locator design would need separately
  guaranteed immutable backing.
- Group extension by append is unsupported (immutable complete groups). Pending
  tool exchanges are not modelled.
- View ids are session-scoped capabilities, not durable authority: after
  recovery previously issued views are not resolvable, and an ephemeral view
  issuance does not by itself mutate accepted state. A view issued only in memory
  can therefore have its id reused after a crash for a different selection. One
  nuance: an in-memory view is part of the kernel state a later accepted change
  carries into its payload, so a view can become as durable as the next accepted
  commit even though view issuance alone commits nothing.
- Equality is exact structural equality, not a hash. It detects drift and
  accidental corruption; it is not a defence against a malicious writer.
- **Store identity is carried, not derived.** Every message and block reference
  and every render view carries `store: StoreId` and `incarnation: Incarnation`,
  and `Kernel::check_scope` refuses a foreign one with `RefError::WrongStore`
  (`src/kernel.rs:817-821`). What remains open is *provenance of the identity
  itself*: `Kernel::new` uses the fixed pair `StoreId(0)`/`Incarnation(0)`, and
  nothing derives a store id from the durable bytes, so two stores bootstrapped
  through the default issue equal references and validate each other's
  (`documented_boundary_cross_store_refs_collide_without_a_store_id`). Isolating
  stores, imports, backups or rollbacks therefore requires a caller-supplied
  identity on both sides — supported through `Kernel::with_identity` and
  `Host::bootstrap_with`, not enforced by the kernel. View fencing over a live
  recovery lifetime is the other half of that gap; both are evaluated with
  options, estimates and proposed contract wording in
  [`docs/store-identity-and-view-fencing.md`](docs/store-identity-and-view-fencing.md).
- `Host::reconcile` records a rewrite transition durably. A reconciliation attempt
  before a rewrite is a *verdict*, not a durability failure: it returns
  `Reconciliation::Rejected(NotARewrite)` with `None` and writes no journal record
  (`a_reconciliation_attempt_without_a_rewrite_is_reported_and_writes_nothing`).
- Recovery validates the committed projection against the same predicate
  acceptance applies: a record whose accounting points at a block the payload no
  longer contains, claims a block that does not (transitively) represent the
  message, or carries a disposition for a message outside the committed binding
  fails closed at load
  (`recovery_rejects_a_committed_projection_that_dangles`,
  `recovery_rejects_coverage_by_a_block_that_does_not_cover_the_message`,
  `recovery_rejects_accounting_for_a_message_outside_the_binding`). Gaps stay
  legal: a rewrite that invalidated coverage still recovers and still reports the
  gap (`recovery_accepts_pinned_coverage_and_a_legal_post_rewrite_gap`).

## Structural gate

`slop-gate` (v0.7.2, pinned in the workflow) runs on every pull request against a
baseline artifact built from `main`. Policy is strict: every rule blocks, and
structural erosion is capped at 50% of total function mass
(`.slop-gate.toml`). It is deterministic and model-free — it complements
`cargo test` and the mutation check, and replaces neither.

Erosion is a ratio, not an absolute count: it is the share of AST mass sitting in
functions at cyclomatic complexity above 10. This tree sits at **41.65%**
(144 functions, 1,705.5 total mass, 710.3 in high-complexity functions), so the
50% cap holds with room for ordinary changes rather than only for no-op diffs.
Adding a check without splitting the function that carries it will still trip
`function-mass` (limit 80.0, delta 20.0) before erosion moves much.

Those figures come from a baseline artifact built at the current `main`:

```sh
slop-gate index --ref HEAD --output /tmp/index.json
slop-gate check --base <base-sha> --head HEAD --index /tmp/index.json
```

**The policy is not part of a pull request.** `slop-gate` reads
`.slop-gate.toml` from the working tree, so a change that both weakened the rules
and added a dense function would otherwise pass under its own weakened policy.
The workflow therefore refuses any pull request that touches `.slop-gate.toml`
and restores the base revision's copy before checking, so the enforced rules
always come from `main`. Reproduced both ways: with the guard, a weakened policy
is refused and a dense function fails with
`error[function-mass]: new function mass 84.00 exceeds limit 80.00`; without it,
the same change reports `no findings`.

What the gate cannot defend is the workflow file itself — a pull request that
edits `.github/workflows/slop-gate.yml` runs its own edited logic. That needs
branch protection requiring review on `.github/**`, which is a repository
setting and not something this file can assert.

## Compression slice

The first compression vertical slice is in: explicit-range folding with a
caller-supplied summary, complete source accounting at acceptance, and a
model-visible rendering, driven end to end from a Codex rollout transcript.
Full rules, non-goals and gaps: [`docs/compression-slice.md`](docs/compression-slice.md).

- `Op::FoldRange { range: FoldRange { start, end }, .. }` composes with the
  existing `Op::Fold`; `Fold` keeps its explicit source list and meaning.
- `prepare` rejects a reversed, non-contiguous, already-covered or
  group-splitting range, and a summary that is blank or is the source text
  (`RangeError`, surfaced as `Fault::Range`).
- `accept` refuses a proposal that forgets, duplicates or invents a disposition
  (`Fault::Commit(CommitError)`) *before* mutating state.
- `Kernel::render(&history)` returns the model-visible `Vec<Rendered>`: one
  summary at its first covered position, retained messages verbatim, omitted
  messages gone with their reason still on record, and messages appended after
  the commit rendered verbatim.
- `Kernel::render` refuses a history from a later epoch
  (`ProjectionError::StaleEpoch`): a rewrite has to be reconciled first, and an
  invalidating rewrite withdraws the summary instead of printing it.
- `src/rollout.rs` reads a Codex rollout JSONL (`response_item` messages and
  paired tool calls via `call_id`); `src/bin/acp-fold-demo.rs` runs the whole
  loop and prints machine-checkable `OK` / `FAIL` lines:

```
cargo run --offline --bin acp-fold-demo -- \
  --transcript demo/codex-rollout-sample.jsonl \
  --summary demo/summary.txt \
  --append "Thanks - now summarize the tool output briefly."
```

`demo/codex-rollout-sample.jsonl` is a short synthetic fixture in the real
schema, so the demo runs without an out-of-tree transcript.

## Reversible lifecycle

A fold is no longer one-way. [`docs/kernel-v2-contract.md`](docs/kernel-v2-contract.md)
records the decisions (D1–D10), the block lifecycle and the invariants; the code
implements them:

- **Block identity is allocated once** — `(epoch, BlockId)` — and never reused.
  `BlockStatus` moves `Active → Retired(Unfolded | Consumed(parent))`; retired
  blocks keep their provenance and are never rendered, covered or consumed again.
- `Op::Restore` marks a block *restored* (`Block.restored`): eligibility for
  in-place refolding. Restoration does not change what the model sees — expand it
  with `retrieval::block`.
- `Op::Refold` replaces the summary of a restored block **in place**: same id, same
  covers, same anchor, `restored` cleared, `refolds += 1`; the tier may rise, never
  fall (`Defect::TierRegression`).
- `Op::Unfold` retires a block and stands its messages again; the id stays retired
  forever (`a_fold_cannot_reuse_a_retired_block_id`).
- **Nesting is declared, never inferred**: a range that contains an active block
  must name it in `children` (`RangeError::UnnamedBlockInSpan`), and a named child
  must lie inside the range (`BlockOutsideSpan`). A consumed child's covers are
  redirected to the parent.
- `Disposition::carry(msg)` preserves the coverage already accepted for a message,
  so a second, independent fold no longer silently withdraws the first one's
  summary; an explicit `retain`/`cover`/`omit` still overwrites it.
- `Kernel::issue_render_view` freezes what the model saw into a `RenderView` with
  `MsgRef`/`BlockRef` capabilities; those stay citable after later folds, and slot
  labels (`m00001`, `b00001`) are presentation only.

## Modules outside the kernel

The kernel is authoritative over accepted state and calls none of these:

- `src/policy.rs` — `next_fold(history, view, keep_recent) -> Option<FoldCandidate>`:
  the oldest foldable run, never cutting into the recent tail, never spanning a
  message the projection hides, and never splitting a group.
- `src/budget.rs` — `estimate_tokens` (chars/4), `view_tokens`, `over_budget`,
  `nudge_due` with a flat `NUDGE_GROWTH_TOKENS = 50_000`, and
  `nudge_due_with(threshold, ..)` for a host-configured gate.
- `src/tiers.rs` — `SUMMARY`/`ROLLUP`/`ARCHIVE`, `deeper`, `for_children`.
- `src/selection.rs` — `select(kernel, history, render_view, policy)`: one advisory
  span beyond the oldest prefix, with its binding recorded and the kernel's own range
  rules restated rather than bypassed; `Selection::proposal` turns it into a
  `ProposalDef` the kernel still has to accept. Optional — `next_fold` remains the
  prefix default. See [`docs/advisory-selection.md`](docs/advisory-selection.md).
- `src/retrieval.rs` — `block(kernel, history, id, Depth::OneTierUp | Full)`: a
  read that expands a summary without mutating the kernel.

### Host compression settings

`src/settings.rs` is the typed form of a subset of the policies `docs/contract.md` §6
calls host-owned rather than invariants: the growth gate and its floor
(`max(min_growth_floor, ceil(min_growth_ratio × nudge_growth_tokens))`), the per-tier
mass thresholds, the pressure band and the
pressure-benefit floor — plus the existing `SelectionPolicy` a host already threads
into `selection::select`. It is values and pure predicates: no parser, no file, no
dependency, and nothing in the kernel reads it.

It is not a mirror of §6. Opening-message pinning, summary-length limits, nested
compression depth or tier ceilings, refold eligibility and tool-exchange handling stay
with the host or the structural rules — they are not counters a caller hands in. The
§6 recency and minimum-benefit policy areas are represented across `Settings` and
`SelectionPolicy`, and the units matter: `keep_recent` counts recent *render slots*,
not messages or tokens (token-granular recent protection is not modelled), while
`SelectionPolicy::min_release` plus `min_pressure_benefit_tokens` / `_ratio` supplies
the minimum-benefit gates.

This crate defines the input surface, not the values: there is no
`Settings::default()` and no named profile, so an adapter owns its own defaults and
its own config loading, and no unexamined regime can drift into a host's loop. A
caller names every field:

| field | meaning |
| --- | --- |
| `nudge_growth_tokens` | flat growth gate, in estimated tokens |
| `min_growth_floor`, `min_growth_ratio` | floor `max(floor, ceil(ratio × nudge))` |
| `tier_nudge_tokens` | per-rung pending-mass thresholds, keyed by `tiers` constants |
| `max_context_pressure` | usage share at which the pressure band starts |
| `min_pressure_benefit_tokens`, `.ratio` | benefit floor `max(tokens, round(ratio × window))` |
| `selection` | the `SelectionPolicy` handed to `selection::select` |

`budget::nudge_due` keeps its flat `NUDGE_GROWTH_TOKENS = 50 000` behaviour. A host
that sets `nudge_growth_tokens` and `min_growth_floor` to that constant, with a zero
`min_growth_ratio`, gets the same gate through `Settings::nudge_due`.

Shares are `Ratio` values — a numerator and denominator in lowest terms, compared by
cross-multiplication in `u128` — so a share boundary is decided exactly instead of
through a float. Thresholds are inclusive on both sides (`pending >= threshold` and
`pending / window >= share`), the growth floor rounds up because the growth it gates
is an integer, and the benefit share rounds half up to the nearest token. Cadence
state, an emergency threshold, truncation and prompt text are host state or host
text and are deliberately not modelled.

## Durability and identity

`src/identity.rs` implements the split from
[`docs/recovery-contract-spec.md`](docs/recovery-contract-spec.md):
`StoreId(u128)` namespaces a host, `Incarnation(u128)` is an opaque per-recovery
lifetime that is never derived from remembered state, and `RollbackSeq(u64)` is an
optional external floor. `Host::bootstrap_with` / `Host::recover` /
`Host::recovery_point` are the fenced surface; recovery checks store, then
incarnation reuse (`IdentityReuse`), then the rollback floor, adopts durable state
verbatim, and **writes nothing** to the log. Durable views survive the restart (recovery
spec §8 I10): they stay loadable so a host can still read what the model was
shown, but every reference inside them carries the dead incarnation and fails
`WrongIncarnation`. `Host::recover` is the only fenced restart entry point — there
is no two-argument variant that keeps the old lifetime, because that hands the host
back the capabilities the crash was supposed to kill. The *unfenced* constructors
are still public and are the trusted-assembler surface recorded in
`docs/kernel-v2-contract.md` §5.12: `Kernel::from_state` over a caller-supplied
`State` (whose fields, like `Host`'s, are public), `Kernel::state()`,
`Kernel::with_identity` / `Kernel::new`, `Host::bootstrap` and
`Host::bootstrap_with`, and `Log`'s mutators together with its public `records`
field and the public fields of `Record`. They close accidental reuse, not forgery.

The ledger of dead lifetimes lives in durable state (`State.spent`), so it can only
fence lifetimes that were *written*. Recovery may not write, so a lifetime adopted
and then lost to a crash before its first commit leaves no record, and the next
recovery cannot refuse it: minting a fresh identity per recovery is the host's
obligation, stated in `docs/kernel-v2-contract.md` §3 and pinned by
`tests/findings.rs::an_adopted_lifetime_is_only_fenced_once_it_is_written`.

## Breaking changes in this work

The crate is an unpublished prototype (`folder-core 0.1.0`, no
`publish` field), so these are recorded rather than versioned:

- `Host::recover` takes `(RecoveryPoint, History, Log, Incarnation)`; the
  two-argument restart is gone (it kept the dead lifetime).
- `BlockRef` gained `summary_version`, so a capability minted before a refold no
  longer authorises the block.
- New variants: `RefError::{SummarySuperseded}`, `Defect::{TierBelowChild,
  RefoldLimit, LifetimeUnrecorded}`, `RecoverError` unchanged in shape but now
  reachable from a lifetime that was abandoned rather than merely repeated.
- `State` gained `spent`; `tiers` gained `for_children_checked`.
- `identity::adopt` is no longer public: adopting a lifetime is only safe after
  `identity::check` has refused every lifetime the store has spent, and
  `Host::recover` is the fenced route into a recovered kernel (the unfenced
  constructors listed above remain, deliberately). The privacy is guarded by a
  `compile_fail` doctest, which fails if the function is exported again.

## Layout

```
src/lib.rs        opaque identity newtypes, StoreId/Incarnation/RollbackSeq
src/history.rs    authoritative host history: append, grouped append, rewrite
src/kernel.rs     views, references, binding, prepare/accept/reconcile, accounting
src/kernel/fold.rs  explicit-range folding and the model-visible rendering
src/identity.rs   recovery identity: RecoveryPoint, fencing checks, adoption
src/policy.rs     compression policy: which run to fold next (pure)
src/budget.rs     token estimation, budget headroom, nudge growth (pure)
src/tiers.rs      summary/rollup/archive tier arithmetic (pure)
src/selection.rs  advisory span selection beyond the oldest prefix (pure)
src/settings.rs   typed host settings: input surface only, no defaults (pure)
src/retrieval.rs  read-only expansion of a summary to one tier up or full
src/rollout.rs    Codex rollout JSONL reader (JSON values, records, grouping)
src/bin/acp-fold-demo.rs  end-to-end fold/commit/render/continuation driver
src/bin/acp-lifecycle-demo.rs  fold/restore/refold/unfold/rollup transcript
src/journal.rs    typed log, recovery, Host (durable commit boundary)
tests/conformance.rs
tests/lifecycle.rs  reversible lifecycle, carry, block identity, recovery identity
tests/slice.rs    compression slice: range rules, accounting, render, continuation
demo/codex-rollout-sample.jsonl  demo/summary.txt
mutants.sh
docs/contract.md  docs/assessment.md  docs/compression-slice.md
docs/advisory-selection.md
docs/kernel-v2-contract.md  docs/recovery-contract-spec.md
```

## Provenance

The contract in `docs/contract.md` was derived behaviorally from `acp-kernel`
0.0.170 (`ranxianglei/billion-context`, commit `09a5b5b777feb78081b2a5d429d9826b333aa79c`)
— from its API, design documents, implementation and test suite — and is not a
translation of its TypeScript source. This crate implements the transactional
subset of that contract; no reference source code is copied here.

`acp-kernel` is MIT-licensed with an additional attribution term. Nothing in this
repository is derived at the source level from it; if you build a product on both,
check that license separately.

## License

Apache License 2.0 — see `LICENSE` and `NOTICE`.
Copyright 2026 Daniel Lindqvist.

## Contributing

Issues are open to the public. Pull requests are accepted only from the
maintainer account (and future maintainers).

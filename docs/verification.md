# Verification

This page says how the repository is checked and what each check does and does not
show. The [README](../README.md) has the short version.

## Entry points

- `cargo test` runs the library unit tests, the suites in `tests/`, and the doctests.
  It needs no network access, no extra tool and no environment variable.
- `./verify.sh` is the full run: the Lean build and axiom sweep, then the kernel
  tests. Its output names the commit it verified.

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


### The container run

`verify.sh` runs the Rust and Lean steps in a remote Linux container, reached through
an ssh target. Three settings are required for that run, and each must be set
explicitly:

- `VERIFY_REMOTE`: the ssh target of the host that runs the container.
- `VERIFY_CT`: the id of the container to run in.
- `VERIFY_SSH_KEY`: the identity file for that ssh target.

Plain `cargo test` needs none of them. Without the container run, the Lean and OC2
steps are not part of the result.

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


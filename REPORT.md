# Contract survival — claims index

Subject: `docs/contract.md`. Artifact: this repository (crate
`acp-transaction-prototype`, lib `acp_txn`, std only, no dependencies).

This file is an index, not a narrative. Each row names relevant tests or model
theorems; tests and abstract proofs do not establish all implementation behavior.
Rules the contract does not state —
frontier decomposition, invalidation as retirement, the presentation lease — are
specified in `docs/kernel-v2-contract.md` (§8, §9, §10) and indexed below with
the same rule. Review history, measurements and superseded designs live in git.
Suite sizes are not recorded here: read them from a run.

Lean evidence is in `docs/evidence/acp-formal-2026-11-03` (Lean 4.19.0, axiom
audit `[propext, Quot.sound]`). A name written `Module.theorem` is a theorem in
`AcpFormal/Module.lean`.

## 1. Contract claims

| Claim | Discharged by |
|---|---|
| C1 stable scoped identity: a reference binds one message in one epoch and is never reassigned; mutating work carries the captured epoch and revision | `conformance::rewritten_epoch_rejects_old_references`, `conformance::identity_alone_does_not_authorise_changed_content`, `conformance::two_views_over_one_history_do_not_alias_even_with_colliding_display_slots` |
| C2 accounted-for projection: retained, represented, or explicitly omitted with a reason | `conformance::unaccounted_message_is_rejected`, `conformance::omission_requires_an_explicit_reason_and_retained_pinning_is_allowed`, `conformance::cover_must_be_reachable_from_the_declared_block` |
| C3 provenance integrity: exact sources, resolvable acyclic dependencies, transitive coverage | `conformance::fold_is_accepted_and_records_exact_provenance`, `conformance::transitive_coverage_crosses_child_blocks`, `conformance::missing_dependency_and_empty_sources_are_rejected` |
| C4 structural validity: source order preserved, no silent group splitting | `conformance::sources_must_be_declared_in_history_order`, `conformance::duplicate_and_group_splitting_dispositions_are_rejected` |
| C5 deterministic planning: no wall clock, no hidden counters | `conformance::recovery_lifts_allocation_counters_above_the_recovered_state`; the planning path takes only explicit revisions |
| C6 transactional acceptance: a rejected or abandoned proposal leaves accepted state unchanged | `conformance::prepare_mutates_nothing`, `conformance::batch_is_all_or_nothing`, `conformance::a_candidate_altered_after_validation_is_not_committed` |
| §4 acceptance requires the captured revisions to still match | `conformance::an_unrelated_append_invalidates_the_prepared_candidate_but_not_the_reference`, `conformance::no_op_acceptance_does_not_advance_any_revision` |
| §4 acceptance does not imply durable persistence | `Host::accept` returns `Option<CommitRev>`: `None` when nothing new became durable (`conformance::accept_commits_durably_and_advances_the_log_once`) |
| §5 a rewrite opens an epoch; old references and pending proposals are rejected; preserved state is explicitly reconciled | `conformance::rewrite_opens_new_epoch_and_reassigns_order_tokens`, `conformance::identity_preserving_rewrite_keeps_blocks_under_explicit_reconciliation`, `conformance::changed_content_under_an_unchanged_identity_invalidates_the_block`, `conformance::changed_group_membership_invalidates_the_block`, `conformance::reordering_preserved_identities_invalidates_the_block` |
| §5 a truncated window is not evidence of deletion | `conformance::truncated_history_cannot_certify_deletion` |

## 2. Kernel rules beyond the contract text

| Claim | Discharged by |
|---|---|
| Decomposition is one atomic commit over a named block, and a refused one allocates nothing | `frontier::decompose_redistributes_the_current_coverage`, `frontier::a_refused_decomposition_allocates_nothing`; `Family.decomposesF_eq_commit`, `Family.decomposesF_deterministic` |
| An empty frontier is accounting-equivalent to `Unfold` | `frontier::an_empty_frontier_is_accounting_equivalent_to_unfold`; `FamilyProps.decomposesF_empty_eq_unfold` |
| A `copy_of` part inherits its target's provenance without re-consuming the target's children | `frontier::copy_part_inherits_provenance_without_reconsuming_the_child`, `frontier::a_second_generation_copy_reaches_through_a_part`; `Decompose.decompose_copy_prov`, `Decompose.decompose_copy_children` |
| Redistribution moves exactly the replaced block's current coverage intersected with each part's provenance; the full intersections are pairwise disjoint; a disposition may withdraw coverage but may not invent it | `frontier::decompose_redistributes_the_current_coverage`, `frontier::overlaps_in_the_intersections_are_refused_even_when_provenances_overlap`, `frontier::a_disposition_may_not_invent_frontier_coverage`, `frontier::a_part_that_takes_nothing_over_is_refused`; `Decompose.owner_complete`, `Decompose.disjoint_home_unique`, `Decompose.decompose_no_invent`, `Validation.no_decomposes_of_uncovered` |
| A copy part names a member of the target's frontier and reuses that block's summary | `frontier::copy_must_name_a_member_of_the_frontier`, `frontier::a_copy_must_reuse_the_summary_of_the_block_it_copies`; `Validation.copy_with_sources_widens`, `Family.copy_coverage_subset_prov` |
| Emission positions are unique; provenance anchors may repeat | `frontier::emission_positions_must_be_unique_but_anchors_need_not_be`, `slice::recovery_refuses_two_blocks_that_claim_one_position`, `slice::recovery_accepts_two_blocks_that_share_a_provenance_anchor`, `discovery::two_blocks_that_share_an_anchor_are_disclosed_at_distinct_positions`; `Theorems.render_sum` |
| Invalidation retires a block in place instead of deleting it; the cascade follows only invalidated provenance (`sources`, `children`, `copied`, the consuming parent, the replaced parts); a later pass reports nothing newly invalidated | `frontier::b_prime_survives_a_rewrite_that_invalidates_its_producer`, `frontier::a_copy_of_an_invalidated_block_is_invalidated`, `frontier::a_second_reconciliation_reports_nothing_newly_invalidated`, `frontier::a_chain_of_copies_drops_with_the_material_at_its_root`, `frontier::reconciliation_keeps_a_decomposition_whose_parts_survive`; `Reconcile.invalid_iff`, `Reconcile.reconciled_tomb_iff`, `Reconcile.reconciled_copy_closure`, `Reconcile.reconciled_copy_chain_iff`, `ReconcileProps.complete_reconcileWith` |
| A block that is not itself invalidated never stands on an invalidated one; ordinary retirement stays legal at every position | `frontier::recovery_refuses_a_live_block_that_names_an_invalidated_block`, `frontier::recovery_refuses_a_retired_block_that_names_an_invalidated_parent`, `frontier::recovery_refuses_a_retired_copy_that_names_an_invalidated_block`, `frontier::recovery_accepts_retired_intermediates_whose_dependencies_are_valid`, `frontier::a_live_block_may_name_a_retired_intermediate`; `Reconcile.not_invalid_children`, `Reconcile.not_invalid_copied`, `Reconcile.reconciled_consumed_parent_valid` |
| Recovery re-checks only what a durable record still entails — block-local shape (a copy edge stands alone, sources in history order, tier never descends), one consumer per block, a child that is never live, dependency closure, retirement ownership, acyclicity — and does not replay acceptance | `frontier::recovery_refuses_a_block_that_copies_and_names_material`, `frontier::recovery_refuses_sources_out_of_order`, `frontier::recovery_refuses_a_block_consumed_by_two_parents`, `frontier::recovery_refuses_a_live_child_under_a_retired_parent`, `frontier::a_decomposed_state_survives_the_encoder_and_recovery` |
| A tombstone keeps the epoch it was written in, so it cannot be rendered, copied, consumed or covered | `frontier::a_copy_of_an_invalidated_block_is_refused_as_foreign`, `frontier::recovery_refuses_a_cover_on_an_invalidated_block`, `frontier::a_reference_to_an_invalidated_block_is_refused` |
| A read of a copy is a read of the block it copies, at the same depth and the same tier, and material is emitted once per message identity | `frontier::a_copy_is_readable_as_the_material_it_names`, `frontier::a_copy_of_a_copy_reads_the_same_material_and_tier`, `frontier::a_message_reached_by_two_edges_is_read_once`, `frontier::two_messages_with_one_text_are_both_read` |
| Presentation views are a bounded lease shared by named and rendered maps; eviction is an explicit capability loss, and a prepared candidate carries the presentations it was validated against | `policy::a_selection_whose_projection_was_evicted_reports_a_dropped_view`, `frontier::a_prepared_proposal_survives_the_eviction_of_its_base_view`, `frontier::a_prepared_proposal_may_cite_a_projection_that_is_evicted`, `frontier::a_prepared_decomposition_survives_the_eviction_of_the_view_its_parts_cite`, `frontier::a_prepared_proposal_survives_eviction_of_an_older_cited_view_while_its_base_lives`, `frontier::a_proposal_cannot_cite_a_view_that_is_already_evicted`, `durable::the_durability_gate_refuses_a_candidate_that_widens_the_presentation_lease`, `kernel::tests::the_boundary_is_exactly_the_cap`, `kernel::tests::recovery_trims_an_oversized_legacy_state` |
| A payload is written in the first encoding when no block carries `copied` and none is retired by decomposition or invalidation | `store::frame::tests::a_state_that_fits_the_first_encoding_is_written_in_it`, `store::frame::tests::frontier_state_is_written_in_the_second_encoding`, `store::file::tests::a_journal_written_before_decomposition_recovers_and_keeps_appending` |

## 3. Not established

- **Mutation adequacy for this tree.** `MUTATION-EVIDENCE.log` records a run
  that predates decomposition, invalidation-as-retirement, the presentation lease
  and the retrieval and encoding changes, and no mutant aims at any of them.
  Nothing here claims a current kill rate.
- **Group-shape invalidation under generation.** The generated state machine in
  `tests/exclusion_state_machine.rs` never groups messages, so that rule is
  pinned by settlement tests only, not by generated coverage.
- **Acceptance-time facts.** The Lean model covers kernel transitions, not
  `prepare`, reference fences, base views, epochs, `check_recoverable`, or the
  presentation lease; those are discharged by the tests named above and by
  nothing formal.
- **Performance.** No current measurement is claimed;
  `AcpFormal/Cost.lean` proves bounds on work per decomposition
  (`coverMoves_le_hist`, `coverRewrites_le_coverMoves`), not on this machine.

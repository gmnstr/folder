# Formal model of the frontier operations — claims index

This directory holds a Lean 4 model of the ACP kernel's block/frontier state and its
decomposition, reconciliation, cost and exclusion properties, together with the executable
Rust checks that calibrate the model against the kernel that ships in this repository.

The document is an index of claims, not a report of numbers. Every claim names what proves
it: a Lean declaration in `AcpFormal/`, a case in `tests/formal_correspondence.rs` or
`tests/formal_calibration.rs`, or — where neither exists — the kernel source that was read.
Counts, digests and line numbers were removed deliberately: they drift with every edit and
a stale copy of them is worse than none. What binds a claim to code is the commit you run
the checks at, `git rev-parse HEAD`, plus the single command below.

## How to check this directory

```sh
./verify.sh            # Lean build, axiom sweep, cargo test (including both correspondence files)
./verify.sh --oc2      # the same, then the OC2 daemon build and its checks
./verify.sh --evidence # the same, refusing a dirty checkout: binds the result to HEAD
```

`verify.sh` runs everything in the LXC build container, stages the checkout there, prints
the commit it verified and stops at the first failure. The axiom sweep is an allowlist: every
axiom the `#print axioms` log names must be `propext` or `Quot.sound`, so an axiom nobody
anticipated — `Classical.choice`, `sorryAx`, `Lean.ofReduceBool`, `Lean.trustCompiler` — fails
the run rather than passing because it is not on a list. The sweep also compiles its own
negative controls (`sorry` and `native_decide`) and fails if it does not reject them, so a
detector that stops working cannot report success.

A run on a dirty working tree describes the packed bytes, not the commit: it names the
uncommitted paths and its last line says `iteration`. A clean run without `--evidence`
says `clean` and still is not a statement about the commit. Only `--evidence`, which
refuses a dirty checkout, ends with an `evidence:` line naming a commit, and only such a
line is evidence for that commit.

## What is here

| File | Content |
| --- | --- |
| `AcpFormal/Model.lean` | Messages, accounting entries, blocks (including the durable `copyOf` edge), history, proposals, dispositions, `commit`, `target`, `remap` |
| `AcpFormal/Theorems.lean` | The v1 laws: rendering, cover monotonicity, unfold visibility, `Sound`/`Bounded`/`Safe`, `sound_preserved`, `safe_preserved`, `establish_invariant` |
| `AcpFormal/Decompose.lean` | Atomicity of a decomposition, coverage/provenance of each part, ownership, disjointness of the full intersections, empty frontier ≡ Unfold |
| `AcpFormal/Validation.lean` | Frontier closure (`InFrontier`), `LegalPart`, `Legal`, `Decomposes` and the guard lemmas that connect them to kernel refusals |
| `AcpFormal/Family.lean` | The consuming family (`LegalF`, `DecomposesF`), explicit dispositions (`LegalD`, `DecomposesE`) and the kernel's child rules (`LegalK`) |
| `AcpFormal/FamilyProps.lean` | Preservation for the consuming family: soundness, cover naming/carrying, exclusion stability, empty family ≡ Unfold |
| `AcpFormal/Reconcile.lean` | `Invalid` as the least closure over the six invalidation rules, in-place retirement as tombstones (`Tomb`), `Reconciled`, `reconcileWith`, arbitrary-length copy chains, and the locality laws: the `Invalid`/`ConeUnchanged` layer (`OwnChanged`, `Depends`, `Reaches`) and the seeded closure `Kernel::reconcile` is specified to settle on (`InvalidSeeded`, `ConeClean`, `ReconciledSeeded`, `survives_iff_cone_clean`), plus the corollary over `NoTombstones` and `DepsExist` |
| `AcpFormal/ReconcileProps.lean` | Redirected, cleared and surviving covers; the summary-of-survivor property; the accounting gap (`Complete`, `ReconciledK`) |
| `AcpFormal/Cost.lean` | Effect counts for a decomposition: ids issued, status writes, cover rewrites, and the total move count |
| `AcpFormal/Calibration*.lean` | Worked examples (`by decide`/`by simp`) of every property above on concrete states |
| `AcpFormal.lean` | Imports all of the above |
| `tests/formal_correspondence.rs` | The executable half: each modelled rule driven through the real kernel and asserted on its accepted or refused outcome |
| `tests/formal_calibration.rs` | The v1 calibration cases, kept as live behaviour rather than history |

## What a claim is worth

Three labels are used below and they are not interchangeable.

- **proved** — a Lean theorem about `AcpFormal/`. It says nothing about Rust until a
  correspondence argument is added; where one exists it is listed beside the claim.
- **measured** — an assertion in `tests/formal_correspondence.rs` or
  `tests/formal_calibration.rs` that runs the real kernel. It is true of the code at the
  commit you ran, and of nothing else.
- **read** — a statement about the kernel's source that no test exercises. Treat it as a
  hypothesis with a citation, not a result.

## Model core

| Claim | proved by | measured by |
| --- | --- | --- |
| A committed proposal's effects are pointwise: entries come from dispositions, new blocks from the proposal, the id counter advances by the new-block count | `commit`, `entry`, `blocksAfter` | every correspondence case |
| Rendering of a message is a membership statement over its cover's provenance — no multiplicity, order or text equality is claimed | `render_msg`, `render_sum` | — |
| A pre-existing block gains no covers; an inert block never renders | `cover_monotone`, `rendered_monotone` | — |
| Unfolding makes a block invisible and unrendered | `unfold_visible`, `unfold_rendered` | `formal_calibration` |
| Range round-trip holds exactly under `CoversBelow` | `range_roundtrip_iff` | — |
| `Safe E S` — no excluded message renders verbatim, and no rendered block's declared transitive provenance meets `E` — is preserved by commit under its side conditions | `safe_preserved`, `establish_invariant` | — for the invariant itself: no correspondence case establishes it. Its copy-shaped half is measured by `copy_edges_stack_and_exclusion_closes_over_them` and `exclusion_after_a_later_unfold_still_closes_over_copies` |
| Soundness (every cover names a block whose provenance holds the message) and boundedness are preserved | `sound_preserved` | the accounting cases in the correspondence file |

## Decomposition

| Claim | proved by | measured by |
| --- | --- | --- |
| A decomposition issues one new block per part and retires the target exactly once; it never touches another block's id | `decompose_next`, `target_decompose_none` | `decompose_covers_equal_the_intersection_with_part_provenance` |
| A part's claimable coverage is `A_i = current covers(target) ∩ provenance(part)` | `partA`, `partA_subset_cov`, `partA_subset_prov` | `decompose_covers_equal_the_intersection_with_part_provenance` |
| Every message of the target's coverage is claimed by exactly one part, or the operation is refused | `owner_complete`, `owner_index`, `decompose_cover_cases` | `decompose_covers_equal_the_intersection_with_part_provenance`, `empty_intersection_is_refused_and_nonempty_is_accepted` |
| A split cannot invent coverage: no part claims a message outside `cov S b` | `decompose_no_invent` (under `CoversBelow`), `not_sound_of_binding` | `a_disposition_may_not_move_or_invent_frontier_coverage` |
| The full intersections `A_i` are pairwise disjoint, even where provenance overlaps | `DisjointA`, `disjoint_home_unique`, `disjoint_nested_implies_empty` | `intersections_are_disjoint_while_provenances_overlap` |
| Copying a frontier member retires nothing and re-consumes no child; the copied edge is durable and is traversed by provenance, exclusion, recovery and reconciliation | `decompose_copy_prov`, `decompose_copy_children`, `decompose_copy_edge` | `copy_edges_stack_and_exclusion_closes_over_them`, `copy_of_a_member_with_children_inherits_transitive_provenance` |
| A part that copies a member may not add sources or children | `copy_with_sources_prov`, `copy_with_sources_widens` | `copy_guards_refuse_self_outside_frontier_and_extra_sources` |
| A copy part must carry its member's summary text; a re-summarising copy is refused | — (the model has no summary text) | `a_copy_that_resummarises_its_member_is_refused` |
| Copies inherit the member's transitive provenance; declarations do not add to it | `copy_partA_mono`, `partA_mono` | `copy_of_a_member_with_children_inherits_transitive_provenance` |
| An empty frontier is observably the same as an unfold | `decompose_empty_eq_unfold`, `decomposesF_empty_eq_unfold` | `empty_frontier_matches_unfold` |
| A successful decomposition preserves soundness and safety | `decompose_sound`, `decompose_safe`, `decomposesF_sound` | every accepted case, e.g. `overlapping_provenance_outside_coverage_is_accepted`, `child_consuming_part_may_take_nothing_from_redistribution` |

## Acceptance guards

Each guard is stated as the kernel states it: a property of a proposal that makes the
kernel refuse it. The correspondence file drives one refusal per guard and asserts the
kernel's own error value, not a translated one.

| Claim | proved by | measured by |
| --- | --- | --- |
| An uncovered part is refused (`UncoveredBlock`) | `no_decomposes_of_uncovered`, `empty_part_uncovered` | `empty_intersection_is_refused_and_nonempty_is_accepted` |
| …unless a consumed child claims it, which the kernel accepts | `decomposesF_claimed`, `Claimed` | `child_consuming_part_may_take_nothing_from_redistribution` |
| An unclaimed part with no coverage of its own is refused (`EmptySources`) | `no_decomposesF_of_unclaimed` | `part_claimed_by_neither_redistribution_nor_a_consumed_child_is_refused` |
| Two parts copying the same member are refused (`DuplicateCopy`); disjointness of `A_i` implies it | `duplicate_copy_A`, `duplicate_copy_refuted` | — (implied by `intersections_are_disjoint_while_provenances_overlap`; no kernel case drives the refusal directly) |
| A part copying its own target is refused (`SelfCopy`) | `self_copy_prov`, `self_copy_takes_all_coverage`, `self_not_in_frontier` | `copy_guards_refuse_self_outside_frontier_and_extra_sources` |
| Implied by self-copy: a self-copy would take the whole coverage, so it cannot also satisfy disjointness | `self_copy_takes_all_coverage` | same test |
| A copy of a block outside the target's frontier is refused (`CopyOutsideFrontier`) | `InFrontier`, `frontierList_lt` | `copy_guards_refuse_self_outside_frontier_and_extra_sources` |
| A part may name a message only if the replaced block covered it — even when a consumed child carries it | `not_admissible_child_naming` | `a_consumed_childs_messages_reach_their_part_by_carry_not_by_naming` |
| Legal copies of frontier members are accepted, alone and together | `legal_single`, `decomposes_of_legal` | `overlapping_provenance_outside_coverage_is_accepted` |

## The consuming family

The kernel's acceptance is *claimed* coverage, not per-part intersection: a part with an
empty intersection is fine if a child it consumes covers that message. `LegalF`/`LegalD`
model that, and the childless family is recovered as a special case.

| Claim | proved by | measured by |
| --- | --- | --- |
| Handing a message to the part that consumes the block covering it is enough to make a part legal | `handOver`, `Claimed`, `decomposesF_claimed` | child-consuming part case |
| Every child a part consumes is a live block below the target; duplicates are refused | `LiveChild`, `NoDupChild`, `LegalK`, `DecomposesK` | retired-child and duplicate-child cases |
| Explicit dispositions and the consuming family agree wherever both apply | `decomposeP_disp_eq_handOver`, `decomposesF_iff_decomposes` | automatic-redistribution and explicit-redistribution cases |

## Cost

Cost here is a count of effects on the committed state — blocks created, status writes,
covers rewritten. It is not a model of time, bytes or fsyncs.

| Claim | proved by | measured by |
| --- | --- | --- |
| A decomposition issues one id per part and one status write for the target | `idsIssued_decomposeP`, `statusWrites_decomposeP`, `work_single_part` | — |
| The consuming family's status writes are the number of consumed children plus the target | `statusWrites_decomposeAllP` | — |
| Redistribution rewrites a cover at most once per message, so at most once per message of the history | `coverRewrites_le_hist`, `coverMoves_le_hist` | every-cover-that-moves case |
| Redistribution rewrites no more covers than a commit moves; the difference is the lower bound | `coverRewrites_le_coverMoves`, witness `cmBase` | the case where covers move without redistribution |

## Reconciliation

| Claim | proved by | measured by |
| --- | --- | --- |
| A block is invalid exactly when a source, a child, a copied block, a consumed parent or a decomposed part is invalid, or its group shape changed | `Invalid`, `invalid_iff` | consumed-parent and decomposed-part cases |
| Invalidation retires a block **in place** as a tombstone: it keeps its identity, sources, children and copy edge, and loses its cover | `tombstone`, `Tomb`, `reconciled_tombs`, `reconcileWith_spec` | the tombstone assertions in the reconciled cases |
| A block is a tombstone exactly when the rewrite invalidated it, for any block that was live before | `reconciled_tomb_iff` | — |
| Invalidation travels along copy edges for any chain length, not just one or two | `CopyChain`, `invalid_copy_chain`, `invalid_copy_chain_iff` | one- and two-edge cases |
| A tombstoned block tombstones every block that copies it, at any depth | `reconciled_copy_tomb_chain`, `reconciled_copy_chain_iff` | chain case |
| Covers either survive pointing at a surviving block or are cleared; they are never redirected to a block that cannot hold the message | `reconciled_cover_valid` | cleared-cover case |
| A surviving block keeps its summary; a tombstone releases its messages | `reconciled_summary_of_survivor`, `reconciled_visible_iff` | visible-after-reconcile cases |
| A decomposition's `into` edges are exactly its new blocks, so a tombstoned part invalidates the block that decomposed | `decompose_copy_invalid_iff` | decomposed-edge case |

## Locality

The kernel's fixed point is stated here as a one-step rule plus its transitive
closure, which is what makes "an unrelated rewrite leaves this block alone"
provable rather than assumed. The loop that computes the closure is not modelled;
see "Correspondence limits".

| Claim | proved by | measured by |
| --- | --- | --- |
| A block is invalid exactly when its own material changed or one of the blocks it names is invalid — nothing else in the state matters | `OwnChanged`, `Depends`, `invalid_iff_own_or_dep` | — |
| Invalidity travels down a dependency edge, so a valid block's whole dependency cone is valid | `invalid_of_reaches`, `reaches_valid` | — |
| A block whose own material is unchanged and whose immediate dependencies are valid is valid | `valid_of_own_and_deps` | — |
| Retiring a block (active → unfolded, consumed or decomposed) never invalidates it by itself: the own-material arms read only `bl.sources`, never `bl.status`; only a rewrite of those sources or an invalidated dependency does | `invalid_iff_own_or_dep` | `a_consumed_child_never_survives_without_its_parent` (retired, and still live until its parent goes) |
| A block with no declared sources has no own material at all, whatever its retirement status, so it is only ever invalidated through the cone it names | `own_unchanged_of_no_sources` | — |
| **A block survives a seeded reconcile exactly when its dependency cone is clean** — every block it reaches is live with unchanged own material, and every dependency edge inside the cone names a block the state holds | `InvalidSeeded`, `ConeClean` (two conjuncts), `cone_clean_iff_not_invalidSeeded`, `ReconciledSeeded`, `survives_iff_cone_clean` | — |
| …which is the plain `Invalid`/`ConeUnchanged` law when the pre-state holds no tombstone and no dangling name — the shape the kernel's acceptance guards admit (source inspection, not a reachability proof) | `NoTombstones`, `DepsExist`, `invalidSeeded_iff_invalid_of_no_tombstones`, `cone_clean_iff_cone_unchanged_of_no_tombstones`, `survives_iff_cone_unchanged_closed` (hypotheses `ReconciledSeeded S S' chg`, `NoTombstones S`, `DepsExist S`) | `a_consumed_child_never_survives_without_its_parent`, `a_cleared_cover_leaves_an_explicit_gap_not_a_retained_message` |

The general claim: `Invalid` is the closure of the kernel's six local rules
**without** the seed `Kernel::reconcile` starts from, which is the set of
blocks that are already tombstones. `InvalidSeeded` adds that seed — and the
kernel's `!contains_key` arm, `missing` — so it is the least closure of the same
rule set the kernel is specified to settle on, and the locality law is stated over
it: `ConeClean S chg b` — every block reachable from `b` is live with unchanged
own material, **and** every dependency edge inside that cone names a block the
state holds — holds **iff** `¬ InvalidSeeded S chg b`, and in a state produced by
one `reconcile` step (any `D` agreeing with `InvalidSeeded`, via
`reconciledSeeded_of_reconcileWith`) that is equivalent to `¬ Tomb S' b`, i.e. to
the block surviving. No first-reconcile restriction and no hypothesis about
tombstones elsewhere in the state: the law constrains the cone and nothing else.
The resolution conjunct matters because `commit` accepts proposals that name
blocks the state does not hold, so without it a block whose dependency is absent
would count as clean while the kernel invalidates it.

This is a claim about the relation, not about the loop that computes it. The
kernel settles its fixed point by iterating a `BTreeSet` until a pass adds
nothing; nothing here proves that loop is step-equivalent to the closure (that
each pass adds exactly what `InvalidSeeded` derives at that depth), and nothing
here covers the rest of `reconcile`'s effects — the epoch bump, the cleared view
and rendered caches. The correspondence is **measured, not proved**:
`reconciliation_closes_over_copy_edges`, `reconciliation_follows_the_decomposed_edge`,
`reconciliation_follows_the_consumed_parent_edge`,
`a_consumed_child_never_survives_without_its_parent` and
`a_cleared_cover_leaves_an_explicit_gap_not_a_retained_message` drive the kernel's
own `reconcile` and observe which blocks end as tombstones, which is a finite set
of states and cannot establish the equivalence for all of them.

The `Invalid`-level form is the corollary for a pre-state with neither tombstone nor
dangling name, where neither the seed nor `missing` fires: `NoTombstones S` and
`DepsExist S` give `InvalidSeeded S chg b ↔ Invalid S chg b` and
`ConeClean S chg b ↔ ConeUnchanged S chg b`, hence
`survives_iff_cone_unchanged_closed` (hypotheses `ReconciledSeeded S S' chg`,
`NoTombstones S`, `DepsExist S`, `S.blocks b = some bl`). No finiteness or
acyclicity hypothesis is needed anywhere: `Reaches` is the model's own inductive
closure and the implications induct on the derivation. Non-vacuity: `w2` (two
blocks, no edges and no tombstones) makes `ConeClean` inhabited, `w2tomb` shows the
seed alone is enough to break it, `w3` — a live block copying a tombstone — is
seeded-invalid although nothing in it changed and `Invalid` does not hold of it, and
`w4` — a block whose copy target is absent — is invalidated through `missing` while
`DepsExist` fails of it, which is exactly what the corollary's second hypothesis
excludes. `cc3` is the counter-witness on the other side (a rewritten foot source
makes the top of the chain unclean).

These hypotheses are about the model states the law is stated for, not about every state
`commit` accepts: `commit` will happily build a state whose `children`, `copyOf` or part ids
name blocks it does not hold. `DepsExist` is the extra assumption that no such dangling name
exists — the shape the kernel's acceptance rules admit, since `check_children`, `CopyOutsideFrontier`
and the part-child rules refuse a proposal that names an absent block (source inspection, not a
reachability proof). `w2_deps_exist` is a
model-only witness that the assumption is satisfiable.

Reconciling a state that already holds tombstones **is** modelled, by the seeded
form: `InvalidSeeded` is the closure the kernel's `reconcile` is specified to
settle on, so the law above applies to it without any tombstone-free restriction.
What is *not* modelled is the loop that reaches that closure, and the rest of what
`reconcile` rewrites — the epoch bump, the cleared view and rendered caches — and
the `Reconciled` structure (the `Invalid`-level one) only
describes the seedless closure; the general statement is the `ReconciledSeeded`
one. So the `NoTombstones` and `DepsExist` hypotheses attach to the corollaries,
never to `survives_iff_cone_clean`.

## The accounting gap

The kernel deletes an entry that is unretained, coverless and unomitted, and the projection
route then refuses the state as unaccounted. The model keeps the entry with `retain = false`
and says so.

| Claim | proved by | measured by |
| --- | --- | --- |
| A state is `Complete` when no message is simultaneously unretained, coverless and unomitted | `Complete` | — |
| A reconciled state is `ReconciledK` exactly when it is `Reconciled` and `Complete` | `reconciledK_iff` | — |
| Reconciling clears a cover and restores retention only if the proposal does | `reconcileWith_gap_cover` | cleared-cover case |
| A reconciled state is complete iff every unretained, unomitted message keeps a cover the proposal does not drop | `reconcileWith_complete_iff`, `complete_reconcileWith` | the case that trips it, and the witness `rk0` |

## Correspondence limits

These are the places where the model and the kernel deliberately differ, or where the model
has nothing to say. They are part of the result, not caveats to it.

- **Text, tier and views are not modelled.** A part carries a summary and a tier that must
  match the copied member (`CopySummaryDiffers`, `TierBelowChild`); the Lean model has no
  text and no tiers, so those rules are measured only.
- **The message domain is the accounting domain.** Epochs, view fences, `prepare`/`accept`
  separation, `check_recoverable` and the durable store are outside the model. Anything that
  depends on a crash or on two callers racing is measured, never proved.
- **A self-copy, a copy outside the frontier, a copy with sources and a duplicate copy are
  all refused by the kernel; the model's `LegalPart` states the same four conditions, but
  it also admits states the kernel cannot receive** — it is a model of acceptance, not a
  validator. The kernel's `Defect` values are the authority; the correspondence file asserts
  them literally.
- **Carry versus explicit disposition.** The kernel's carried disposition takes the default
  part; the Lean `Disp.carry` has no default and the model writes the default explicitly.
  The resulting states agree (measured); the encoding does not (asserted, not proved).
- **View caps and eviction are measured only.** A presentation view is a bounded lease
  (`MAX_RETAINED_VIEWS`), evicted oldest-first, and a reference into an evicted view is
  refused; the model has no views, so neither the cap nor the eviction order is proved
  here, and no claim in this directory rests on them. The behaviour is covered by the
  kernel's own tests (`presentation_views_are_retained_up_to_the_cap`,
  `a_reference_to_an_evicted_view_is_refused`, `eviction_survives_the_encoder` in
  `src/kernel.rs`) and by nothing in this directory — that is a coverage gap, not a claim
  that the code is wrong.
- **Non-empty intersection is not the general rule.** It holds for the childless family and
  fails once a part consumes a child — the kernel refuses a part nothing claims, which is a
  different predicate. `Legal` is the childless special case of `LegalF`.
- **`Reconciled` and `ReconciledSeeded` are one-step specifications, not a loop.** `invalid_iff`
  states that the six rules close in one pass because each rule's premise is a pre-state fact;
  `reconciledSeeded_of_reconcileWith` assumes `D b = true ↔ InvalidSeeded S chg b`, i.e. it
  describes one reconcile whose drop set already agrees with the closure. The kernel reaches
  that closure by iterating a `BTreeSet` until a pass adds nothing, and nothing here proves the
  loop terminates in as many rounds, adds the same blocks per pass, or clears views and bumps
  epochs the same way. That the six Rust rules are the arms of `InvalidSeeded` is **source
  inspection plus the measured reconcile tests**, not a theorem about the Rust code: the
  Lean statements are about the model, and the correspondence file asserts the kernel's
  behaviour literally.
- **The missing-parent branch of consumption is a loader guard**, not a reachable state:
  a live block is never deleted, only retired in place, so a name can only go missing through
  a hand-edited ledger, which the retirement-status check refuses. `Invalid` has **no arm of
  its own** for a missing or already-tombstoned dependency — it has six local rules and no
  seed — so the model relies on `NoTombstones` and `DepsExist` for the states the locality
  law covers, rather than claiming those states are the only ones `commit` can build.
- **A tombstone's unaddressability is modelled by its status, not by its epoch.** The kernel
  keeps the epoch an invalidated block was written in and refuses to address it; the model has
  no epochs, so it records the retirement (`Status.invalidated`) and the kernel's
  `LiveOnInvalidated` refusal is measured only.
- **Cost is a count of committed effects**, never of bytes, time or fsyncs.
- **The kernel keeps a list of copy sources per block; the model keeps one.** `Block.copied`
  is a `Vec<BlockId>` and the invalidations rule quantifies over all of it; the model's
  `Block.copyOf : Option Nat` names at most one member, which is what the acceptance rules
  (`CopyWithSources`, `DuplicateCopy`) leave reachable for a decomposed part. The tombstone
  and locality statements are therefore exact for that single-edge shape and say nothing
  about a block that copies several members, which the kernel can still hold in a
  hand-built state.

## Contract observations

Three shapes, found by reading the contract against the kernel, that are worth a separate
decision — documented here, not changed here. All three are **read**: source inspection
only, with no theorem and no case that exercises them.

- **I4** — a part's declared sources are not the messages the replaced block covered.
- **I6** — a message may render verbatim and inside a summary at once; an omitted message
  may render nowhere at all.
- **D2** — unfold is not an unrestricted inverse of anything: it removes visibility without
  releasing the messages the block held.

`Safe E S` in this model is stronger than any single kernel check: the kernel does not
provide the declared-provenance exclusion guarantee as one obligation. That comparison is
**read** as well — it follows from the checks the kernel runs, not from a case that fails
when the guarantee is dropped.

## What is not measured

- **The generated state machine does exercise `Decompose`, but only its copy shape.** It
  builds one copy part per active child of the rollup, reusing each child's summary and
  carrying dispositions, so source parts, hand-named per-part dispositions and withdrawals
  are never generated; those shapes are measured only by the correspondence cases.
- Durable round-trip and crash recovery of the `copyOf` edge, identity fencing and group
  shape are unexercised by these files; the store and lifecycle suites cover the store, not
  this model.
- Copies of copies are proved for every length and measured at one and two edges.
- No theorem here says anything about a caller's two concurrent proposals.

## Superseded claims

Earlier versions of this file claimed five things that are no longer true, kept here so a
reader who saw them knows what replaced them. Everything older is in the file's git history.

- **Reconciliation deletes a block that becomes invalid.** It retires the block in place as
  a tombstone; the model follows the retirement since `Model.lean` gained the `invalidated`
  status, and `Tomb` in `Reconcile.lean` is that relation.
- **"Invalidated or missing" is one condition.** They are separate arms: a tombstone is a
  block still present with an unusable status, a missing block is one the state never held.
- **A clean cone and a surviving block are equivalent without qualification.** That statement
  was withdrawn as unsound; what holds is `survives_iff_cone_clean` under
  `ReconciledSeeded`, with the corollary over `NoTombstones` and `DepsExist`, and it is
  stated with its hypothesis in "Locality".
- **The calibration checks live in `rust-probes/` beside a `SHA256SUMS`.** They moved into
  `tests/formal_correspondence.rs` and `tests/formal_calibration.rs`, where `cargo test` runs
  them, and the checksum file is gone.
- **The evidence is a table of digests, line numbers and declaration counts.** The evidence
  is the commit you run `./verify.sh` at, as described in "How to check this directory".

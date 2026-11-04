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
the commit it verified and stops at the first failure. The axiom sweep fails the run if any
declaration in `AcpFormal/` depends on `Classical.choice`, `sorryAx` or `native_decide`; the
model is meant to stay inside `[propext, Quot.sound]`.

A run on a dirty working tree describes the packed bytes, not the commit: it names the
uncommitted paths and its last line says `iteration`. Only a clean run — enforced by
`--evidence` — ends with an `evidence:` line naming a commit, and only such a line is
evidence for that commit.

## What is here

| File | Content |
| --- | --- |
| `AcpFormal/Model.lean` | Messages, accounting entries, blocks (including the durable `copyOf` edge), history, proposals, dispositions, `commit`, `target`, `remap` |
| `AcpFormal/Theorems.lean` | The v1 laws: rendering, cover monotonicity, unfold visibility, `Sound`/`Bounded`/`Safe`, `sound_preserved`, `safe_preserved`, `establish_invariant` |
| `AcpFormal/Decompose.lean` | Atomicity of a decomposition, coverage/provenance of each part, ownership, disjointness of the full intersections, empty frontier ≡ Unfold |
| `AcpFormal/Validation.lean` | Frontier closure (`InFrontier`), `LegalPart`, `Legal`, `Decomposes` and the guard lemmas that connect them to kernel refusals |
| `AcpFormal/Family.lean` | The consuming family (`LegalF`, `DecomposesF`), explicit dispositions (`LegalD`, `DecomposesE`) and the kernel's child rules (`LegalK`) |
| `AcpFormal/FamilyProps.lean` | Preservation for the consuming family: soundness, cover naming/carrying, exclusion stability, empty family ≡ Unfold |
| `AcpFormal/Reconcile.lean` | `Invalid` as the least closure over the six invalidation rules, in-place retirement as tombstones (`Tomb`), `Reconciled`, `reconcileWith`, arbitrary-length copy chains, and the locality laws (`OwnChanged`, `Depends`, `Reaches`) |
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
| `Safe E S` — no excluded message renders verbatim, and no rendered block's declared transitive provenance meets `E` — is preserved by commit under its side conditions | `safe_preserved`, `establish_invariant` | exclusion obligations in `tests/exclusion_state_machine.rs`; the correspondence file covers exclusion after unfold and after a later unfold over a copy |
| Soundness (every cover names a block whose provenance holds the message) and boundedness are preserved | `sound_preserved` | the accounting cases in the correspondence file |

## Decomposition

| Claim | proved by | measured by |
| --- | --- | --- |
| A decomposition issues one new block per part and retires the target exactly once; it never touches another block's id | `decompose_next`, `target_decompose_none` | atomicity cases |
| A part's claimable coverage is `A_i = current covers(target) ∩ provenance(part)` | `partA`, `partA_subset_cov`, `partA_subset_prov` | intersection cases |
| Every message of the target's coverage is claimed by exactly one part, or the operation is refused | `owner_complete`, `owner_index`, `decompose_cover_cases` | `UncoveredBlock` cases |
| A split cannot invent coverage: no part claims a message outside `cov S b` | `decompose_no_invent` (under `CoversBelow`), `not_sound_of_binding` | no-invention case (`FrontierCoverInvented`) |
| The full intersections `A_i` are pairwise disjoint, even where provenance overlaps | `DisjointA`, `disjoint_home_unique`, `disjoint_nested_implies_empty` | the case where two parts share a message in provenance and only one holds it in `A_i` |
| Copying a frontier member retires nothing and re-consumes no child; the copied edge is durable and is traversed by provenance, exclusion, recovery and reconciliation | `decompose_copy_prov`, `decompose_copy_children`, `decompose_copy_edge` | copy cases, including a copy of a member that itself has children |
| A part that copies a member may not add sources or children | `copy_with_sources_prov`, `copy_with_sources_widens` | `CopyWithSources` case |
| Copies inherit the member's transitive provenance; declarations do not add to it | `copy_partA_mono`, `partA_mono` | copy-provenance case |
| An empty frontier is observably the same as an unfold | `decompose_empty_eq_unfold`, `decomposesF_empty_eq_unfold` | empty-frontier case |
| A successful decomposition preserves soundness and safety | `decompose_sound`, `decompose_safe`, `decomposesF_sound` | the accepted cases |

## Acceptance guards

Each guard is stated as the kernel states it: a property of a proposal that makes the
kernel refuse it. The correspondence file drives one refusal per guard and asserts the
kernel's own error value, not a translated one.

| Claim | proved by | measured by |
| --- | --- | --- |
| An uncovered part is refused (`UncoveredBlock`) | `no_decomposes_of_uncovered`, `empty_part_uncovered` | empty-intersection case |
| …unless a consumed child claims it, which the kernel accepts | `decomposesF_claimed`, `Claimed` | child-consuming part case |
| An unclaimed part with no coverage of its own is refused (`EmptySources`) | `no_decomposesF_of_unclaimed` | hollow-part case |
| Two parts copying the same member are refused (`DuplicateCopy`); disjointness of `A_i` implies it | `duplicate_copy_A`, `duplicate_copy_refuted` | `DuplicateCopy` case |
| A part copying its own target is refused (`SelfCopy`) | `self_copy_prov`, `self_copy_takes_all_coverage`, `self_not_in_frontier` | `SelfCopy` case |
| Implied by self-copy: a self-copy would take the whole coverage, so it cannot also satisfy disjointness | `self_copy_takes_all_coverage` | same case |
| A copy of a block outside the target's frontier is refused (`CopyOutsideFrontier`) | `InFrontier`, `frontierList_lt` | `CopyOutsideFrontier` case |
| A part may name a message only if the replaced block covered it — even when a consumed child carries it | `not_admissible_child_naming` | `FrontierCoverInvented` case |
| Legal copies of frontier members are accepted, alone and together | `legal_single`, `decomposes_of_legal` | accepted copy cases |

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
| A decompositon's `into` edges are exactly its new blocks, so a tombstoned part invalidates the block that decomposed | `decompose_copy_invalid_iff` | decomposed-edge case |

## Locality

The kernel's fixed point is stated here as a one-step rule plus its transitive
closure, which is what makes "an unrelated rewrite leaves this block alone"
provable rather than assumed.

| Claim | proved by | measured by |
| --- | --- | --- |
| A block is invalid exactly when its own material changed or one of the blocks it names is invalid — nothing else in the state matters | `OwnChanged`, `Depends`, `invalid_iff_own_or_dep` | — |
| Invalidity travels down a dependency edge, so a valid block's whole dependency cone is valid | `invalid_of_reaches`, `reaches_valid` | — |
| A block whose own material is unchanged and whose immediate dependencies are valid is valid | `valid_of_own_and_deps` | — |
| Retiring a block (active → unfolded, consumed or decomposed) never invalidates it by itself: the own-material arms read only `bl.sources`, never `bl.status`; only a rewrite of those sources or an invalidated dependency does | `invalid_iff_own_or_dep` | `a_consumed_child_never_survives_without_its_parent` (retired, and still live until its parent goes) |
| A block with no declared sources has no own material at all, whatever its retirement status, so it is only ever invalidated through the cone it names | `own_unchanged_of_no_sources` | — |
| **A block survives reconciliation exactly when its transitive provenance is unchanged** (the transitive form of the law) | `ConeUnchanged`, `cone_unchanged_iff_not_invalid`, `survives_iff_cone_unchanged` | — |

The transitive claim in full: for any state `S`, change set `chg` and block `b`,
`ConeUnchanged S chg b` — every block reachable from `b` via `Depends` has unchanged own
material — holds **iff** `¬ Invalid S chg b`, and in a reconciled state `S'` it is equivalent
to `¬ Tomb S' b`, i.e. to the block surviving. Two hypotheses are required and stated:
`Reconciled S S' chg` (the one-step specification of the kernel's fixed point) and
`bl.status ≠ .invalidated` for the pre-state block, because a block that is already a
tombstone keeps that status whatever the rewrite says. No finiteness or acyclicity
hypothesis is needed: `Reaches` is the model's own inductive closure and the implication
`ConeUnchanged → ¬ Invalid` inducts on the `Invalid` derivation. `w2` in
`CalibrationReconcile.lean` is the non-vacuous witness — two blocks, no edges of any kind,
so the cone hypothesis is inhabited and the conclusion is about a block that exists.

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
- **Non-empty intersection is not the general rule.** It holds for the childless family and
  fails once a part consumes a child — the kernel refuses a part nothing claims, which is a
  different predicate. `Legal` is the childless special case of `LegalF`.
- **`Reconciled` is a one-step closure, not a loop.** `invalid_iff` states that the six rules
  close in one pass because each rule's premise is a pre-state fact; the kernel's fixed-point
  loop is not proved step-equivalent, only equal in what it denies.
- **The missing-parent branch of consumption is a loader guard**, not a reachable state:
  a live block is never deleted, only retired in place, so a name can only go missing through
  a hand-edited ledger, which the retirement-status check refuses. The model treats
  "invalidated or missing" as "invalidated".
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

Reading the contract against the kernel, three shapes are worth a separate decision — they
are documented here, not changed here:

- **I4** — a part's declared sources are not the messages the replaced block covered.
- **I6** — a message may render verbatim and inside a summary at once; an omitted message
  may render nowhere at all.
- **D2** — unfold is not an unrestricted inverse of anything: it removes visibility without
  releasing the messages the block held.

`Safe E S` in this model is stronger than any single kernel check: the kernel does not
provide the declared-provenance exclusion guarantee as one obligation.

## What is not measured

- The generated state machine that the v1 calibration drives never issues a `Decompose`, so
  the decomposition path is exercised by the correspondence cases only, never by a random
  walk.
- Durable round-trip and crash recovery of the `copyOf` edge, identity fencing and group
  shape are unexercised by these files; the store and lifecycle suites cover the store, not
  this model.
- Copies of copies are proved for every length and measured at one and two edges.
- No theorem here says anything about a caller's two concurrent proposals.

## History

An earlier revision of this file carried sha256 digests, kernel line numbers, declaration
counts and a per-test table, and the calibration checks lived here under `rust-probes/`
next to a hand-maintained `SHA256SUMS`. Those numbers were re-measured by hand after every
edit and went stale between rounds; the probes moved to `tests/` so that `cargo test` runs
them, and the digests, the counts and the checksum file were removed in favour of
`./verify.sh` at a printed commit. The earlier text remains in this file's git history.

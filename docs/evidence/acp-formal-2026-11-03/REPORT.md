# ACP-Rust math-first formalization: evidence and agent handoff

**Date:** 2026-11-03 (v1 checkpoint); **2026-11-04 addendum** — version-2 frontier decomposition (§*Version 2*), reconciliation over `copy_of` (§*Version 2b*), the acceptance/guard correspondence (§*Version 2c*), the consuming family (§*Version 2d*) and executed Rust correspondence (§*Executed Rust correspondence*)
**Subject:** `gmnstr/acp-rust`, branch `feat/kernel-reversible-lifecycle`. **Calibration target, stated once:** every claim in §*Version 2*, §*Version 2b*, §*Version 2c*, §*Version 2d* and §*Review round* is calibrated against the kernel **snapshot hashed in §*Executed Rust correspondence*** — the tree reviewed as commit `410f339`, copied to `/mnt/vault/system/Meta/reports/acp-rust-oc2/fixtures-e2e-20261104/fixtures/artifact/acp-rust/`; source-reading line numbers elsewhere in this report refer to that copy. Two older commits appear below only as **historical baselines**: `a9814799ee5c302bf6725aade7b5577eec46e96b`, at which the v1 checkpoint (§*Findings from the mathematical model*) was pinned, and `94c7090`, the branch head the v2 text was first drafted against before the operation existed in a compiled tree. Neither is a calibration target for v2 or later.
**Scope:** research checkpoint only. No production Rust source, existing ACP contract, or shared OC2 configuration was changed by this campaign.

## Executive finding

An independent, deliberately small Lean 4.19.0 model of ACP-Rust accounting, block provenance, lifecycle transitions and projection was calibrated against real Rust probes. It establishes exact visibility laws, coverage monotonicity, and an inductive **structural exclusion** invariant. A constructive one-commit exclusion proposal (`excludeP`) unfolds every currently rendered block whose transitive provenance includes the target message, explicitly omits the target (`PolicyBudget`), and carries every other message.

The construction has one concrete Rust acceptance probe involving overlapping provenance and a dependency-free generated state-machine test. **Reported run:** 20,000 seeds × 150 steps = 3,000,000 generated steps, with no counterexample in the tested domain. This is strong implementation-correspondence evidence, **not** a proof of universal Rust acceptance. The raw terminal output of the large run is not included; the executable harness and source are retained below.

## Evidence inventory

- `AcpFormal/Model.lean`: descriptive transition model. `commit` models the effect of an accepted proposal, **not** `prepare`/`accept` validation. `prov` is the transitive source set frozen at block creation.
- `AcpFormal/Calibration.lean`: 19 `by decide` examples matching executed Rust behaviors for I6, omitted material, nested unfold, later explicit retain (shared/inert), historical-restore alternative, and partial-coverage explicit-source `Fold`.
- `AcpFormal/Theorems.lean`: theorem groups, `excludeP`, `establish_invariant`, and three further `decide` examples of overlapping provenance.
- `AcpFormal/Decompose.lean`: atomic caller-directed frontier decomposition — `partA` (the kernel's `A_i`), ownership, disjointness, non-invention, `Sound`/`Safe` preservation and empty-frontier = Unfold. 29 theorems.
- `AcpFormal/CalibrationDecompose.lean`: 43 `by decide` examples for the decomposition API (overlap rejection, disjoint-with-overlapping-provenance, withdrawal, retired member, generation-2 copy, no child re-consumption, cost shape).
- `AcpFormal/Reconcile.lean`: rewrite/invalidation relation over `copy_of` — `Invalid` as a least closed set, drop-set reconciliation, the copy-closure predicates `CopyChain`/`CopyChainP` with `invalid_copy_chain` (invalidating a chain's foot invalidates every block above it, no shape hypothesis) and `invalid_copy_chain_iff` (equivalence under pure active copies), `reconciled_copy_drop_chain` / `reconciled_copy_chain_iff` for reconciled states, the two-generation instances `invalid_copy_gen2` / `reconciled_copy_chain`, and the cross-lemma tying a decomposed part's survival to its frontier member's. 29 theorems.
- `AcpFormal/CalibrationReconcile.lean`: `by decide` examples for the reconciliation laws, including the negative case where a copy-with-sources drops while its member survives, a three-generation copy chain proved both bottom-up and through `invalid_copy_gen2`, a reconciliation that clears covers without touching retention, the consumed-parent witness (`cpa`/`cpb`), and a **three-edge** `copy_of` fixture (`cc0`–`cc3`, `cc_chain`, `cc_chainP`, `cc_base_invalid`) exercising `invalid_copy_chain`, `invalid_copy_chain_iff` and `reconciled_copy_drop_chain` at length three.
- `AcpFormal/Validation.lean`: the frontier half of the kernel's validation layer plus the guarded transition — `InFrontier` (fuel closure over `children ∪ copyOf`), `LegalPart`/`Legal`, `Decomposes` with `no_decomposes_of_uncovered` / `decomposes_of_legal` / `decomposes_nonempty` / `decomposes_empty` / `decomposes_sound` / `decomposes_safe`, and the guard lemmas: `DuplicateCopy` implied by disjointness plus non-empty parts, `SelfCopy`/`CopyOutsideFrontier` as `Legal` preconditions, `CopyWithSources` load-bearing (`copy_with_sources_widens`), and `empty_part_uncovered` stating the `UncoveredBlock` rationale (§*Version 2c*).
- `AcpFormal/CalibrationValidation.lean`: 30 `by decide` witnesses for the guards, the guarded transition and the disposition translation (widening copy, self-copy, frontiers, empty part, a refused empty-intersection plan, its accepted nonempty twin, the empty frontier still stepping to `Unfold`, the accepted overlapping-provenance case and its negative twin, and carried-versus-explicit dispositions agreeing).
- `AcpFormal/Family.lean`: the consuming family — `FrontierPart.children`, `partProv` over consumed children, `consumes`/`handOver` (the model form of the kernel's `claim`), `Claimed`/`LegalF`/`DecomposesF` with `no_decomposesF_of_unclaimed`, the explicit-disposition layer `Admissible`/`Claims`/`LegalD`/`DecomposesE`, copy non-invention, and `decomposesF_iff_decomposes` showing the childless `Decomposes` of §*Version 2c* is exactly the `children = []` instance. Audited at the §*Version 2d* revision: the tree then reported 326 declarations, none depending on `Classical.choice`, `sorryAx` or `native_decide` (§*Review round*). Later modules raised the total — see §*Version 2e* for the current count.
- `AcpFormal/CalibrationFamily.lean`: witnesses for the consuming family — a plan whose second part takes nothing by redistribution and everything through the child it consumes, the hollow-part refusal, the childless bridge, and the withdrawal case where a caller who withdraws every message strands a part and so has no legal explicit decomposition.
- `AcpFormal/FamilyProps.lean`: the transition properties of the consuming family (§*Version 2e*) — preservation (`decomposeAllP_sound`, `decomposesF_sound`), no invention on both routes (`decomposeAllP_cover_named`, `decomposeAllP_cover_carried`), exclusion stability (`decomposeAllP_excluded_stable`, `decomposeAllP_omitted`, `remap_omitted`), the action-set lemmas (`target_append`, `target_consumeMap`, `target_consumeActsFrom`, `target_decomposeActs_some`, `target_decomposeActs_of_ge`, `decomposeAllP_actions`) and the empty-frontier equivalence (`decomposeAllP_nil_eq_decomposeP`, `decomposesF_empty_eq_unfold`). 17 theorems.
- `AcpFormal/ReconcileProps.lean`: where the reconciliation invariant holds — `Complete`, `reconciledK_iff` (`ReconciledK ↔ Reconciled ∧ Complete`, axiom-free), the exact `reconcileWith` cover law (`reconcileWith_gap_cover`, `reconcileWith_retain`, `reconcileWith_omitted`), the choice-free per-message completeness criterion (`reconcileWith_complete_iff`) and its preservation (`complete_reconcileWith`, with `Complete` as an explicit premise). 7 theorems.
- `AcpFormal/Cost.lean`: the abstract cost vector — `Work { ids, statusWrites, coverRewrites }`, `idsIssued`/`statusWrites`/`coverRewrites`/`work`, and their exact values for `decomposeP`, `decomposeAllP` and `unfoldP` (`idsIssued_decomposeP = parts.length`, `statusWrites_decomposeP = 1`, `statusWrites_decomposeAllP = (consumeActs parts).length + 1`, `coverRewrites_le_hist`, `coverRewrites_nil = 0`, `work_single_part`) — plus the **total** cover-rewrite count `coverMoves`/`movedCover` over all three families (redistribution, withdrawal, consumed parent) with `coverMoves_le_hist` (counted once per message, bounded by the history length) and `coverRewrites_le_coverMoves` (`coverRewrites` is the redistribution component, hence a lower bound). Counts commit-time effects only — not time, bytes or fsyncs. The `coverMoves` section is built and its probe D23 executed in the recorded run; `coverRewrites`/`work` are unchanged.
- `AcpFormal.lean`, `lakefile.toml`, `lake-manifest.json`, `lean-toolchain`: self-contained Lean project, pinned to 4.19.0 with no Mathlib dependency.
- `rust-probes/probes_calibration.rs`: six executable Rust calibration tests against the pinned source.
- `rust-probes/probes_decompose.rs`: twenty-six executable Rust tests against the kernel's decomposition and reconciliation implementation. **All twenty-six were executed** on the snapshot recorded in §*Executed Rust correspondence* (`test result: ok. 26 passed; 0 failed`), including `reconciliation_follows_the_consumed_parent_edge` (D21), `a_consumed_child_never_survives_without_its_parent` (D22), `every_cover_that_moves_is_counted_once` (D23), `a_retired_child_is_refused` (D24), `the_same_child_cannot_be_consumed_twice_in_one_proposal` (D25) and `a_cleared_cover_leaves_an_explicit_gap_not_a_retained_message` (D26).
- `rust-probes/excludep_state_machine.rs`: generated reachable-operation harness, property checks and per-run counts; accepts `ACP_SM_SEEDS` and `ACP_SM_STEPS`. **Domain boundary:** its generator issues only `Fold`, `FoldRange`, `Unfold`, `Restore`, `Refold` and `Exclude` — never `Decompose` — so no generated state contains a copy edge, and the exclusion property it explores is the copy-free one. Its provenance oracle now traverses `copied` as well as `children` (an independent reading of the kernel's block records, not the kernel's own `transitive_sources`), so the model is right for any state a copy could reach; the discriminating copy-edge case is exercised instead by `copy_edges_stack_and_exclusion_closes_over_them` in `rust-probes/probes_decompose.rs`. Extending the generator to `Decompose` remains unmeasured. **Re-executed** after the oracle fix in the recorded run: `ACP_SM_SEEDS=400 ACP_SM_STEPS=60` → `test excludep_is_accepted_and_matches_the_model ... ok`, `test result: ok. 1 passed; 0 failed`, 24,000 renderable steps, no counterexample.
- `SHA256SUMS`: content hashes for this checkpoint's source/test/config files (not including the report or hash list). The list always describes the files **as they stand**, and every file it names is the one that was built and run for the results in §*Executed Rust correspondence*: the tree was rebuilt from these bytes (17 lake steps for 15 built modules: the umbrella `AcpFormal` plus the fourteen modules, including `AcpFormal/FamilyProps.lean` and `AcpFormal/ReconcileProps.lean`) and all twenty-six probes were executed from the uploaded copy of `rust-probes/probes_decompose.rs`, whose hash the table records.

## Findings from the mathematical model

The statements below are **theorems of the abstract Lean definitions**, not unconditional theorems about all Rust execution paths.

1. **Projection membership:** `render_msg` and `render_sum` characterize membership of verbatim-visible messages and emitted summaries. They do **not** prove multiplicity, ordering, text equality, or full `Rendered`-sequence equality.
2. **Coverage monotonicity:** `cover_monotone` and `rendered_monotone` show that, for a pre-existing block, newly acquired covers are impossible under the model's `entry`/`remap` semantics. This even holds for arbitrary abstract proposals because the proof uses no validation predicate. Inert blocks remain nonrendering.
3. **Exact unfold effects:** `unfold_visible` states that a carry-all unfold exposes exactly the block's covered, non-retained messages. `unfold_rendered` removes only that block from the rendered-summary set. Retirement is irreversible in the represented lifecycle.
4. **Restricted range round-trip:** `range_roundtrip_iff` derives when childless `FoldRange` followed by unfold restores verbatim visibility, under the stated `CoversBelow` premise. It is not full projection equality and does not apply unchanged to arbitrary explicit-source `Fold`.
5. **Structural exclusion:** `Safe E S` treats `E` as an **independent** set of exclusion obligations; it is not inferred from the current `omit` flags. `Safe` forbids excluded messages verbatim and forbids rendered blocks whose *declared transitive provenance* intersects `E`. `sound_preserved` and `safe_preserved` provide inductive preservation under explicit hypotheses.
6. **Constructive repeated establishment:** `establish_invariant` proves that, from `Safe ∧ Sound ∧ Bounded`, the modeled `excludeP` establishes exclusion for an additional message while preserving all three properties. The result can be reapplied. It does not prove Rust `prepare`/`accept` always succeeds.

The reported Lean build passed with no `sorry`, no `native_decide`, no `Classical.choice`; `#print axioms` dependencies are only `propext` and `Quot.sound`. The original proof-execution environment is not included; this archive preserves source and a Lean toolchain pin for independent reruns. LAS reportedly classified the project `accepted_with_extra_trust` because inductives/recursors and unreferenced compiler-generated `_elambda_N` constants were flagged; that LAS output is a **classification limitation**, not an additional dependency proven for the listed theorems.

**Re-verification, 2026-11-04.** The full project (all eight build targets) was rebuilt from these sources with Lean 4.19.0 (`commit 6caaee842e94`) / Lake `5.0.0-6caaee8`, in an isolated Debian container with no Mathlib and no network access during the build: `lake build` → `Build completed successfully`, no warnings. `#print axioms` was rerun for the 17 load-bearing declarations listed in §*Version 2* below; every one reported `[propext, Quot.sound]`. `grep -n "sorry\|admit\|native_decide\|Classical\."` over `AcpFormal/` matches two docstring lines only.


## Version 2: atomic caller-directed frontier decomposition

**Status and calibration limits (read first).** This section is proved against the abstract model; the *cross-language* calibration is the executed one in §*Executed Rust correspondence*, not a reading. The historical situation matters for how the rest of this section should be read: when the v2 text was first drafted (against `94c7090` and the v1 pin `a981479`) the Rust tree contained no `copy_of` and no frontier decomposition (`grep -rn "copy_of\|CopyOf\|frontier"` over `*.rs`/`*.md`/`*.toml` returned nothing), so at that time there was no compiled behaviour to calibrate against. That is no longer the state: the operation exists in the calibrated snapshot (`Op::Decompose`, `FrontierPart`, `Retired(Decomposed { into })`), twenty-six probes run green (including D21 the consumed-parent reconciliation edge, D22 the invariant behind its missing-parent half, D23 the total cover-rewrite count, and D24–D26 the child rules and the post-reconcile ledger) against it, and every claim below is either a Lean theorem about the model or a measured statement about that snapshot. The API shape formalised here is the kernel owner's specified v2 shape, relayed through the orchestrating session: `Op::Decompose { block, parts }` with `part.copy_of : Option<BlockId>`, coverage `A_i = current covers(target) ∩ provenance(member)`, rejection of overlapping **full** `A_i` even when withdrawn, automatic redistribution by default, dispositions that may withdraw but not invent, empty `parts` accounting-equivalent to Unfold, and `copy_of` edges retained and traversed by provenance, exclusion, recovery and reconciliation. Nothing below is evidence about a Rust implementation that does not exist; it is evidence that the specified semantics is internally consistent and that each promised property follows from stated preconditions.

### Model extension

- `NewBlock.copyOf : Option Nat` and `structure FrontierPart { sources : List Msg; copyOf : Option Nat; children : List Nat }` — the `children` field was added in §*Version 2d*; when this section was written the part had only `sources` and `copyOf`, and the childless family it describes is the `children = []` instance (§*Version 2d*, `decomposesF_iff_decomposes`); `Block.copyOf` stores the edge durably, alongside `children`, so recovery/exclusion/reconciliation can traverse it.
- `provNew S nb = nb.sources ++ (copyOf part) ++ nb.children.flatMap S.prov`, with `partProv S pt` defined identically for a frontier part. A copy's provenance is **inherited from its corresponding frontier member**, never recomputed from `children`; therefore a copy does not re-consume children, and material already folded into the member appears only through the member's frozen `prov`.

### Laws (all machine-checked, no `sorry`)

1. **Atomicity.** `decompose_next`: one commit adds exactly `parts.length` blocks. `target_decompose_none`: the proposal's only action target is `b`, so no part can be unfolded or consumed by the same step; copies are not actions. `decompose_copy_children`: every fresh copy has `children = []`. `decompose_copy_edge`: the durable `copyOf` edge names the member index, and `decompose_copy_prov` gives the copy the member's provenance.
2. **Coverage split, never invention.** `cov S b` is the set of messages currently covered by `b`; `partA S b pt = cov S b ∩ partProv S pt` is the kernel's `A_i`. `partA_subset_cov` and `partA_subset_prov` show a copy can only receive covers the replaced block already held *and* that lie in the member's provenance. `owner_complete`: every message with an owner lies in that owner's `A_i`. `decompose_entry_some`, `decompose_entry_none` and `decompose_cover_cases` characterise the post-state: each message is either covered by a fresh copy `S.next + i` (with `owner = some i`) or keeps exactly its previous cover, which is then not `b`. Withdrawal is therefore expressible (an explicit `drop` set, or simply no part whose provenance contains the message — which the copy semantics turns into the Unfold outcome), while invention is not: `decompose_no_invent` requires the modelling hypothesis `CoversBelow S` (all pre-existing covers are below `S.next`), and `invent_not_sound` — via the general `not_sound_of_binding` — proves the negative direction: binding a message to a copy whose provenance omits it breaks `Sound`.
3. **Disjointness of the intersections, not of the provenance.** `DisjointA S b parts` states that the full `A_i` are pairwise disjoint, even if some `A_i` are later withdrawn. `disjoint_home_unique` derives that under `DisjointA` each covered message has at most one home, so `owner` is a function. Provenance itself is deliberately allowed to overlap: `d3` demonstrates two members whose provenance shares message 1 while `A_0 = [0]`, `A_1 = []`.
4. **Preservation.** `decompose_sound`: if every message bound to a copy lies in that copy's provenance, `Sound` is preserved. `decompose_safe`: if the pre-state is `Safe E` and no part's provenance contains an excluded message, `Safe E` survives the step — the exclusion obligation stays closed over copies. `unsafe_copy` is the matching witness that a copy carrying an excluded message is genuinely unsafe, so this closure is a condition to be checked, not an automatic guarantee.
5. **Empty frontier ≡ Unfold.** `decompose_empty_eq_unfold`: with `parts = []` the proposal is definitionally `⟨[], [.unfold b], fun _ => .carry⟩`, the same value `unfoldP b` builds; every Unfold law therefore applies verbatim, including `unfold_visible`, `unfold_rendered` and the `range_roundtrip_*` results.
6. **Identity and multi-generation closure.** `g1`/`g2`/`gr` calibrate a copy of a copy: provenance survives two generations unchanged (`gr.prov 2 = [0,1]`), the `copyOf` chain is recorded, and retirement of the intermediate member does not lose the grandchild's provenance. `dch`/`dch2` show a copy built over an already-consumed child list inherits the folded provenance without re-consuming anything. `d1dec`/`gr` show the decomposed member is retired by the same step while its copies retain `P`; `d3dec` shows a copied-from member that is *not* the decomposed block stays `active` — copying retires nothing by itself.
7. **Cost, as modelled — not a complexity theorem.** A decomposition adds `parts.length` blocks, one action, and stores the inherited provenance per copy (`|P(member)|` entries, not recomputed); `partA` costs `|cov S b| · |parts|` membership tests. Cost is proportional to the frontier, not to the sub-tree, and no child is re-consumed. These counts are statements about the model's data structures; they are not an asymptotic bound on the Rust implementation.

### Calibration cases (`AcpFormal/CalibrationDecompose.lean`, 43 examples)

`d0`–`d1` baseline summary; `d1dec` single-part decomposition of a two-message block versus `unfoldP` (rendered `[.sum 1, .msg 2]` vs `[.msg 0, .msg 1, .msg 2]`); empty frontier = Unfold; `d2` two parts with identical `A_i = [1]` → overlap, rejected by the predicate; `d3` disjoint `A_i` with overlapping provenance; `d1wd` withdrawal of one covered message; `g1`/`g2`/`gr` generation-2 copies and retired members; `dch`/`dch2` no child re-consumption; `dx`/`dxd` a member whose provenance is never rendered cannot hand covers to a copy (`partA = []`). Each case is a closed `decide` fact, so a change to `Model.lean` that alters any of these behaviours breaks the build.

### Correspondence with the Rust implementation (working tree, not committed)

The operation exists in the calibration snapshot named in §*Executed Rust correspondence*: `src/kernel.rs:241` `FrontierPart { sources, children, tier, summary, copy_of }`, `:268` `Op::Decompose`, `:331` `BlockAction::Decompose`, `:1115` retirement `Retired(Decomposed { into })`, `:1413` the plan branch, `:1482 redistribute`, `:1513 resolve_part`, `:1584 frontier_contains`, `:1855-1910` disposition resolution, defects at `:516-532`; durable round trip at `src/store/codec.rs:899/907/915`. This subsection is a **reading** of that code, with the line numbers of the artifact copy; the executable counterpart is §*Executed Rust correspondence*, which records the snapshot hashes, the commands run, the measured tests and every divergence found.

| Lean | Rust |
|---|---|
| `cov S b` filtered by `partProv S pt` (`partA`) | `redistribute`: `current` = accounting entries with `cover == Some(target)`, intersected with `pending_coverage(part)` |
| `DisjointA` over full `A_i` | `default.insert` collision → `Defect::FrontierOverlap`, computed before any disposition is consulted |
| `owner` | the `redistribute` map (`BTreeMap<MsgId, usize>`) |
| `decomposeP`'s `.set retain (some i)` | "kernel hands the frontier its own coverage"; `carry` on a covered message claims the default (`:1858-1861`) |
| `decomposeWithdrawP`'s `.omitted` | explicit disposition with `cover = None` and `carry = false` |
| `decompose_no_invent` | both `FrontierCoverInvented` arms: `default = Some expected` with `expected != index`, and no default but `parts.contains(&index)` |
| `decompose_sound`'s `hc1` | `CoverNotInSources` when `!coverage[index].contains(&msg)` |
| `provNew` / `partProv` | `pending_coverage` = sources ∪ transitive(`children`) ∪ transitive(`copied`) |
| `decompose_empty_eq_unfold` | `:1433-1437`: empty `parts` pushes `BlockAction::Unfold(target)`, documented as "same retirement, same accounting, same projection" |
| `gr` (retired member, copy keeps `P`) | `resolve_part` allows a retired source: "a copy declares provenance; it does not consume, claim or revive its source" |
| `g2` generation-2 copy | `frontier_contains` is a DFS over `children ∪ copied`: "Successive decompositions stack these edges" |
| `decompose_safe` / `unsafe_copy` | **no kernel counterpart**: the kernel does not maintain an obligation set `E`, so closure over copies is a caller-side condition, not an enforced property |

Where the bare **functions** are wider than the kernel — the guarded transition `Decomposes` of §*Version 2c* removes all four cases below, so a statement about bare `commit` never implies that the validator accepts a proposal:

- self-copy (`copyOf = some b` for the replaced block) is accepted by `commit`; the kernel rejects it (`SelfCopy`) and `LegalPart` excludes it (measured by probe D9);
- any earlier block may be named as `copyOf` by bare `commit`; the kernel requires membership in the replaced block's frontier (`CopyOutsideFrontier`) and `LegalPart` requires `InFrontier` (measured by D9);
- a copy part may also declare `sources` through bare `commit` (`partProv` concatenates); the kernel rejects that combination (`CopyWithSources`) and `LegalPart` requires `sources = []`, so provenance cannot widen past the member's (measured by D9);
- duplicate members are accepted when their intersections are empty; the kernel rejects duplicates outright (`DuplicateCopy`), and `Legal` excludes the case twice over — `A_i ≠ []` forbids the empty branch, `DisjointA` the overlapping one (`duplicate_copy_refuted`).

Where the *effect* differs: Rust `carry` on a message the redistribution owns means "take the default", while Lean `Disp.carry` on a covered message performs the Unfold withdrawal (`cover := none`). `decomposeP`/`decomposeWithdrawP` encode the default explicitly as `.set`, so the canonical proposals agree; an arbitrary Rust disposition list does not correspond one-to-one.

Where the model **abstracts away**: `tier` — the kernel's rule is a lower bound, `tier >= dependency.tier`, refused as `TierBelowChild` only when `tier < dependency.tier`, equality included — summary text
well-formedness (`check_summary`), epochs/`ForeignDependency`/`MissingDependency`, and
the message-list-equals-accounting-domain assumption behind `cov`. The retirement
*reason* is no longer abstracted: `Status` carries `decomposed (into : List Nat)` and
`Action` carries `split`, so a decomposition's parts are recorded and reconciled
against (v2b).

### What would still be missing after the kernel lands

- Execution for the one remaining path: `copy_of` edges across a durable round trip and crash recovery (the codec is read, and the kernel's own suite covers it, but no probe here runs it). Exclusion under a **later** unfold and the kernel's redistribution default compared against `owner` are now executed — see §*Executed Rust correspondence*.
- The kernel's validation layer (`prepare`/`accept`, refs, fences, base views, epochs, `check_recoverable`) is still outside the model, as in §*Findings* 1. §*Version 2c* models the **frontier** half of that layer and the nonempty/decompose acceptance condition as the guarded transition `Decomposes`; what stays outside is the rest of `prepare`/`accept`, which is not about decomposition at all.
- `DisjointA` is a Lean-side predicate, not the Rust validator: `decomposeP` does not reject overlap, it merely behaves correctly when the intersections are disjoint. A plan with overlapping `A_i` is something the model will happily commit.
- Tier, summary text and the message-list-equals-accounting-domain assumption remain out of scope (§*Version 2c* lists the guards that *are* modelled).

## Version 2b: reconciliation over `copy_of`

The kernel derives a drop set by iterating `block_invalidated` to a fixed point
(`src/kernel.rs:1246-1400`) and then removes those blocks, clears covers naming
them, and keeps retention and omission untouched. `AcpFormal/Reconcile.lean`
models exactly that, at the granularity needed for the closure property.

**Model.** A rewrite is a `Chg` record: the message ids whose sequence or
content changed (`msgs`), the full membership of the rewritten history (`live`,
in history order) and the grouping (`groupOf : Msg → Option Nat`). A block is
*invalid* (`Invalid S chg b`, an inductive least-fixed-point predicate) when it is
allocated and one of six conditions holds, each the Lean image of a rule in
`block_invalidated` (`src/kernel.rs:1318-1368`): one of its declared `sources` is
in `msgs`, is no longer live, or changed group (`sources`); a group occurring
among its sources no longer has the same membership in the rewritten history
(`groupShape`); one of its `children` is invalid (`child`); its `copyOf` member is
invalid (`copied`); the parent recorded in `status = .consumed p` is invalid
(`consumed`); or it is `status = .decomposed into` and one of the parts named in
`into` is invalid (`decomposed`). `Status` therefore gained a
`decomposed (into : List Nat)` constructor and `Action` a `split` action, so the
model records the same two-ended retirement the kernel does. `Reconciled S S' chg`
states the post-reconciliation shape: same history and grouping, retention
preserved message-by-message, dropped blocks gone and survivors unchanged, and
every surviving coverage naming a surviving block. `reconcileWith S D` is the
drop-set application; `reconcileWith_spec` shows any `D` agreeing with `Invalid`
satisfies `Reconciled`, and `invalid_iff` shows the relation is exactly the least
set closed under the six rules.

**Laws proved.**

1. *Closure, one edge.* A copy part with no sources of its own, no children, one
   `copyOf` edge and `status = .active` is invalid exactly when its member is
   (`invalid_copy_iff`). Under `Reconciled`, the two blocks survive or drop
   together (`reconciled_copy_closure`).
2. *Closure, transitive at any length.* Copy edges compose to a chain of any
   length: `CopyChain` is the inductive reachability predicate, and
   `invalid_copy_chain` proves that invalidating the foot of a chain invalidates
   every block above it — with no shape hypothesis, because `Invalid.copied`
   fires on the edge alone. Under the shape condition that makes the converse
   true (every link a pure active copy, `CopyChainP`), `invalid_copy_chain_iff`
   upgrades that to an equivalence, and `reconciled_copy_chain_iff` turns it into
   the all-or-nothing drop statement for reconciled states.
   `reconciled_copy_drop_chain` is the unconditional one-directional form. The
   two-generation lemmas `invalid_copy_gen2` and `reconciled_copy_chain` are now
   instances rather than the whole story, and
   `AcpFormal/CalibrationReconcile.lean` carries a three-edge witness (`cc3`,
   `cc_chain`, `cc_chainP`).

   *What is proved and what is measured.* The arbitrary-length statement is a
   theorem about the model, for every chain length, and it is **not** a claim that
   the kernel's reconciliation loop is step-equivalent to `CopyChain`. Two lengths
   are measured against Rust: length 1 by
   `rust-probes/probes_decompose.rs::reconciliation_closes_over_copy_edges`, and
   length 2 (three generations, two copy edges) by the kernel suite's
   `tests/frontier.rs::a_chain_of_copies_drops_with_the_material_at_its_root`,
   which drops `left`, `first`, `second` and both wrapping rollups on a rewrite of
   message 0 (28-test kernel-frontier run, `0 failed`). Length 3 exists only as the
   Lean witness `cc3`. So: general theorem, two measured lengths, no universal
   correspondence claim.
3. *No invented coverage.* A surviving coverage never names an invalid block
   (`reconciled_cover_valid`); nothing invalid keeps a summary in the projection
   (`reconciled_summary_of_survivor`).
4. *Retention is untouched.* Verbatim visibility is invariant under
   reconciliation (`reconciled_visible_iff`) — reconciliation drops blocks, it
   never changes what a message *is*.
5. *Decomposition parts inherit the member's status.* For a part with
   `sources = []` and `copyOf = some c`, the block the decomposition allocates for
   that part is invalid exactly when `c` is (`decompose_copy_invalid_iff`, via
   `decompose_copy_blocks`). This is the composition of the v2 decomposition with
   v2b reconciliation.
6. *A decomposed block drops with its parts.* A block retired as
   `status = .decomposed into` is invalid as soon as any `p ∈ into` is invalid
   (`Invalid.decomposed`), which is the kernel's rule (2). Because the parts carry
   the `copyOf` edges (law 1), the chain closes: a rewrite of a message the
   original block covered drops that block, the part that copies its member, and
   the retired block that names the part. `CalibrationReconcile.lean` proves the
   positive chain (`Invalid dpSplit (Chg.msgsOnly dpSplit [0]) 2`) and the negative
   counterpart for a rewrite that misses every source the copied member holds.

**Negative calibration.** `CalibrationReconcile.lean` builds a copy that also
declares a source — the shape the kernel refuses as `CopyWithSources` — and shows
the copy drops on its own while the block it copied survives. This is why the
kernel's refusal is load-bearing: drop the restriction and law 1 fails. The same
file contains a three-generation pure-copy chain (`g0 → g1 → g2`), the closure
through both routes (bottom-up `Invalid.copied` and `invalid_copy_gen2`), and a
`reconcileWith` application that removes the chain and clears the covers it owned
while retention is unchanged.

**Deliberately unmodelled, and why.** (a) Epochs, views, fences and the
`NotARewrite` rejection: the model starts from "a rewrite happened", so
`kept`-block epoch stamping has no counterpart. (b) Field granularity: a message
id is atomic, so a rewrite is described by the per-message verdicts in `Chg`
rather than by comparing `seq`, `content` and `group` field by field the way
`block_invalidated` rule (5) does; `msgs` is "the sequence or content changed",
`live` is history membership and `groupOf` is the group. The model cannot
distinguish a content edit from a sequence move — it can only say which messages
the rewrite touched. (c) A block name that points at a block that does not exist:
the kernel's "dropped or missing" collapses to "dropped" in the model, which is
sound while `Bounded` holds (no block at or after `S.next` is allocated).

**Both former gaps are modelled.** Earlier revisions of this report treated the
`Retired(Decomposed { into })` edge and the group-shape rule as unmodelled and
claimed only a sound under-approximation. `Status.decomposed`, `Action.split`,
`partsOf`, the `decomposed` and `groupShape` arms of `Invalid`, and the `Chg`
record close both: the Lean relation now has one rule per kernel rule, and
`invalid_iff` proves it is the least set closed under them. The two places where
the model is still deliberately weaker are the field granularity of a rewrite and
the epoch bookkeeping listed above; neither changes the drop set as long as `Chg`
is read as "these messages changed" and the state is read at the rewrite epoch.

The one-line statement is: **the Lean relation is the least fixed point of the
kernel's own six invalidation rules, over a model that treats a message id as
atomic and a rewrite as the set of ids it touched.** The proof of that claim is
`invalid_iff` plus the constructor list; the correspondence of each rule to its
kernel line is the table below.

| Lean `Invalid` arm | kernel `block_invalidated` rule |
| --- | --- |
| `sources` | (5) a declared source no longer matches the history on seq/content/group |
| `groupShape` | (6) a group's membership in the history changed |
| `child` | (3) a consumed child dropped |
| `copied` | (4) a copied block dropped |
| `consumed` | (1) the consuming parent dropped |
| `decomposed` | (2) a part of the decomposition dropped |

**Correspondence.** Each `Invalid` constructor mirrors one rule of
`block_invalidated` (table above); the rules are ordered the same way and the
closure is a fixpoint in both cases. That is a statement about the *model's*
closure, proved by induction over `CopyChain` for a chain of any length; it is not
a proof that the kernel's loop takes the same steps. The execution-linked
counterparts are: `rust-probes/probes_decompose.rs`
(`reconciliation_closes_over_copy_edges`), which performs a real epoch rewrite and
one `Host::reconcile` over a **single** copy edge per copy — the length-1 instance
of `invalid_copy_chain`; the kernel suite's
`tests/frontier.rs::a_chain_of_copies_drops_with_the_material_at_its_root`, which
reconciles a **two-edge** chain across three generations
(`left → first → second`, with two rollups in between) and drops all five blocks
on a rewrite of the foot's material — the length-2 instance; and the sibling tests
`reconciliation_drops_copies_with_what_they_copied` and
`reconciliation_keeps_a_decomposition_whose_parts_survive`. The first two are
*kernel-measured*; the correspondence between them and the Lean theorems is
asserted, not derived, and no comment here should be read as licence to skip the
kernel suite: the limitation of this directory is **26 probes only**, not an
absence of executable chain evidence.

*Provenance of those kernel-suite citations.* The chain test and the 28-test run
behind it come from the fixture tree
`/mnt/vault/system/Meta/reports/acp-rust-oc2/fixtures-e2e-20261104-final-6/` (its
`receipts/2-kernel-frontier.json`), which is **later** than the snapshot hashed in
§*Executed Rust correspondence* and is cited by test name only: it is evidence that
the kernel suite exercises a two-edge chain, not a recalibration of this
directory's line numbers or digests, which remain those of the hashed copy.

## Executed Rust correspondence

The decomposition and reconciliation probes have been **executed** against a fixed
kernel snapshot, not just read. Snapshot: `/root/frontier-12` in CT104, the kernel
owner's own tree at the state that reported 376/376 green. Delivered as one extra
test file, run, then removed from that tree; the probe source stays in this
directory so the run is reproducible.

| file | sha256 |
| --- | --- |
| `src/kernel.rs` | `f7d83d71e8a413667fb9549f79a9a36b8760fb779576c0341807a5f1f1cf4006` |
| `src/kernel/fold.rs` | `7fe683b527f7f1ca7020b8243721b2acd1ad4ec6c77c6773ff0f5abe8e91a1de` |
| `src/store/codec.rs` | `604410022d26b9f363fffecffe0f1fcec40b414c0f8cee68481033c52576551a` |
| `src/journal.rs` | `a9df6044112303823c76ca0d0dc614cf7ed5f456e6312f86240f81312edebedb` |
| `src/history.rs` | `653295526bacb333f8b0498de5469043df5eeff7c617bec2c618a339bde8c8a0` |
| `tests/frontier.rs` | `e67d0d34b832abd6cb1f1084695f7214ac2d068e27e71f39ef7157a1b65dd203` |
| `Cargo.toml` | `bd0ded61a4923e517baaf46f158f50c5b4d50c6d192181add97d053f0eb74f09` |
| `probes_decompose.rs` — the probe file as it stands here: `rust-probes/probes_decompose.rs` in this directory. Includes D1–D26. The run below was made from the byte-identical copy uploaded to `tests/probes_decompose.rs`; both files were hashed on this digest immediately before the run | `dcfd5eafe4acf963a0593d87fc263b8abf6896e3e65d4027e5f9701363ee0f83` |

Command (from the snapshot root, offline, shared target dir):

```
cp <this dir>/rust-probes/probes_decompose.rs tests/
cargo test --offline --test probes_decompose
```

Result: `test result: ok. 26 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out`
(`finished in 0.01s`), and the uploaded `tests/probes_decompose.rs` was checked with `sha256sum` to be
byte-identical to `rust-probes/probes_decompose.rs` before the run, so the hash above identifies
exactly what was executed.
Every test and what it measures on the real kernel:

| test | measured claim |
| --- | --- |
| `decompose_covers_equal_the_intersection_with_part_provenance` | after the commit, each message's cover is exactly the part whose provenance contains it; `Retired(Decomposed { into })` names the created blocks; a copy's `copied` is `[member]`, `children` empty, transitive sources equal the member's, and the member's own status is unchanged by the decomposition |
| `intersections_are_disjoint_while_provenances_overlap` | (a) a part whose intersection is empty is **refused** as `Defect::UncoveredBlock { index: 0 }` with no coverage or id allocation change — the kernel side of `Acp.no_decomposes_of_uncovered`; (b) when both parts inherit something and the intersections overlap, the plan is refused as `FrontierOverlap { msg, first: 0, second: 1 }` |
| `full_intersection_overlap_is_refused_even_when_a_disposition_withdraws_it` | overlap of the *full* intersections is rejected before dispositions are consulted; coverage and `next_block` unchanged |
| `a_withdrawing_disposition_removes_the_redistributed_cover` | an omit disposition on a redistributed message clears its cover, leaves it unrendered verbatim and inside no summary |
| `a_disposition_may_not_move_or_invent_frontier_coverage` | both arms: moving a redistributed message to another part and minting a cover the replaced block never held are refused as `FrontierCoverInvented` |
| `empty_frontier_matches_unfold` | empty parts allocate nothing, produce identical covers, verbatim slots and summary slots, and record `Retirement::Unfolded` exactly like `Op::Unfold` |
| `copy_edges_stack_and_exclusion_closes_over_them` | a generation-2 copy inherits through the part; a bare `Op::Exclude` of a message still in a copy's provenance is refused as `ProjectionError::ExcludedProvenance`, and the same proposal that retires the holder is accepted and removes the message from the projection |
| `reconciliation_closes_over_copy_edges` | after a real epoch rewrite of one message, `Host::reconcile` invalidates the copy of that message, keeps the independent copy, and drops coverage without touching retention — **one copy edge per copy**, so this is the length-1 case of `invalid_copy_chain`, not a chain |
| `cost_is_one_commit_and_one_block_per_part` | one commit and one block per part; a refused plan allocates nothing; the cover map changes exactly on `covers(target) ∩ ⋃ provenance(parts)` |
| `exclusion_after_a_later_unfold_still_closes_over_copies` | the exclusion obligation is refused while a copy still declares the message and accepted once that copy is unfolded in an earlier commit — closure across proposals rather than within one |
| `automatic_redistribution_matches_explicit_redistribution` | decomposing with no disposition that names a part produces exactly the cover map of an explicit redistribution, and the created ids agree — the kernel's default is the model's `owner` |
| `copy_guards_refuse_self_outside_frontier_and_extra_sources` | `SelfCopy`, `CopyOutsideFrontier` and `CopyWithSources` are each refused, and no refusal allocates a block or moves `next_block` — the three `LegalPart` preconditions are measured, not only read |
| `empty_intersection_is_refused_and_nonempty_is_accepted` | the plan with a part that would take over nothing is refused as `Defect::UncoveredBlock { index: 0 }` and allocates no block and no id; the same plan shape with a part that takes one message is committed, the message's cover moves to the created block and the retirement names it — the measured counterpart of `Acp.no_decomposes_of_uncovered` and `Acp.decomposes_of_legal` |
| `copy_of_a_member_with_children_inherits_transitive_provenance` | a copy part whose member consumed two leaves inherits the member's transitive provenance (both grandchildren), keeps `children` empty, records `copied == [member]`, and takes the member's whole coverage |
| `overlapping_provenance_outside_coverage_is_accepted` | two copy parts whose provenances share a message *outside* the replaced block's coverage are accepted: each takes its own disjoint share, the shared message stays with its original holder — the kernel side of `Acp.disjointA_pair` / `Acp.Legal sO` |
| `overlap_inside_coverage_is_refused` | moving the shared message inside the replaced block's coverage makes the full intersections overlap, and the plan is refused as `FrontierOverlap` — the negative twin of the accepted case |
| `child_consuming_part_may_take_nothing_from_redistribution` | a non-copy part with `sources: []` that consumes an active leaf is accepted with an empty intersection, because the carried messages of the consumed leaf claim it; the created block records `children == [leaf]` and the leaf retires as `Consumed(created)` — the family `AcpFormal/Family.lean` models as `DecomposesF` (§*Version 2d*) |
| `part_claimed_by_neither_redistribution_nor_a_consumed_child_is_refused` | three arms: a part with no sources, no children and no `copy_of` is refused structurally as `EmptySources { op: 0 }`; a part whose messages are all withdrawn is refused as `UncoveredBlock { index: 0 }` with no block and no id allocated; the identical plan carrying dispositions commits. Measures that refusal is about the claim, not the plan's shape, and that withdrawal may not strand a part |
| `reconciliation_follows_the_decomposed_edge` | a decomposed block is invalidated when one of its own parts is invalidated: after a real epoch rewrite of a message inside the first part's sources, `Host::reconcile` reports the created part block and its `Retired(Decomposed { into })` holder as `invalidated`, while the untouched sibling part is `kept` — the kernel side of `Acp.Invalid.decomposed` / `reconciled_copy_closure`'s decomposition arm |
| `a_consumed_childs_messages_reach_their_part_by_carry_not_by_naming` | two arms: naming the consuming part for a message the replaced block never covered is refused as `Defect::FrontierCoverInvented { msg, index: 1 }` with no block and no id allocated; the same plan with carried dispositions commits, the consumed leaf's messages land on the consuming part (`status(leaf) == Retired(Consumed(created))`) and the replaced block's own coverage lands on the other part — the kernel side of `Acp.Admissible`/`Acp.Claims` using `owner`, not `handOver` (§*Review round*, F1) |
| `reconciliation_follows_the_consumed_parent_edge` | a parent that consumes a child and then drops on a source rewrite the child never held takes the child with it: after rewriting message 2 (a source of the parent, never of the child) `Host::reconcile` reports **both** blocks as `invalidated` and keeps the unrelated block — the kernel side of `Acp.Invalid.consumed`. The child reaches that verdict through its parent, not through its own sources, which is the case the plain `children` rule cannot produce. The model witness is `cpa`/`cpb` in `AcpFormal/CalibrationReconcile.lean` (`Invalid cpb (Chg.msgsOnly cpb [2]) 0` built from `Invalid.sources` on the parent plus `Invalid.consumed`) |
| `a_consumed_child_never_survives_without_its_parent` | After any reconciliation no surviving block is `Retired(Retired::Consumed(p))` with `p` absent: the scenario reconciles once with the consumed pair live (an unrelated rewrite) and once with the parent dropped, scanning `state.blocks` each time. Guards the invariant behind the consumed rule's second disjunct, which no public transition can produce (`src/kernel.rs:1278`, `:1254-1268`, `:2160-2172`); model side `Acp.reconciled_consumed_parent_live` |
| `every_cover_that_moves_is_counted_once` | Executed green in the recorded run of this file. The total cover-rewrite count, calibrated on one plan: captures `Host::covers()` before and after a decomposition that consumes one block and redistributes nothing, and finds all four messages' covers changed — the consumed block's two through `Fate::Parent`, the replaced block's two through withdrawal — each once. That is `Acp.coverMoves cmBase 1 [⟨[], none, [0]⟩] = 4` with `coverRewrites` of the same plan `= 0`, so the redistribution count is strictly a lower bound and the total is real work the kernel performs. Model side: `Acp.coverMoves`, `Acp.coverMoves_le_hist`, `Acp.coverRewrites_le_coverMoves` |
| `a_retired_child_is_refused` | Executed green in the recorded run. A part declares `children: [c]` where `c` is live in the epoch but already retired: `check_children` (`src/kernel.rs:1766-1789`) accepts only `Some(b) if b.is_active()` and answers `Defect::RetiredChild { op: 0, block: c }`, with no block and no id allocated. The model's `Acp.LegalF` bounds a child only by `c < S.next`, so that earlier family accepts this plan — the kernel rule is `Acp.LiveChild`, and `Acp.LegalK` is `LegalF` plus it. Model witness: `Acp.FamilyExamples`'s `¬ LiveChild fUsed 1` |
| `the_same_child_cannot_be_consumed_twice_in_one_proposal` | Executed green in the recorded run. Two parts of one proposal each declare the same live child (with distinct sources, so the plan is not refused earlier for source overlap): one `consumed` map spans the whole proposal (`src/kernel.rs:1385`, `:1784-1786`), so the second insertion is `Defect::DuplicateChild { op: 0, block: c }` and nothing is allocated. Model: `Acp.NoDupChild` (per-part `Nodup` plus cross-part disjointness); witness `Acp.FamilyExamples`'s `¬ NoDupChild [⟨[], none, [0]⟩, ⟨[], none, [0]⟩]` |
| `a_cleared_cover_leaves_an_explicit_gap_not_a_retained_message` | Executed green in the recorded run. Two different things are called "the default", and the kernel keeps them apart. (i) `accepted` reads an absent entry as retained (`src/kernel.rs:1239-1241`), which is what a message no commit ever covered carries — measured here on message 2, `retained() == Some(&true)` while it renders verbatim. (ii) A message whose summary is invalidated is **not** that case: `reconcile` clears the cover of the dropped block and deletes the now unretained, coverless, unomitted entry (`:1292-1300`), and `projection` then refuses the gap outright with `ProjectionError::Unaccounted(m)` (`:700-712`) instead of re-reading it as retained. Re-projection (bootstrap or recovery) is what supplies the default again, and that is outside one live host's transitions. Model: `Acp.ReconciledK` states the kernel's post-reconcile invariant over *surviving* entries and `Acp.reconciledK_visible_of_cover_none` turns it into `Visible`; the model's `reconcileWith` keeps the entry with `retain := false` rather than deleting it, so the model's own output fails `ReconciledK` — `Acp.not_reconciledK_of_unretained_coverless`, witness `rk0` in `AcpFormal/CalibrationReconcile.lean`. That is a recorded difference in the ledger, not in the summary: neither side presents the message as silently covered |
### Overlapping provenance with disjoint coverage

The frozen design allows the two provenances to overlap; only the *coverage handed over* must be
disjoint. The model has both halves:

- `disjoint_home_unique` (disjoint intersections force a unique covering part) and
  `disjoint_nested_implies_empty` (if one part's provenance is nested in another's, one of the
  two intersections must be empty — so the other part has no legal successor at all).
- An **accepted** case where the provenances genuinely overlap: in
  `AcpFormal/CalibrationValidation.lean`, block `A` covers `0` with provenance `{0, 2}`, block
  `B` covers `1` with provenance `{1, 2}`, and the replaced block `R` consumes both, so
  `C(R) = {0, 1}`. The intersections are `{0}` and `{1}` — nonempty and disjoint — although
  message `2` is in both provenances, because it is not in `C(R)`. `Legal sO 2 [o0, o1]` and
  `Decomposes sO 2 [o0, o1] (commit sO (decomposeP sO 2 [o0, o1]))` hold, via the general
  lemmas `disjointA_pair` (a two-part frontier is `DisjointA` as soon as the two intersections are
  pointwise disjoint) and `legalPart_copy` (a source-less copy part is legal when its member is in
  the frontier and is not the replaced block).
- The negative twin is modelled too: widen `R`'s coverage to include `2` and both intersections
  contain `2`, so `DisjointA` fails and no `Decomposes` step exists.

The corresponding kernel behaviour is measured by probes D14 and D15 (§*Executed Rust
correspondence*): the accepted construction above commits with `0 → part 0`, `1 → part 1` and no
cover on `2`, and the widened twin is refused as `FrontierOverlap { msg: 2, .. }` with nothing
allocated.

### Dispositions: carried, explicit and default

`decomposeP` writes, for every message the redistribution owns, an explicit
`Disp.set retain (some i) omitted`. The kernel's carry, in the same situation, claims the default
part instead of withdrawing. The two agree as *translations*, not as an identity of encodings, and
the model now says exactly that:

- `carryAsDefault S b parts` is the disposition that carries off-target messages and states the
  default explicitly on-target ones; `decomposeP_disp_eq` proves
  `(decomposeP S b parts).disp = carryAsDefault S b parts`, with `carryAsDefault_owned` and
  `carryAsDefault_unowned` as the two read-off lemmas.
- `withdrawEntry` is the kernel's `withdraw` (`src/kernel.rs:2324-2329`: clear the cover, and
  retain the message iff it was neither retained nor omitted), and `split_withdraws` proves that
  the model's `remap` on a message whose block is replaced by a split lands exactly on
  `withdrawEntry` — the same three-way fate (`Dropped` / `Parent` / `Split`) the kernel computes.
- What is *not* proved is that a carry-only Rust plan and the model's explicit plan are the same
  encoding. The claim is the translation above plus the measured equality of their effects
  (probe `automatic_redistribution_matches_explicit_redistribution`, which now compares cover
  maps, retention and the rendered projection).

### How much of this is a claim about Rust

Two different things are being asserted, and the report keeps them apart:

- **Abstract translation theorem** (proved): every `Decomposes` step satisfies the coverage split,
  disjointness, non-invention, frontier and preservation laws, and its dispositions are the
  carried-plus-default translation of the kernel's rule.
- **Measured concrete cases** (executed): a finite set of proposals, on one hashed snapshot, whose
  accepted and refused outcomes agree with what the model predicts.

No universal Rust claim is made. `prepare`/`accept` are not formalised here, so nothing in this
report proves that *every* Rust commit corresponds to a `Decomposes` step; the probes can only
falsify, not establish, such a statement.

**Acceptance is modelled, not just explained.** The nonempty requirement is part of
the modelled transition: `Decomposes S b parts S'` requires every part to take over
something, so a plan with an empty intersection has **no legal successor** in the
model (`Acp.no_decomposes_of_uncovered`), which is the shape the kernel enforces with
`Defect::UncoveredBlock { index }` (`src/kernel.rs:1837-1842`, "A block nothing
covers is unreachable material"). What stays true — and is stated as a limitation
above — is that `decomposeP` and `commit` are total functions, so such a plan still
has a function image; every claim about legal steps goes through `Decomposes`. This
test is the executable counterpart of that pair of lemmas, on both the refused and
the accepted side.

**What the execution still does not cover.** `copy_of` across a durable round trip
and crash recovery: the codec paths are read (`src/store/codec.rs:899/907/915`), and
the kernel's own suite covers them
(`tests/frontier.rs::a_decomposed_state_survives_the_encoder_and_recovery`,
`the_previous_payload_encoding_still_decodes`), but no probe in this directory
executes them. Everything else listed above — overlap, disjoint shared anchors,
withdrawal, minting, empty frontier, retired source, multi-generation copy,
reconciliation and cost — is measured in this run.




## Version 2c: acceptance, and the four copy guards

**Claim provenance (read this first).** Three kinds of statement appear in this report and they are never interchangeable:

- **Lean theorem** — proved about the abstract definitions under `AcpFormal/`. It says nothing about Rust unless a correspondence argument is supplied separately.
- **Kernel-measured** — an executable probe result recorded in §*Executed Rust correspondence*, valid for the hashed snapshot only.
- **Source-reading** — a claim about what the Rust code does, supported by quoted lines, not executed by this campaign.

**Acceptance is a guarded transition.** Lean models acceptance with `Decomposes S b parts S'`, defined as `Legal S b parts ∧ S' = commit S (decomposeP S b parts)`. A plan with a part whose intersection `A_i = current covers(b) ∩ provenance(member)` is empty therefore has **no legal successor**: `no_decomposes_of_uncovered` proves `¬ ∃ S', Decomposes S b parts S'`, which is the model's form of the kernel's refusal in `prepare` with `Defect::UncoveredBlock { index }` (`src/kernel.rs:1837-1842`). Conversely `decomposes_of_legal` supplies a successor whenever every part takes something over, `decomposes_nonempty` reads the requirement back off a step, `decomposes_empty` keeps the empty frontier a legal step landing on `Unfold`, and `decomposes_sound`/`decomposes_safe` carry the decomposition invariants across the relation.

**What that statement is and is not.** Its scope is the family the *childless* relation describes. When this section was written, the model's `FrontierPart` was `{ sources, copyOf }` — no `children`, `summary` or `tier` — so every part it could describe consumed nothing, and for that family a redistributed default was the only way to be claimed: an empty intersection really did have no legal successor under `Decomposes`. That is history, not the current model. §*Version 2d* added `children` to `FrontierPart` and a consuming family — `handOver`, `Claimed`, `LegalF`, `DecomposesF`, with `Admissible`/`Claims`/`LegalD`/`DecomposesE` for explicit dispositions — and `decomposesF_iff_decomposes` proves that under `children = []` the two acceptance predicates coincide, so the childless relation is exactly the special case. Read the sentence above as scoped to `Legal`/`Decomposes`; the statements about parts that consume children are in §*Version 2d*, and no claim here says either relation accepts a plan the kernel refuses. The kernel's rule is weaker than "every intersection is nonempty": `check_accounting` (`src/kernel.rs:1813-1845`) refuses a pending block only when nothing claims it, and a part can also be claimed by a carried message whose current cover is a block the same commit consumes (`claim`, `src/kernel.rs:1855-1910`, `if let Some(parent) = consumed.get(&cover) { claimed.insert(*parent) }`). A non-copy part that consumes a separate active block `B` and carries `B`'s coverage is therefore accepted even with `A_i = ∅`, which the kernel owner confirmed with `a_part_may_take_its_coverage_from_a_block_it_consumes` (`tests/frontier.rs:349` in the snapshot hashed in §*Executed Rust correspondence*; `:348` holds the `#[test]` attribute, so the test *name* is the durable citation). That family was outside `Legal`/`Decomposes` as they stood at this section; it is now modelled by `LegalF`/`DecomposesF` (§*Version 2d*) and is also **measured** by probe D16 `child_consuming_part_may_take_nothing_from_redistribution`, which builds exactly that plan (one part with `sources: []`, `children: vec![c]`, carrying a consumed leaf's coverage) and passes on the hashed snapshot. No claim in this report says every part of a legal kernel decomposition takes something over; the nonempty condition is a conjunct of `Legal`/`LegalF`, where `Claimed` is the general form and `A_i ≠ []` the childless one.

The underlying functions stay total: `decomposeP` and `commit` are defined on every plan, so an *unguarded* `commit` of a plan with an empty intersection still exists as a function value — it allocates a block that covers nothing, the "unreachable material" the kernel refuses. `empty_part_uncovered` proves that rationale; `no_decomposes_of_uncovered` is what removes the plan from the legal transition. Every statement in this report that relates a model step to a Rust commit uses `Decomposes`, never bare `commit`. `Legal` requires, per part:

| Guard | Kernel defect | Model treatment | Status |
|---|---|---|---|
| non-empty intersection | `UncoveredBlock` | `no_decomposes_of_uncovered`: such a plan has no `Decomposes` successor; `empty_part_uncovered` shows the block would cover nothing | **modelled as acceptance** in `Decomposes`. **Measured**: probe D10 sees `UncoveredBlock`, no block and no id allocated, and accepts the nonempty twin |
| duplicate `copy_of` | `DuplicateCopy` | `duplicate_copy_A` + `duplicate_copy_refuted`: two source-less parts copying the same member have identical `A_i`, so they either overlap (fails `DisjointA`) or are both empty (previous row) | **implied** by the other two conditions |
| `copy_of = Some(target)` | `SelfCopy` | `self_copy_prov` + `self_copy_takes_all_coverage`: the part inherits `P(b)` verbatim and takes all of `C(b)`; `self_not_in_frontier` shows `b` is not in its own frontier | **precondition**; the model would otherwise accept. **Measured**: probe D9 sees `SelfCopy` |
| member outside the frontier | `CopyOutsideFrontier` | `InFrontier` is membership in the fuel-computed closure of `children ∪ copyOf`; `frontierList_lt` gives the descent, `self_not_in_frontier` the irreflexivity | **precondition** in `Legal`. **Measured**: probe D9 sees `CopyOutsideFrontier` on a live sibling |
| copy part also declaring `sources` | `CopyWithSources` | `copy_with_sources_prov` + `copy_with_sources_widens`: provenance strictly widens past the member's | **load-bearing**; `LegalPart` forbids it. **Measured**: probe D9 sees `CopyWithSources` |
| empty intersection, part consumes a child | none — the part is claimed by the consumed child's coverage | `Legal`/`Decomposes` (this section) cover childless parts only; §*Version 2d* models the consuming family as `LegalF`/`DecomposesF`, where the claim may come from a consumed child | **modelled** in §*Version 2d*, and **measured**: probe D16 accepts such a plan (kernel test `a_part_may_take_its_coverage_from_a_block_it_consumes`) |

Read the table carefully:

- "Implied" means that a plan satisfying the other `Legal` conjuncts cannot trigger the duplicate check. It does not mean the kernel's check is dead code — it is a fast path that reports a specific defect before allocating ids.
- The child half of `CopyWithSources` (a part declaring `children` alongside `copy_of`) was, when this section was written, **not** expressible: `newBlockOf` set `children := []` on every fresh block. That is no longer true: `newBlockOf` now copies the part's `children`, and `LegalPart` carries the guard as its third conjunct (`∀ c, pt.copyOf = some c → pt.children = []`), so a copy part that declares children is refused by the model's own precondition as well as by `resolve_part` (`src/kernel.rs:1539-1541`). What stays outside: `tier` and `summary`, so `TierBelowChild` and summary-text rules still have no model counterpart — measured by probe D9 and stated in §*Version 2d*.
- `SelfCopy`, `CopyOutsideFrontier` and `CopyWithSources` are preconditions or load-bearing restrictions, not theorems about the kernel. Nothing in `AcpFormal/Validation.lean` proves that the kernel checks them at the right point or reports the right defect — that is **measured**: `copy_guards_refuse_self_outside_frontier_and_extra_sources` (probe D9) drives each guard on the hashed snapshot, asserts the exact `Defect` variant and that no block or id was allocated. What the probe does not establish is that the guard fires on every code path (only the plan path is exercised) or that the defect precedence matches the model's precondition ordering.
- `EdgesBelow` is stated as a hypothesis because the model's states are arbitrary functions `Nat → Option Block`; the kernel maintains it by construction (a fresh block only ever names older ids), but the type alone does not imply it.
- `Legal` constrains the *relation* `Decomposes`, not the functions: `decomposeP` and `commit` never consult it, so a plan that violates `Legal` still has a `commit` image — it is simply not a `Decomposes` step. The raw function lemmas (`decompose_sound`, `decompose_safe`, `decompose_cover_cases`, …) stay available and unconditional; every claim about *reachable* states goes through `Decomposes`.

Calibration for this section lives in `AcpFormal/CalibrationValidation.lean` (30 `by decide` examples): a legal copy part inheriting `[0, 1]`, a copy-with-sources part widening to `[2, 0, 1]` while `partA` stays `[0, 1]`, a self-copy part taking `[0, 1]`, `v1` with no frontier edges, an empty part allocating `⟨[], [], [], some 1, Status.active⟩` with no cover moving to it, the accepted overlapping-provenance case (`partA sO 2 o0 = [0]`, `partA sO 2 o1 = [1]`, message `2` in both provenances), carried and explicit dispositions agreeing (`carryAsDefault` on and off the redistributed set, `remap` on a split landing on `withdrawEntry`), and — for the guarded transition — `partA v1 0 ⟨[2], none⟩ = []` with `¬ ∃ S', Decomposes v1 0 [⟨[2], none⟩] S'`, a nonempty single part with `Legal`, its `Decomposes` step and moved cover, and `Decomposes v1 0 [] (commit v1 (unfoldP 0))` for the empty frontier.

## Version 2d: the consuming family

Version 2c bounded the acceptance statement to parts that consume nothing. That bound was too
narrow: the kernel also accepts a non-copy part whose intersection with the replaced block is
**empty**, provided the messages flowing into it through a child block it consumes in the same
proposal claim it. `AcpFormal/Family.lean` now models that family directly, and the childless
section of Version 2c is retained as its exactly-stated special case.

### What the kernel accepts

`check_accounting` (`src/kernel.rs:1813-1845`) does not test emptiness. It asks whether every
pending block is in `claimed`, the set filled by `claim` (`src/kernel.rs:1855-1910`) message by
message:

- no disposition and a redistributed default → the default part is claimed;
- no disposition and no default → `Defect::Unaccounted(msg)`;
- carry and a default → the default is claimed;
- carry without a default → if the message's current cover is a block this commit consumes, the
  **consuming** part is claimed; otherwise nothing is claimed;
- an explicit cover → validated against `coverage[index]`, refused as `CoverOutOfRange` when the
  index is not a part, and as `FrontierCoverInvented` when the replaced block never covered the
  message; the part is claimed only for a message in its declared coverage (`CoverNotInSources`
  otherwise).

Then `for index in 0..pending.len() { if !claimed.contains(&index) { return Err(Defect::UncoveredBlock { index }); } }`.
So the rule is *a part nothing claims*, not *a part that takes nothing*.

### What the model now proves

`FrontierPart` carries `children : List Nat`, a part's provenance is
`partProv S pt = pt.sources ++ (copyOf-part provenance) ++ pt.children.flatMap S.prov`, and the new
block records the part's children exactly once.

- `consumes parts c` finds the index of the part that consumes block `c`; `handOver S b parts m` is
  the model form of `claim`: the redistribution owner if the message is covered by the replaced
  block, otherwise the part consuming the message's current cover.
- `Claimed S b parts i := ∃ m, m ∈ S.hist ∧ handOver S b parts m = some i` is the model form of
  `claimed` membership, and `LegalF` is `(every part is LegalPart) ∧ (every part is Claimed) ∧
  (every child is below the id bound) ∧ (the replaced block is not its own child) ∧ DisjointA`.
- `DecomposesF` is that guard plus `commit` of `decomposeAllP`; `no_decomposesF_of_unclaimed` states
  that a part with nothing handed to it admits no target state, and `decomposesF_claimed` records
  that acceptance implies claimability.
- **Explicit dispositions are not folded into carry.** `Admissible S b parts d` says a named part
  must be the part the redistribution hands the message to; `Claims S b parts d i` says part `i` is
  claimed by an explicit disposition function; `LegalD` requires every part to be `Claims`-ed and
  the dispositions to be `Admissible`; `DecomposesE` is `LegalD` plus commit of `explicitP`.
  `no_decomposesE_of_unclaimed` is the kernel's `UncoveredBlock` read against an explicit
  disposition function: a caller who withdraws every message of a part strands it and has no legal
  decomposition, even though `Admissible` alone would have allowed those withdrawal values.
  `decomposesE_of_decomposesF` shows the derived dispositions are always a legal explicit choice.
- `decomposeP_disp_eq_handOver` states that with no consumed children the hand-over disposition is
  pointwise the childless one, and `decomposesF_iff_decomposes` states
  `DecomposesF S b parts S' ↔ Legal S b parts ∧ S' = commit S (decomposeP S b parts)` under
  `∀ pt ∈ parts, pt.children = []`. The whole of §*Version 2c* is therefore the childless case.

### Copy parts cannot invent coverage — now with children in scope

`LegalPart` is four conjuncts: a copy may not name the replaced block (`SelfCopy`), may not also
declare sources, **may not declare children** (`pt.copyOf = some c → pt.children = []`), and its
member must be in the frontier. The children half is a kernel rule with its own defect:
`resolve_part` refuses `!part.sources.is_empty() || !part.children.is_empty()`
(`src/kernel.rs:1539-1541`). So a copy re-consumes nothing and inherits only its member's
provenance, while a non-copy part may take messages outside the replaced block's coverage — by
consuming a child that holds them (probe D16), never by inventing a cover.
`duplicate_copy_A`/`duplicate_copy_refuted` were re-derived with the children conjunct in place.

### Calibration

`AcpFormal/CalibrationFamily.lean` holds the witnesses: the model state `fA` with two two-message
blocks, the plan `[pTake, pChild]` where `pChild = ⟨[], none, [1]⟩` takes nothing by redistribution
and everything through the child it consumes, the accepted `DecomposesF`/`DecomposesE` states, the
hollow-part refusal (`no_decomposesF_of_unclaimed`), the withdrawal case (no `DecomposesE` under
`fun _ => Disp.omitted`), the non-admissible naming of a part (`¬ Admissible fA 0 plan
(fun m => if m = 0 then Disp.cover 1 else Disp.carry)`), and the childless bridge.

On the kernel side, probe D16 `child_consuming_part_may_take_nothing_from_redistribution` measures
the accepting case (a part with `sources: []` consuming a live leaf is accepted, the leaf retires as
`Consumed(created)`, the created block records `children == [leaf]`), and probe D17
`part_claimed_by_neither_redistribution_nor_a_consumed_child_is_refused` measures the refusing side.

### Correspondence limits, stated plainly

1. **Naming versus carrying.** The kernel reaches a redistributed or child-carried cover by
   *carrying* a disposition and letting `claim`/`account_entry` decide; the model's `decomposeAllP`
   *names* the receiving part explicitly. The resulting states agree (measured by
   `automatic_redistribution_matches_explicit_redistribution`), but the disposition lists do not:
   that equal-state/unequal-encoding relation is asserted by `decomposeP_disp_eq_handOver` only for
   the cover map, not proved as a function of the whole proposal.
2. **`EmptySources` has no model counterpart.** The kernel refuses a part with no sources, no
   children and no `copy_of` before `check_accounting` runs. The model refuses the same plans
   through `Claimed`, so the verdict agrees while the reason does not, and a plan refused by
   `EmptySources` in Rust is refused by the model one rule later. This is a difference in *why*, not
   in which plans are accepted.
3. **Unmodelled part fields.** `tier` and `summary` are absent from the model, so the tier rule and
   summary-text rules are outside it. The kernel's tier rule is a *lower bound*, not a strict
   ascent: `check_tier_above_children` returns `Defect::TierBelowChild` only when
   `tier < dependency.tier`, so a part whose `tier` equals the tier of the member it copies, or of a
   child it consumes, is accepted (`tier >= copied tier`, equality included). The model has no tier
   field and therefore neither accepts nor refuses anything on that ground; strict ascent, if a
   policy wants it, belongs to the caller. On children the model is no longer merely hypothetical:
   `LegalF` requires `Claimed` and `c < S.next`, and `LegalK` (§*Third review round*) adds
   `LiveChild` and `NoDupChild`, matching `check_children`'s active-status and
   `DuplicateChild` rules; the epoch half of `check_children` (`ForeignDependency`) is still
   unmodelled. No theorem here says the model's child conditions *are* the kernel's dependency
   check — the correspondence is stated as modelled-plus-measured (probes D24, D25).
4. **Not modelled at all.** Ordering of the created ids beyond `S.next + i`, the tier lattice, and
   the interaction between consumed children and the `Decomposed { into }` recovery edges beyond
   what `Reconcile.lean` already covers.
5. **Copies of copies: theorem at every length, measurement at lengths 1 and 2.** `invalid_copy_chain`
   and `reconciled_copy_drop_chain` hold for a chain of any length, but nothing here proves that the
   kernel's reconciliation loop is *step-equivalent* to `CopyChain` — the kernel iterates a
   `BTreeSet`-ordered fixed point and the model inducts on a chain. Measured lengths are 1
   (`reconciliation_closes_over_copy_edges` in this directory) and 2 (the kernel suite's
   `a_chain_of_copies_drops_with_the_material_at_its_root`); length 3 is the Lean witness `cc3` only.
   The limitation of this directory is 26 probes, not an absence of executable chain evidence.

## Review round: the six findings, triaged against the kernel

An independent *static* review of commit `410f339` raised six findings (F1, F2, F3, F5, F6, F7).
Each was treated as a hypothesis, checked against the kernel source in the calibrated snapshot, and
then either fixed, proved, or documented as a stated limit. Nothing here is claimed on the strength
of the review alone: every "verified" below names the rule that was read and the probe or theorem
that now measures or proves it.

### F1 — naming a part is only admissible through coverage, never through a consumed child (verified, fixed)

The reviewer suspected that `Admissible` was too permissive: it required the disposition to name
the part that `handOver` reaches, and `handOver` falls back to `consumes parts c` when the message's
current cover is a child this decomposition consumes. The kernel is stricter. In `claim`
(`src/kernel.rs:1855-1910`) an explicit (non-carry) disposition is resolved to its named index and
then checked:

```
if let Some(expected) = default {
    if expected != index { return Err(Defect::FrontierCoverInvented { msg, index }) }
} else if parts.contains(&index) {
    return Err(Defect::FrontierCoverInvented { msg, index })
}
```

`default` is the redistributed index, which exists only for messages the replaced block itself
covered. So for a message covered by a *consumed child*, naming the consuming part is always
refused, while a **carried** disposition reaches that part legitimately: `account_entry`
(`:1213-1247`) starts from the accepted entry and remaps its cover by fate, and `retired_targets`
(`:2304-2321`) maps the retirement of a consumed child to `Fate::Parent(by)` — the same edge as the
model's `Action.consume`, whose `target` is `some (some i)` and whose `remap` writes
`cover := some (next + i)`.

The model was corrected to match:

- `Admissible` now compares against `owner` (the redistribution default), not `handOver`:
  `∀ m r c o j, d m = Disp.set r c o → c = some j → owner S b parts m = some j`.
- `Claims`'s named arm is `owner S b parts m = some j ∧ j = i`; its carried arm keeps `handOver`,
  which is exactly the kernel's consumed-child route.
- `decomposeAllP`'s derived dispositions name a part only when `owner` names one and otherwise
  emit `Disp.carry`.
- `handOver_of_owner` records the one-way implication; `not_admissible_child_naming` is the
  counterexample the reviewer asked for: if `owner` is `none` but `consumes parts c = some i`, then
  `¬ Admissible S b parts (fun m' => if m' = m then Disp.set false (some i) false else Disp.carry)`.
- Calibration witness in `AcpFormal/CalibrationFamily.lean` on the `fA` fixture (message `2` is
  covered by block `1`, which part `1` consumes): naming part `1` for it is not admissible, while
  the derived dispositions accept the same plan (`decomposesE_of_decomposesF`).
- Probe D20 `a_consumed_childs_messages_reach_their_part_by_carry_not_by_naming` measures both
  arms on the kernel: the named form is `FrontierCoverInvented { msg, index: 1 }` with nothing
  allocated, the carried form commits with `status(leaf) == Retired(Consumed(created))`.

**What is still not claimed:** the model does not prove that the kernel *reports* the right defect
at the right point, and it does not model `Defect::Unaccounted` (a message with neither a
disposition nor a default), which the kernel raises on a path this model cannot express because it
always supplies a disposition for every message.

### F2 — the stale `DisjointA` comment in the probe file (confirmed, corrected)

`rust-probes/probes_decompose.rs` described the empty-intersection divergence as if `DisjointA`
alone were the model's acceptance predicate. It is not: `Legal` and `LegalF` both require every part
to be claimed, and `no_decomposes_of_uncovered` / `no_decomposesF_of_unclaimed` refuse the plan. The
comment now says exactly that. The report section §*Version 2c* already carried the corrected
statement; only the probe comment was stale.

### F3 — withdrawal removes coverage and keeps exclusions (proved; scope stated)

`decomposeWithdrawP` had no theorem. `AcpFormal/Decompose.lean` now proves four:

| theorem | statement |
| --- | --- |
| `decomposeWithdrawP_cover_drop` | `m ∈ drop → ((commit S (decomposeWithdrawP S b parts drop)).acc m).cover = none` |
| `decomposeWithdrawP_omitted_drop` | the same message becomes `omitted = true` |
| `decomposeWithdrawP_keep` | `m ∉ drop →` the accepted entry is exactly `decomposeP`'s entry for that message |
| `decomposeWithdrawP_preserves_excluded` | if the message was already both `omitted = true` and `cover = none`, it stays omitted |

Scope, stated plainly: the third and fourth theorems say withdrawal *only removes coverage* and
never resurrects an excluded message. They do **not** prove that a message excluded *before* the
commit is still excluded *after* the commit when the message is also dropped — that is
`decomposeWithdrawP_preserves_excluded` only when the exclusions are visible as `omitted`; a
retention-only exclusion has no separate representation in the model and is covered by
`decompose_safe`'s existing `Safe` precondition instead.

### F5 — cost (was absent; now an explicit abstract cost function)

The reviewer was right that only a heading existed. `AcpFormal/Cost.lean` now defines the cost
vector and proves its exact values for the operations the model has:

```
structure Work where  ids : Nat          -- block ids allocated by the commit
                      statusWrites : Nat -- retirement records written
                      coverRewrites : Nat -- accepted entries whose cover the redistribution moves
```

with `idsIssued p := p.newBlocks.length`, `statusWrites p := p.actions.length` and
`coverRewrites S b parts := (S.hist.filter (fun m => (owner S b parts m).isSome)).length`.
The proved facts, and only these, are:

- `idsIssued_decomposeP` / `idsIssued_decomposeAllP`: exactly `parts.length` ids, one per part,
  independent of the state (`decomposeP_alloc_independent`); `idsIssued_unfoldP = 0`.
- `statusWrites_decomposeP = 1` (one retirement record); `statusWrites_unfoldP = 1`;
  `statusWrites_decomposeAllP = (consumeActs parts).length + 1` with
  `consumeActs_length = (parts.flatMap children).length` — one extra record per consumed child.
- `coverRewrites_le_hist : coverRewrites S b parts ≤ S.hist.length`, and `coverRewrites_nil = 0`
  (an empty plan rewrites nothing).
- `work_single_part`: one part costs `{ ids := 1, statusWrites := pt.children.length + 1,
  coverRewrites := coverRewrites S b [pt] }`.

**What `coverRewrites` counts, and the total `coverMoves`.** `coverRewrites` counts the messages
the redistribution assigns to a part — exactly the `redistribute` map of `prepare`
(`src/kernel.rs:1482`) — and every message it counts gets a new cover. That is *one* of three
families of cover rewrite, so it is a lower bound, not the total. The other two are the withdrawal
of a message the replaced block covered and no part took over (`Fate::Split` with no
`redistribute` entry — `remap` on `target … = some none` clears the cover) and the *carried*
message whose current cover is a block the same commit consumes (`Fate::Parent(by)`,
`src/kernel.rs:1213-1247`; `remap` on `target … (.consume c i) = some (some i)`,
`AcpFormal/Model.lean:130-134, 143-150`), for which `owner` is `none`.

The total is defined, not asserted:

```
movedCover S b parts m :=
  match owner S b parts m with
  | some _ => true
  | none   => match (S.acc m).cover with
              | none   => false
              | some c => (target (decomposeActs b parts) c).isSome
coverMoves S b parts := (S.hist.filter (movedCover S b parts)).length
```

so a message counts once when the commit rewrites its cover, whichever family does it. Proved:
`coverMoves_le_hist : coverMoves S b parts ≤ S.hist.length` (one filter over the history, so no
message is double counted — the bound is the filter-length lemma, not a counting argument over
families), `coverRewrites_le_coverMoves` (every redistributed message is counted by `movedCover`
too, via `length_filter_le_of_imp`), and the two witnesses on `cmBase`, a plan that consumes one
block and redistributes nothing: `coverMoves cmBase 1 [⟨[], none, [0]⟩] = 4` against
`coverRewrites cmBase 1 [⟨[], none, [0]⟩] = 0` — all four rewrites exist, none of them
redistribution. Probe D23 measures the same plan against the kernel's accounting
(`every_cover_that_moves_is_counted_once`).

`Work` keeps the redistribution-only field: `work_decomposeAllP` therefore reports the lower bound in
its `coverRewrites` component, and a caller that needs the total uses `coverMoves`. **Status: the
`coverMoves` section and probe D23 are built and executed** — the section compiled in the build
recorded for the D23 revision (15 lake steps at that revision, no warnings; the tree builds 17 steps
now, see §*Version 2e*) and D23 ran green in the recorded probe run (§*Executed Rust
correspondence*).

This is a count of commit-time effects, not a cost model of anything else: it says nothing about
wall-clock time, bytes written, journal fsyncs, or the caller's cost of computing the plan. Those are
outside the model and are not claimed. Probe D7 measures the allocation half on the kernel (one
block per part, dense ids, nothing allocated on refusal), not cover rewrites.

### F6 — one calibration target (fixed)

The report previously named three different targets in three places (`a981479` as the v1 pin,
`94c7090` as the tree the v2 text was drafted against, and the hashed snapshot). The subject line now
states the target once — the snapshot hashed in §*Executed Rust correspondence*, the tree reviewed as
commit `410f339` — and demotes `a981479` and `94c7090` to historical baselines. The two probe file
headers were corrected the same way, and the "six tests at `a981479`" sentence is now explicitly the
**v1** calibration, not the calibration of v2 or later.

### F7 — reconciliation against `block_invalidated` (compared; measured for two of six edges)

The kernel's `block_invalidated` (`src/kernel.rs:1318-1373`) has six rules and the model's
`Acp.Invalid` has six arms; they correspond one-to-one:

| kernel rule | model arm |
| --- | --- |
| `Retired(Consumed(parent))` and `parent` dropped or missing | `Invalid.consumed` (target invalid) |
| `Retired(Decomposed { into })` and some part dropped or missing | `Invalid.decomposed` (target invalid) |
| some `children` entry dropped | `Invalid.child` (target invalid) |
| some `copied` entry dropped or missing | `Invalid.copied` (target invalid) |
| some source's `seq`/`content`/`group` no longer matches | `Invalid.sources` (`m ∈ chg.msgs ∨ m ∉ chg.live ∨ chg.groupOf m ≠ S.groupOf m`) |
| the group's shape changed | `Invalid.groupShape` |

Two differences are real and are stated rather than papered over. First, the kernel tests `dropped`
or **missing** on the same footing, while the model has no separate "missing" predicate: a block
that is absent from `S'.blocks` is related to `S` by `Reconciled.drops`, and `drop_only` makes
absence imply `Invalid`. Second, the kernel applies its six rules in a loop to a least fixed point,
whereas the model's edge arms recurse through `Invalid`; the two agree exactly because both compute
the same least fixed point, which is what `invalid_copy_chain` and
`reconciled_copy_drop_chain` prove by induction on the `CopyChain` predicate, for a chain of any
length — the equivalence (`invalid_copy_chain_iff`, `reconciled_copy_chain_iff`) holding only under
the pure-active-copy shape condition. The two-generation lemmas (`invalid_copy_gen2`,
`reconciled_copy_chain`) are instances of those, not the general statement they were once
described as. Measured coverage: copy edges
(D8), the **decomposed** edge (D19) and the **consumed-parent** edge (D21: a parent that drops on a
source the child never held takes the child with it, while an unrelated block is kept). The model side is `Invalid.consumed` plus `reconciled_none_iff`, and
`AcpFormal/CalibrationReconcile.lean` carries the matching witness (`cpa`/`cpb`, message 2 rewritten
⇒ `Invalid cpb (Chg.msgsOnly cpb [2]) 0`).

The consumed rule's second disjunct `!state.blocks.contains_key(parent)` is **not** an observable state
of a live kernel; it is a guard. `state.blocks.retain` inside `reconcile` (`src/kernel.rs:1278`) is the
only place any block is removed, the drop loop iterates to a fixed point (`src/kernel.rs:1254-1268`), so
a child whose parent was just dropped is invalidated on the very next pass and leaves in the same
reconciliation; and a durable state carrying a consumed child with an absent parent would have been
refused at load by `State::validate_provenance` → `check_retirement_status`, which returns
`Defect::ConflictingBlockOps` when the named parent is missing (`src/kernel.rs:2160-2172`). The
executable content of that claim is the invariant, not the branch: `a_consumed_child_never_survives_without_its_parent`
(D22, executed green in the recorded run) reconciles once with a live consumed pair and once with the parent
dropped, scanning every surviving block each time; the Lean counterpart is
`Acp.reconciled_consumed_parent_live`, whose hypothesis `hp : S.blocks p ≠ none` is exactly where that
load-time refusal lives — the model's `Invalid` relation cannot speak about a parent the pre-state never
had, and `REPORT` says so rather than claiming the model proves the kernel's guard.

### Round summary

| finding | verdict | evidence |
| --- | --- | --- |
| F1 admissibility of named covers | real, model corrected | `Admissible`/`Claims` over `owner`, `not_admissible_child_naming`, calibration witness, probe D20 |
| F2 stale `DisjointA` comment | real, text corrected | probe comment, §*Version 2c* |
| F3 withdrawal theorems | gap, now proved | `decomposeWithdrawP_cover_drop`/`_omitted_drop`/`_keep`/`_preserves_excluded` |
| F5 cost | gap, now defined and bounded | `AcpFormal/Cost.lean`, 15 theorems, probe D7 |
| F6 calibration target | real, fixed | subject line, both probe headers |
| F7 reconciliation comparison | compared; two of six edges measured | table above, probe D19 |

### Second review round: four further hypotheses, triaged

A later targeted review raised four more hypotheses. Each is answered with the exact code or
theorem it names; two needed a text correction, one needed a scope statement, and one was a real
misstatement of what a defined quantity counts.

| hypothesis | verdict | evidence |
| --- | --- | --- |
| (1) `Validation.lean:212-227` accepts an uncovered part, despite the claimed guard | **not a defect**; the docstring was under-explained and is now precise | `empty_part_uncovered` is a theorem about the total *function* `decomposeP`; the accepted *relations* refuse the plan — `Legal`'s last conjunct is `partA … ≠ []`, `LegalF`/`LegalD` require `Claimed`/`Claims`, and `decomposesF_iff_decomposes` proves the two forms coincide for `children = []` |
| (2) `coverRewrites = hist.filter (owner.isSome).length` undercounts | **real**; the definition now has a total companion, and the prose no longer claims completeness | a carried message whose current cover is consumed by the same plan also gets a new cover (`Fate::Parent`, `src/kernel.rs:1213-1247`; `remap` on `target … .consume`, `Model.lean:130-134, 143-150`) and `owner` is `none` for it. `movedCover`/`coverMoves` now count all three families with `coverMoves_le_hist` (once per message, `≤ S.hist.length`) and `coverRewrites_le_coverMoves`; witnesses on `cmBase` (4 moves, 0 via redistribution) and probe D23, executed green in the recorded run |
| (3) `Family.lean:208-213` carry/no-default differs from Rust `claim` | **carry arm matches**; one asymmetry is real and is now stated as a scope boundary | `claim` (`src/kernel.rs:1856-1910`): absent disposition + no default → `Defect::Unaccounted`; explicit `carry` + no default → claims the consumed parent of the current cover, else nothing — which is `handOver`. The model's proposal is total, so `Disp.carry` is the kernel's *explicit* carry and `Unaccounted` has no counterpart |
| (4) `Model.lean:2` names `a981479` | **real, fixed** | the module header now names the calibrated snapshot (`src/kernel.rs f7d83d71…`, tree reviewed as `410f339`) and demotes `a981479` to the v1 baseline, matching §*Executed Rust correspondence* and the probe headers |

Recorded as a limit, not a fix *(superseded — see §Review round, F5: the total is now defined as
`coverMoves`, and both `coverMoves` and probe D23 were built and executed in the recorded run)*: hypothesis (2) identifies a genuine
piece of the kernel's work (covers moved by `Fate::Parent`) that `Work.coverRewrites` does not
count. Counting it is a one-line change to the definition plus a re-proof of `coverRewrites_nil`.
`Work.coverRewrites` itself still reports the redistribution count, by design.

### Third review round: `Family.lean` child rules and `Reconcile.lean` accounting

Two further targeted reviews asked whether the model accepts plans the kernel refuses (children, duplicate
consumption) and whether `Reconciled` states the kernel's accounting faithfully. Each hypothesis was checked
against the cited kernel source before anything was changed.

| Hypothesis | Verdict | Evidence |
|---|---|---|
| `LegalF` bounds child ids (`c < S.next`) but does not require the child to be live | **real gap** | `check_children` (`src/kernel.rs:1766-1789`) requires `Some(b) if b.is_active()`, and refuses `Some(_)` as `Defect::RetiredChild`, `None` as `Defect::MissingDependency`, and a foreign epoch as `Defect::ForeignDependency`. `LegalF` accepts a missing or retired child. Now stated as `LiveChild` in `AcpFormal/Family.lean` and required by `LegalK` |
| duplicate consumption of one child across parts is unconstrained while `consumesFrom` picks the first | **real gap** | the kernel keeps one `consumed: BTreeMap<BlockId, usize>` for the whole proposal (`src/kernel.rs:1385`) and refuses a second insertion with `Defect::DuplicateChild` (`:1784-1786`). Now stated as `NoDupChild` and required by `LegalK` |
| `Family.lean` doc cites `decomposesF_of_decomposes`, which does not exist | **real, fixed** | the theorem is `decomposesF_iff_decomposes`; the doc reference at `Family.lean:23` now names it |
| `Reconciled.retain` claims retention is untouched, but the kernel deletes unretained coverless unomitted entries and defaults an absent entry to retained | **real** | `reconcile` clears the cover of a dropped/missing block (`src/kernel.rs:1292-1296`), deletes the entry when `!retain && cover.is_none() && omit.is_none()` (`:1297-1299`), and `accepted` reads an absent entry as `{ retain: true, cover: None, omit: None }` (`:1239-1241`). `Reconciled` is exact only for entries the kernel keeps; the kernel's post-reconcile invariant — nothing unretained, coverless and unomitted — is `ReconciledK`, proved to imply visibility of a coverless unomitted message |
| survivor blocks get a new epoch; Lean `Block` has no epoch field | **abstraction, stated** | kernel rewrites `b.epoch = history.epoch()` (`src/kernel.rs:1273-1277`); the model has no epoch, so it cannot express the freshness of a survivor or `Defect::ForeignDependency` |
| the kernel installs a new binding; Lean `hist` is unchanged | **abstraction, stated** | `state.binding = Binding::of(history)` (`:1305`); the model's `hist` is the message list only, and `Reconciled.hist` asserts it survives |
| absent-id invalidation presupposes a provenance-valid state | **not a defect** | the kernel's block map is total over live blocks, so the model's `S.blocks b ≠ none` premise in `drop_only` is vacuous there |
| only a single copy edge is modelled | **abstraction, stated** | `block.copied` is a list in the kernel; the model's `Block.copyOf : Option Nat` holds one edge |
| group shape and `Chg` are abstractions | **abstraction, stated** | the model carries `Chg.groupOf : Msg → Option Nat` and no epoch or revision |

`AcpFormal/Family.lean` now defines `LiveChild`, `NoDupChild`, `LegalK := LegalF ∧ live children ∧
NoDupChild`, `DecomposesK`, the bridges `decomposesK_of_legalK` / `decomposesK_legalK` /
`decomposesK_of_decomposesF`, and `legalK_of_legalF_childless` — the last one is what keeps every
childless result of §*Version 2d* inside `LegalK` rather than beside it. `AcpFormal/Reconcile.lean` defines
`ReconciledK`, `reconciledK_of_reconciled`, `reconciledK_reconciled` and `reconciledK_visible_of_cover_none`.
`AcpFormal/CalibrationFamily.lean` witnesses a live child, a consumed (therefore illegal) child, and a
duplicate-consumption plan that `NoDupChild` refuses.

**Scope of these additions.** They are the kernel's rules stated in the model, not yet transition theorems:
`LegalK`/`ReconciledK` are predicates a claim can be conditioned on, and no existing theorem was weakened or
re-proved to obtain them, so `DecomposesF` remains the family whose properties are proved and `DecomposesK`
is the family whose legitimacy is now stated. `ReconciledK` is not derived from `reconcileWith`: the model's
`reconcileWith` still does not delete entries, which is exactly why the default rule is carried separately.

**Built in the recorded run.** These additions are not source-only: the tree was rebuilt from the bytes in
`SHA256SUMS` (`Build completed successfully.`, 17 lake steps for 15 built modules — the umbrella
`AcpFormal` plus the fourteen modules, including `AcpFormal/FamilyProps.lean` and
`AcpFormal/ReconcileProps.lean`; no warnings, 0 errors), and the axiom sweep was
regenerated over 393 declarations, reporting no `Classical.choice`, `sorryAx` or `native_decide`. The
decomposition probes were executed in five stages as the file grew: the twenty-three that existed first (`test result: ok. 23
passed; 0 failed`), all twenty-six after D24–D26 were appended (`test result: ok. 26 passed; 0 failed`),
a re-run of all twenty-six from the reviewer-round bytes
(`2f55ba2e36cfad4998ebda46fb7e45b6a6743ca21ea55f8e29020db682ce5454`, `test result: ok. 26 passed; 0 failed`),
a re-run of all twenty-six from the copy-closure bytes
(`b8fe35ffa4e6e5552ccc0b534e797f471baa6f75625be5bb6ead051eeb25f6fd`, `test result: ok. 26 passed; 0 failed`),
and a re-run of all twenty-six from the bytes that carry the review repairs of this round
(`dcfd5eafe4acf963a0593d87fc263b8abf6896e3e65d4027e5f9701363ee0f83`, `test result: ok. 26 passed; 0 failed`).
The axiom profile of the new declarations: `LiveChild`, `NoDupChild`, `ReconciledK`,
`reconciledK_of_reconciled`, `reconciledK_reconciled`, `reconciledK_visible_of_cover_none` and
`not_reconciledK_of_unretained_coverless` depend on no axioms; `LegalK`, `DecomposesK`,
`decomposesK_of_legalK`, `decomposesK_legalK`, `decomposesK_of_decomposesF`, `legalK_of_legalF_childless`
on `[propext, Quot.sound]` only.

**Correspondence added after that run, and then executed.** Three discriminating probes for exactly these
predicates were appended and, in a later allocated slot, executed green together with the twenty-three:
`a_retired_child_is_refused` (D24) against `Acp.LiveChild`,
`the_same_child_cannot_be_consumed_twice_in_one_proposal` (D25) against `Acp.NoDupChild`, and
`a_cleared_cover_leaves_an_explicit_gap_not_a_retained_message` (D26) against `Acp.ReconciledK`
(`test result: ok. 26 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out`; the digest of the
bytes that ran is the one in the snapshot table above, apart from the comment-only D6b rewrite made
in the same round as this report). The Lean side is deliberately weaker than a correspondence proof: `LegalK`
and `ReconciledK` are *predicates* that state what the kernel checks, with witnesses for the two child
rules (`¬ LiveChild fUsed 1`, `¬ NoDupChild [...]`) and a refutation for the retention invariant
(`not_reconciledK_of_unretained_coverless` applied to `rk0`). No theorem here says every accepted Rust
transition satisfies `LegalK`, and none says `reconcileWith` agrees with the kernel's reconcile — D26 is a
negative witness precisely because it does not, and the executed probe showed the difference is narrower
than the draft claim: the kernel deletes the entry and *refuses projection* (`ProjectionError::Unaccounted`)
rather than rendering the message as retained again.

## Version 2e: the consuming family's transition properties

§*Version 2d* modelled the consuming family and proved its acceptance predicate equivalent to the
childless one on childless parts. It did not prove the properties the childless family had carried
since §*Version 2*: preservation, no invention, exclusion stability and the empty-frontier
equivalence. Those proofs are in `AcpFormal/FamilyProps.lean` (namespace `Acp`), whose head is
`import AcpFormal.Family`.

**Preservation.** `decomposeAllP_sound` discharges `sound_preserved`'s three obligations for the
consuming proposal: every named cover lands on a fresh block whose provenance contains the message
(`owner` → `owner_index` → `partA_prov` → `provNew_newBlockOf`), every consumed child that is
redirected names a part that declares it (`target_decomposeActs_some`), and no retirement action
targets an identifier at or above `S.next` (`target_decomposeActs_of_ge`). The last is where the
precondition is real: it needs `hb : b < S.next` and the children bound `∀ c ∈ children, c < S.next`,
so the theorem is stated as

`decomposesF_sound (hd : DecomposesF S b parts S') (hb : b < S.next) (hsound : Sound S) (hbd : Bounded S) : Sound S' ∧ Bounded S'`.

`LegalF` does not carry `hb` — the childless `Legal` does not either, and `b < S.next` was always an
explicit hypothesis of the childless soundness theorem, not a conjunct of acceptance.

**No invention.** Two theorems, one per route a cover can take into a fresh block.
`decomposeAllP_cover_named` says a message the redistribution assigns to part `i` is covered by that
part's block: `owner S b parts m = some i → cover = some (S.next + i)`. `decomposeAllP_cover_carried`
covers the consumed-parent route: if the replaced block did not cover the message (`owner = none`,
given `CoversBelow S`) and the new cover is at or above `S.next`, then there is a part `i` and an old
block `c₀` with `(S.acc m).cover = some c₀`, `c₀` among part `i`'s children, and `cover = S.next + i`.
Together: a fresh cover always names a part, and a redirected cover always names a part that consumed
the block that held the message — the model form of the kernel's rule that a consumed child's message
reaches its consumer by carry, never by naming it (`Defect::FrontierCoverInvented`).

**Exclusion.** `decomposeAllP_excluded_stable` states that a message the plan neither redistributes
(`owner = none`) nor redirects (`∀ c, cover = some c → target (decomposeActs b parts) c = none`) keeps
exactly the entry it had: the whole `Acc` record, not just the cover. Both hypotheses are load-bearing:
`LegalF` does not imply either one — an accepted plan may redistribute a message or consume the block
that holds it — so the stability claim is about the messages a plan leaves alone, which is the
property an exclusion obligation needs. `decomposeAllP_omitted` states that an omitting disposition
survives either route: on the carried route through `remap_omitted`, on the named route through the
freshness bound.

**The empty frontier.** `decomposeAllP_nil_eq_decomposeP` proves the two proposals coincide at
`parts = []` by `rfl`, and `decomposesF_empty_eq_unfold` composes it with the childless
`decompose_empty_eq_unfold`: committing a consuming decomposition with no parts *is* committing an
unfold. Neither statement carries a legality hypothesis — they are equalities of proposals and of
committed states, true for every state, which is why the empty-frontier claim needs no precondition
where the exclusion and preservation claims do.

**Reconciliation: the gap is in the model, and it is now stated as a predicate.** `reconcileWith`
rewrites only the cover — it clears a cover whose block is dropped and leaves `retain` and `omitted`
untouched (`reconcileWith_retain`, `reconcileWith_omitted` are `rfl`). The kernel does something
different: it *deletes* an entry that is unretained, coverless and unomitted (`src/kernel.rs:1297-1299`)
and its projection then refuses the message with `ProjectionError::Unaccounted` (`src/kernel.rs:700-712`),
while `accepted` only falls back to retention when deriving a *new* disposition (`src/kernel.rs:1239-1241`).
So the invariant is not free, and `AcpFormal/ReconcileProps.lean` states it as a predicate and proves
where it holds:

- `Complete S` — no message is unretained, coverless and unomitted;
- `reconciledK_iff : ReconciledK S S' chg ↔ Reconciled S S' chg ∧ Complete S'` — `ReconciledK` is
  exactly `Reconciled` plus completeness, axiom-free;
- `reconcileWith_gap_cover` — the exact cover law of `reconcileWith`, and `reconcileWith_complete_iff`,
  the per-message form of completeness after a reconcile: an unretained, unomitted message must keep a
  cover, and no surviving cover may name a dropped block. (The statement is per message on purpose:
  the witness-style `¬ Complete ↔ ∃ m, …` needs classical choice to extract a witness from a negated
  universal, and this tree carries none.)
- `complete_reconcileWith (hS : Complete S) (h : …)` — completeness is preserved when nothing
  unretained-and-unomitted loses its cover, which is the honest form: the `cover = none` case is a
  pre-existing gap that `reconcileWith` carries forward rather than repairs.

**What this does not claim.** `ReconciledK` is not derived from `reconcileWith`; it is derived from
`Reconciled` plus an explicit completeness hypothesis, and `rk0` is a counterexample to deriving it
without one. That counterexample is the model's *description* of the kernel's behaviour (the kernel
deletes and refuses to project), not a divergence to be repaired. No theorem here says every accepted
Rust transition satisfies `LegalK` or `LegalF`, and none says `reconcileWith` agrees with the kernel's
`reconcile` — the executed probes D19–D26 are what relate the two.

## Empirical calibration and generated test

**Rust calibration (v1 checkpoint only):** six tests reported PASS at `a981479`, the v1 pin, and those six remain the evidence for §*Findings from the mathematical model*; they are **not** the calibration for anything in §*Version 2*–§*Review round*, whose target is the snapshot in §*Executed Rust correspondence*. The hardest establishment test makes one message part of the provenance of two concurrently rendered summaries, then unfolds both and omits that message in a single accepted transaction. The corresponding Lean construction selects both blocks and produces the same visible items.

**Generated-run evidence** (as reported by the executor; no raw run log is preserved):

| Measure | Count |
|---|---:|
| Seeds × steps | 20,000 × 150 |
| Exclusion proposals committed | 230,292 |
| Exclusion proposals returning `NoOp` | 190,103 |
| Establishments unfolding at least one block | 120,116 |
| Establishments unfolding multiple blocks | 9,603 |
| Rewrite-and-reconcile steps | 180,347 |
| Counterexamples found | 0 |

Following each generated establishment the harness asserts `Committed` or `NoOp`, successful rendering, structural exclusion safety for all previously excluded messages, and equality of **visible-message and rendered-block sets** with the model prediction. It also checks preservation after every generated transition. Deliberately broken constructions were detected: skipping unfolds in 253/300 seeds, and carrying rather than omitting the target in 300/300 seeds. These mutation checks are author-reported and the mutant variations are not preserved as separate files.

**Generated operations:** append, explicit retain/omit, explicit-source `Fold` (including partial coverage and pinned covers), `FoldRange` with nested children, unfold, restore, refold, rewrite/reconcile with re-projection. Only *reachable, currently renderable* states receive establishment attempts. The generator enforces the preservation theorem's hypotheses for other transitions; it does not generate groups or exercise durable-host recovery and identity fencing. **It never issues `Decompose`**, so no generated state contains a `copied` edge: the exclusion property this run explores is the copy-free one, and the copy-edge case is measured instead by `copy_edges_stack_and_exclusion_closes_over_them` in `rust-probes/probes_decompose.rs`, not by the generated run. Extending the generator to `Decompose` remains unmeasured.

## Existing contract mismatches and semantic decisions

The investigation identified three overstatements in `docs/kernel-v2-contract.md` and surrounding descriptions; **these are findings to review, not silently applied contract edits**.

- **I4:** declared direct block sources need not equal messages actually replaced by a summary. An explicit-source `Fold` may name `m1,m2`, omit `m1`, and cover only `m2`; the block's provenance still contains both. Cover soundness (`cover = b ⇒ m ∈ P(b)`) holds, but the converse does not.
- **I6:** one message may render verbatim and also be represented by a summary (pinned cover); an omitted message may render nowhere. Accounting, provenance and actual projection positions are distinct. Summaries' emitted location and reported transitive anchor also need separate vocabulary.
- **D2:** unfold is not an unrestricted inverse of fold. Carry-all unfold retires the named block and exposes its covered non-retained messages; it does not restore prior omissions, reinstate consumed children's summaries, or reverse later explicit disposition changes. Exact round-trips require narrowly stated preconditions and a chosen observation relation.

**Current-kernel `omit`:** suppresses standalone verbatim rendering. It does **not** guarantee that omitted material cannot influence host-authored summary text when the message is in a block's declared sources. A stronger provenance-based exclusion guarantee is separately modeled as `Safe E S`, and it is not a guarantee automatically provided by the unmodified kernel. The model treats provenance as an inspectable conservative boundary, not proof about arbitrary text's semantic content.

## Reproduction instructions

From the repository root on the branch containing this checkpoint:

```sh
cd docs/evidence/acp-formal-2026-11-03
lake build
cd ../../..
cp docs/evidence/acp-formal-2026-11-03/rust-probes/probes_calibration.rs tests/
cp docs/evidence/acp-formal-2026-11-03/rust-probes/excludep_state_machine.rs tests/
cp docs/evidence/acp-formal-2026-11-03/rust-probes/probes_decompose.rs tests/
cargo test --test probes_calibration -- --nocapture
cargo test --test probes_decompose
ACP_SM_SEEDS=20000 ACP_SM_STEPS=150 cargo test --release --test excludep_state_machine -- --nocapture
# Clean temporary test copies if you don't intend to integrate them:
rm tests/probes_calibration.rs tests/probes_decompose.rs tests/excludep_state_machine.rs
```

`lake build` uses the pinned Lean 4.19.0 toolchain; the Rust harness requires no new Cargo dependencies. Avoid overwriting any locally modified test files when copying. For a shorter smoke run, omit the environment overrides (the harness defaults to 3,000 seeds × 80 steps).

Axiom audit (the v2 theorems included):

```sh
cd docs/evidence/acp-formal-2026-11-03
printf 'import AcpFormal.Decompose\nimport AcpFormal.CalibrationDecompose\n#print axioms Acp.decompose_sound\n#print axioms Acp.decompose_safe\n#print axioms Acp.decompose_visible\n#print axioms Acp.decompose_empty_eq_unfold\n' > /tmp/CheckAxioms.lean
lake env lean /tmp/CheckAxioms.lean
```

Each line must print `depends on axioms: [propext, Quot.sound]`; anything mentioning `sorryAx`, `Classical.choice` or `Lean.ofReduceBool` is a failure of this report's claim.

## Outstanding questions for coding agents

1. **Confirm full Rust acceptance correspondence.** The Lean step relation `Decomposes` models the decomposition acceptance condition (frontier membership, non-empty intersections, no self-copy, no widened copy parts, disjoint intersections), but not `prepare`, refs, fences, base views, epochs, or final `check_recoverable`. The generated-run result is strong but bounded evidence. If a universal claim is desired, model or prove the remaining acceptance obligations, including grouped messages.
2. **Review contract changes separately.** Propose precise replacements for I4, I6, D2 and clarify normal `omit` versus optional strict exclusion. Keep normative design decisions distinct from descriptive findings. Don't patch kernel semantics merely to force an obsolete prose statement true.
3. **Determine whether strict exclusion is a product requirement.** The proof specifies a new obligation set `E` external to current accounting. A production API would need to own that obligation and enforce transition guards over new blocks' transitive provenance and excluded-message retention. The test harness maintains `E` externally; ACP-Rust currently does not.
4. **Broaden empirical scope if justified.** Grouped histories, failure paths after rewrite before re-projection, durable recovery, crash/fencing, and cross-process host limitations are outside the current property. Preserve the distinction between a test witness and a proof.
5. **Independent verification:** rerun Lean and both Rust harnesses against the pinned tree; inspect Lean theorem assumptions and Rust correspondence before using these findings to authorize production changes. Replay reconstruction from `State.applied` across commits and the abstract-intent commutation law were discussed but **not proved**.
6. **Calibrate decomposition and reconciliation against real Rust (executed).** Twenty-six probes run green against the snapshot hashed in §*Executed Rust correspondence* — see that section for the hashes, the command and the per-test claims. The empty-intersection acceptance mismatch is now modelled, not merely documented: `Decomposes` gives such a plan no legal successor (`no_decomposes_of_uncovered`), matching the kernel's `UncoveredBlock`, and probe D10 measures both the refusal and the accepted nonempty twin; the child-consuming part that *is* accepted with an empty intersection is modelled by `DecomposesF` and measured by D16. The four copy guards are `Legal` conjuncts (`SelfCopy`, `CopyOutsideFrontier`, `CopyWithSources` including its children half, measured by D9/D20; `DuplicateCopy` implied by disjointness plus non-emptiness). Naming a part is admissible only through `owner` (`Admissible`), matching the kernel's `FrontierCoverInvented` rule — probe D20 measures both the refusal of the named form and the acceptance of the carried form. Still open: `copy_of` across a durable round trip and crash recovery, and the `carry`-versus-`.set` encoding difference for arbitrary (non-canonical) disposition lists.

7. **Consumed-parent reconciliation edge: measured (D21); the missing-parent half is a guard, not a state.** `Acp.Invalid.consumed`, `reconciled_none_iff` and the `AcpFormal/CalibrationReconcile.lean` witness (`cpa`/`cpb`) cover the edge in the model, the kernel rule is `src/kernel.rs:1318-1373`, and `reconciliation_follows_the_consumed_parent_edge` (D21) drives `Host::reconcile` after a consumed parent is dropped. It ran green in the recorded run (§*Executed Rust correspondence*): both the parent and the block it consumed are `invalidated`, and an unrelated block is `kept`.
   The rule's other disjunct — `!state.blocks.contains_key(parent)`, the parent *absent* rather than dropped in this round — cannot be produced by a public transition. Three facts, each checkable in the snapshot: (i) `state.blocks.retain(|id, _| !dropped.contains(id))` in `reconcile` (`src/kernel.rs:1278`) is the only removal of a block anywhere in the crate (`grep -n "blocks\.\(retain\|remove\|insert\|clear\)"` finds that `retain` and the single `insert` at `src/kernel.rs:1128` in the commit path); (ii) the drop loop is a fixed point (`src/kernel.rs:1254-1268`), so on the pass after the parent is dropped the child's first disjunct fires and the child is dropped in the same reconciliation — D21 measures exactly that; (iii) a state that did carry a consumed child with an absent parent would fail `State::validate_provenance` → `check_retirement_status`, which requires `blocks.get(parent).map(|p| p.children.contains(&id)).unwrap_or(false)` and otherwise returns `Defect::ConflictingBlockOps` (`src/kernel.rs:2160-2172`), and `check_recoverable` (`src/kernel.rs:1984`) runs that on every state read back from the journal.
   So the branch is defensive. What is executable is the invariant: D22 (`a_consumed_child_never_survives_without_its_parent`, executed green in the recorded run) reconciles with a live consumed pair and again with the parent dropped, scanning every surviving block for a `Retired(Consumed(p))` whose `p` is gone. In the model, `Acp.reconciled_consumed_parent_live` proves the live direction under `hp : S.blocks p ≠ none`; the missing-parent case is deliberately outside `Invalid`, because that state is refused by the loader rather than reconciled by the model — a scope boundary, not a proved theorem about the kernel's guard.

8. **Cost: the total cover-rewrite count is verified.** `coverRewrites` counts only the redistribution assignments, so it is a lower bound on covers moved; the prose no longer claims otherwise. The total is explicit as `Acp.coverMoves S b parts`, a single filter over `S.hist` of messages whose cover this decomposition changes through any of the three families (redistribution, withdrawal, consumed parent), with `coverMoves_le_hist` (once per message, bounded by the history length) and `coverRewrites_le_coverMoves` proved. Calibration is `cmBase` (four moves, zero through redistribution) and probe D23, which samples `Host::covers()` before and after the same plan. **Both are built and executed in the recorded run.** The abstract semantics remain commit-effect counts — ids, status writes, cover rewrites — never wall-clock, bytes, fsyncs or plan-construction time.

## Guardrails for handoff

- **Nothing in §*Review round* is unbuilt:** every value there, including the `coverMoves` section of `AcpFormal/Cost.lean` (`movedCover`, `coverMoves`, `coverMoves_le_hist`, `coverRewrites_le_coverMoves`, the `cmBase` witnesses) and probe `every_cover_that_moves_is_counted_once` (D23), was built and executed from the bytes hashed in §*Executed Rust correspondence*. A later edit invalidates that binding and must be re-verified before its values are cited.
- **Current bytes are the built bytes.** After the copy-closure slot, a review round corrected one docstring in `AcpFormal/Reconcile.lean` (the dangling `copy_with_sources_can_drop_alone` reference now points at `rc0` in `AcpFormal/CalibrationReconcile.lean`) and one note in `rust-probes/probes_decompose.rs` (the D6b text now names the kernel suite's chain test), and `REPORT.md` gained the §*Version 2b* "what is proved and what is measured" paragraph, correspondence-limit item 5 and the generated-operations `Decompose` boundary. **Those bytes were then rebuilt and re-run in their own slot**: `Build completed successfully.` (17 lake steps for 15 built modules, no warnings, 0 errors), an axiom sweep over **393** declarations with no `Classical.choice`/`sorryAx`/`native_decide`, and 26 probes green from the digest in the table above (`dcfd5eafe4acf963a0593d87fc263b8abf6896e3e65d4027e5f9701363ee0f83`, hashed identically on the copy uploaded for the run immediately before it).
- **The earlier rounds are built as recorded.** The reviewer round that corrected §*Version 2c* also edited `AcpFormal/CalibrationFamily.lean` (the vacuous `DecomposesF ↔ Legal` example was replaced by `legal_take` plus a one-part bridge example) and the D6b comment in `rust-probes/probes_decompose.rs`. Those bytes were then built and executed in their own slot, and the consuming-family property modules of §*Version 2e* (`AcpFormal/FamilyProps.lean`, `AcpFormal/ReconcileProps.lean`) were added and verified in the same way: 17 lake steps for 15 built modules with no warnings, an axiom sweep with no `Classical.choice`/`sorryAx`/`native_decide` (`legal_take` depends on `[propext, Quot.sound]`, `reconciledK_iff` on none), and 26 probes green from the digest in the table above. **The arbitrary-length copy-closure round** — `AcpFormal/Reconcile.lean` (`CopyChain`, `CopyChainP`, `copyChainP_chain`, `invalid_copy_chain`, `invalid_copy_chain_iff`, `reconciled_copy_drop_chain`, `reconciled_copy_chain_iff`), `AcpFormal/CalibrationReconcile.lean` (the `cc0`–`cc3` three-edge fixture), this report, and the D6b comment of `rust-probes/probes_decompose.rs` — was then built and executed in its own slot: `Build completed successfully.` (17 lake steps, 0 warnings, 0 errors), an axiom sweep over **393** declarations with no `Classical.choice`/`sorryAx`/`native_decide` (`CopyChain`, `CopyChainP`, `copyChainP_chain`, `invalid_copy_chain`, `cc_chain`, `cc_chainP` depend on no axioms; `invalid_copy_chain_iff`, `reconciled_copy_drop_chain`, `reconciled_copy_chain_iff`, `cc_base_invalid` on `[propext]`/`[propext, Quot.sound]`), and 26 probes green from the digest in the table above. Every value in this report therefore names bytes that were built and run.
- No production implementation change is requested by this checkpoint.
- The source and tests are evidence for the **calibrated snapshot** hashed in §*Executed Rust correspondence*; the `a981479` tree is the v1 historical pin only. Revalidate after rebases or behavioral changes.
- The abstract model intentionally omits major kernel subsystems. Do not promote its theorems to universal Rust correctness claims.
- Do not conflate the LAS result with a failing Lean proof or with a proof of zero additional trust.
- **v2 decomposition is proved and measured, against one snapshot.** Every Lean decomposition claim is conditional on its stated hypotheses (`DisjointA`, `CoversBelow`, `Legal`/`LegalF`/`LegalD`, provenance-avoidance for `Safe`, provenance-membership for `Sound`); the probes measure the corresponding kernel behaviours on the snapshot hashed in §*Executed Rust correspondence*. Re-run the probes if the kernel's production sources change.
- The two `disjointness` readings must not be conflated: `DisjointA` is about the **full intersections** `A_i = cov(b) ∩ P(member)`; provenance alone may overlap, and the model proves exactly that case (`d3`).

# ACP-Rust math-first formalization: evidence and agent handoff

**Date:** 2026-11-03 (v1 checkpoint); **2026-11-04 addendum** — version-2 frontier decomposition (§*Version 2*), reconciliation over `copy_of` (§*Version 2b*), the acceptance/guard correspondence (§*Version 2c*) and executed Rust correspondence (§*Executed Rust correspondence*)
**Subject:** `gmnstr/acp-rust`, branch `feat/kernel-reversible-lifecycle`, pinned source commit `a9814799ee5c302bf6725aade7b5577eec46e96b` for v1; v2 written against branch head `94c7090` and calibrated against the kernel snapshot hashed in §*Executed Rust correspondence*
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
- `AcpFormal/Reconcile.lean`: rewrite/invalidation relation over `copy_of` — `Invalid` as a least closed set, drop-set reconciliation, transitive copy closure, and the cross-lemma tying a decomposed part's survival to its frontier member's. 20 theorems.
- `AcpFormal/CalibrationReconcile.lean`: `by decide` examples for the reconciliation laws, including the negative case where a copy-with-sources drops while its member survives, a three-generation copy chain proved both bottom-up and through `invalid_copy_gen2`, and a reconciliation that clears covers without touching retention.
- `AcpFormal/Validation.lean`: the frontier half of the kernel's validation layer — `InFrontier` (fuel closure over `children ∪ copyOf`), `LegalPart`/`Legal`, and the guard lemmas: `DuplicateCopy` implied by disjointness plus non-empty parts, `SelfCopy`/`CopyOutsideFrontier` as `Legal` preconditions, `CopyWithSources` load-bearing (`copy_with_sources_widens`), and `empty_part_uncovered` stating the `UncoveredBlock` rationale (§*Version 2c*).
- `AcpFormal/CalibrationValidation.lean`: 8 `by decide` witnesses for the guards (widening copy, self-copy, frontiers, empty part).
- `AcpFormal.lean`, `lakefile.toml`, `lake-manifest.json`, `lean-toolchain`: self-contained Lean project, pinned to 4.19.0 with no Mathlib dependency.
- `rust-probes/probes_calibration.rs`: six executable Rust calibration tests against the pinned source.
- `rust-probes/probes_decompose.rs`: twelve executable Rust tests against the kernel's decomposition and reconciliation implementation, all executed on the snapshot recorded in §*Executed Rust correspondence*.
- `rust-probes/excludep_state_machine.rs`: generated reachable-operation harness, property checks and per-run counts; accepts `ACP_SM_SEEDS` and `ACP_SM_STEPS`.
- `SHA256SUMS`: content hashes for this checkpoint's source/test/config files (not including the report or hash list).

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

**Status and calibration limits (read first).** This section is proved against the abstract model; the *cross-language* calibration is incomplete. At the pinned source (`a981479`) and at the branch head this report was written against (`94c7090`), the Rust tree contains no `copy_of` and no frontier decomposition (`grep -rn "copy_of\|CopyOf\|frontier"` over `*.rs`/`*.md`/`*.toml` returns nothing), so there is no compiled kernel behaviour to calibrate against yet. The API shape formalised here is the kernel owner's specified v2 shape, relayed through the orchestrating session: `Op::Decompose { block, parts }` with `part.copy_of : Option<BlockId>`, coverage `A_i = current covers(target) ∩ provenance(member)`, rejection of overlapping **full** `A_i` even when withdrawn, automatic redistribution by default, dispositions that may withdraw but not invent, empty `parts` accounting-equivalent to Unfold, and `copy_of` edges retained and traversed by provenance, exclusion, recovery and reconciliation. Nothing below is evidence about a Rust implementation that does not exist; it is evidence that the specified semantics is internally consistent and that each promised property follows from stated preconditions.

### Model extension

- `NewBlock.copyOf : Option Nat` and `structure FrontierPart { sources : List Msg; copyOf : Option Nat }`; `Block.copyOf` stores the edge durably, alongside `children`, so recovery/exclusion/reconciliation can traverse it.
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

The operation now exists in the Rust working tree at `94c7090` plus the kernel owner's uncommitted edits: `src/kernel.rs:241` `FrontierPart { sources, children, tier, summary, copy_of }`, `:268` `Op::Decompose`, `:331` `BlockAction::Decompose`, `:1115` retirement `Retired(Decomposed { into })`, `:1413` the plan branch, `:1482 redistribute`, `:1513 resolve_part`, `:1584 frontier_contains`, `:1850-1901` disposition resolution, defects at `:516-532`; durable round trip at `src/store/codec.rs:899/907/915`. This subsection is a **reading** of that code; the executable counterpart is §*Executed Rust correspondence*, which records the snapshot hashes, the commands run, the twelve measured tests and every divergence found.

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

Where the model is **wider** than the kernel (a Lean law therefore never implies the validator accepts a proposal; the kernel accepts a strict subset):

- self-copy (`copyOf = some b` for the replaced block) is modelled, kernel rejects (`SelfCopy`);
- the model lets any earlier block be `copyOf`; the kernel requires membership in the replaced block's frontier (`CopyOutsideFrontier`);
- the model lets a copy part also declare `sources`/`children` (`partProv` concatenates); the kernel rejects that combination (`CopyWithSources`);
- duplicate members are legal in the model when their intersections are empty; the kernel rejects duplicates outright (`DuplicateCopy`) — no calibration case exercises this.

Where the *effect* differs: Rust `carry` on a message the redistribution owns means "take the default", while Lean `Disp.carry` on a covered message performs the Unfold withdrawal (`cover := none`). `decomposeP`/`decomposeWithdrawP` encode the default explicitly as `.set`, so the canonical proposals agree; an arbitrary Rust disposition list does not correspond one-to-one.

Where the model **abstracts away**: `tier` (`TierBelowChild`), summary text
well-formedness (`check_summary`), epochs/`ForeignDependency`/`MissingDependency`, and
the message-list-equals-accounting-domain assumption behind `cov`. The retirement
*reason* is no longer abstracted: `Status` carries `decomposed (into : List Nat)` and
`Action` carries `split`, so a decomposition's parts are recorded and reconciled
against (v2b).

### What would still be missing after the kernel lands

- Execution for the one remaining path: `copy_of` edges across a durable round trip and crash recovery (the codec is read, and the kernel's own suite covers it, but no probe here runs it). Exclusion under a **later** unfold and the kernel's redistribution default compared against `owner` are now executed — see §*Executed Rust correspondence*.
- The kernel's validation layer (`prepare`/`accept`, refs, fences, base views, epochs, `check_recoverable`) is still outside the model, as in §*Findings* 1. §*Version 2c* models the **frontier** half of that layer as an explicit `Legal` precondition; it does not model acceptance itself.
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
2. *Closure, transitive.* Two chained copy edges compose
   (`invalid_copy_gen2`), and hence the whole chain is all-or-nothing
   (`reconciled_copy_chain`). The statement is proved by induction on the given
   chain, not by a generic transitive-closure operator; successive decompositions
   stack edges, so each further generation is another application.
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
closure is a fixpoint in both cases. The execution-linked counterpart is
`rust-probes/probes_decompose.rs` (`reconciliation_closes_over_copy_edges`), which
performs a real epoch rewrite and one `Host::reconcile`, and the sibling's
`tests/frontier.rs` (`reconciliation_drops_copies_with_what_they_copied`,
`reconciliation_keeps_a_decomposition_whose_parts_survive`). Those are
*kernel-measured*; the correspondence between them and the Lean theorems is
asserted, not derived.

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
| `tests/probes_decompose.rs` | `b9ce15ab24d1b9bdee15d895e5eb1dde09254ffee4119ea5e25122847a31d390` |

Command (from the snapshot root, offline, shared target dir):

```
cp <this dir>/rust-probes/probes_decompose.rs tests/
cargo test --offline --test probes_decompose
```

Result: `test result: ok. 12 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out`.
All twelve tests and what each measures on the real kernel:

| test | measured claim |
| --- | --- |
| `decompose_covers_equal_the_intersection_with_part_provenance` | after the commit, each message's cover is exactly the part whose provenance contains it; `Retired(Decomposed { into })` names the created blocks; a copy's `copied` is `[member]`, `children` empty, transitive sources equal the member's, and the member's own status is unchanged by the decomposition |
| `intersections_are_disjoint_while_provenances_overlap` | (a) a part whose intersection is empty is **refused** as `Defect::UncoveredBlock { index: 0 }` with no coverage or id allocation change — a measured divergence, see below; (b) when both parts inherit something and the intersections overlap, the plan is refused as `FrontierOverlap { msg, first: 0, second: 1 }` |
| `full_intersection_overlap_is_refused_even_when_a_disposition_withdraws_it` | overlap of the *full* intersections is rejected before dispositions are consulted; coverage and `next_block` unchanged |
| `a_withdrawing_disposition_removes_the_redistributed_cover` | an omit disposition on a redistributed message clears its cover, leaves it unrendered verbatim and inside no summary |
| `a_disposition_may_not_move_or_invent_frontier_coverage` | both arms: moving a redistributed message to another part and minting a cover the replaced block never held are refused as `FrontierCoverInvented` |
| `empty_frontier_matches_unfold` | empty parts allocate nothing, produce identical covers, verbatim slots and summary slots, and record `Retirement::Unfolded` exactly like `Op::Unfold` |
| `copy_edges_stack_and_exclusion_closes_over_them` | a generation-2 copy inherits through the part; a bare `Op::Exclude` of a message still in a copy's provenance is refused as `ProjectionError::ExcludedProvenance`, and the same proposal that retires the holder is accepted and removes the message from the projection |
| `reconciliation_closes_over_copy_edges` | after a real epoch rewrite of one message, `Host::reconcile` invalidates the copy whose chain it touched, keeps the independent copy, and drops coverage without touching retention |
| `cost_is_one_commit_and_one_block_per_part` | one commit and one block per part; a refused plan allocates nothing; the cover map changes exactly on `covers(target) ∩ ⋃ provenance(parts)` |
| `exclusion_after_a_later_unfold_still_closes_over_copies` | the exclusion obligation is refused while a copy still declares the message and accepted once that copy is unfolded in an earlier commit — closure across proposals rather than within one |
| `automatic_redistribution_matches_explicit_redistribution` | decomposing with no disposition that names a part produces exactly the cover map of an explicit redistribution, and the created ids agree — the kernel's default is the model's `owner` |
| `copy_guards_refuse_self_outside_frontier_and_extra_sources` | `SelfCopy`, `CopyOutsideFrontier` and `CopyWithSources` are each refused, and no refusal allocates a block or moves `next_block` — the three `LegalPart` preconditions are measured, not only read |

**Measured divergence (new).** Lean's `DisjointA` admits a decomposition part whose
intersection with the replaced block's coverage is empty and simply gives that part
nothing; the kernel instead refuses the whole plan with
`Defect::UncoveredBlock { index }` (`src/kernel.rs:1837-1842`, "A block nothing
covers is unreachable material"). Both behaviours are defensible — the kernel's rule
is stricter than the specification the Lean model encodes — so this is recorded as a
divergence between model and implementation, not as a bug in either.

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

**The one acceptance divergence.** Lean *accepts* a decomposition plan whose part has an empty intersection `A_i = current covers(b) ∩ provenance(member)`; the kernel refuses that plan in `prepare` with `Defect::UncoveredBlock { index }` (`src/kernel.rs:1837-1842`). This is not a difference of timing or of wording: it is a difference in which operations are legal, and the resulting states differ observably. The model allocates a block — visible in `blocks`, in `State.next`, and in the retirement's `into` list — while the kernel allocates nothing and leaves the id space untouched, so every later block id differs between the two systems.

`empty_part_uncovered` proves only the *rationale*: if such a part were performed, its block would cover no message at all. It does **not** prove transition equivalence and is not used as if it did. Every statement relating a model `commit` to a Rust commit therefore carries `Legal S b parts` as a hypothesis, which requires per part:

| Guard | Kernel defect | Model treatment | Status |
|---|---|---|---|
| non-empty intersection | `UncoveredBlock` | not excluded; `empty_part_uncovered` shows the block would cover nothing | **precondition** in `Legal` — acceptance differs |
| duplicate `copy_of` | `DuplicateCopy` | `duplicate_copy_A` + `duplicate_copy_refuted`: two source-less parts copying the same member have identical `A_i`, so they either overlap (fails `DisjointA`) or are both empty (previous row) | **implied** by the other two conditions |
| `copy_of = Some(target)` | `SelfCopy` | `self_copy_prov` + `self_copy_takes_all_coverage`: the part inherits `P(b)` verbatim and takes all of `C(b)`; `self_not_in_frontier` shows `b` is not in its own frontier | **precondition**; the model would otherwise accept. **Measured**: probe D9 sees `SelfCopy` |
| member outside the frontier | `CopyOutsideFrontier` | `InFrontier` is membership in the fuel-computed closure of `children ∪ copyOf`; `frontierList_lt` gives the descent, `self_not_in_frontier` the irreflexivity | **precondition** in `Legal`. **Measured**: probe D9 sees `CopyOutsideFrontier` on a live sibling |
| copy part also declaring `sources` | `CopyWithSources` | `copy_with_sources_prov` + `copy_with_sources_widens`: provenance strictly widens past the member's | **load-bearing**; `LegalPart` forbids it. **Measured**: probe D9 sees `CopyWithSources` |

Read the table carefully:

- "Implied" means that a plan satisfying the other `Legal` conjuncts cannot trigger the duplicate check. It does not mean the kernel's check is dead code — it is a fast path that reports a specific defect before allocating ids.
- The child half of `CopyWithSources` (a part declaring `children`) has **no** model counterpart: `newBlockOf` sets `children := []` on every fresh block, so the model cannot express a part that both copies and consumes. The kernel guard is strictly stronger than the model needs.
- `SelfCopy`, `CopyOutsideFrontier` and `CopyWithSources` are preconditions or load-bearing restrictions, not theorems about the kernel. Nothing in `AcpFormal/Validation.lean` proves that the kernel checks them at the right point or reports the right defect — that is **measured**: `copy_guards_refuse_self_outside_frontier_and_extra_sources` (probe D9) drives each guard on the hashed snapshot, asserts the exact `Defect` variant and that no block or id was allocated. What the probe does not establish is that the guard fires on every code path (only the plan path is exercised) or that the defect precedence matches the model's precondition ordering.
- `EdgesBelow` is stated as a hypothesis because the model's states are arbitrary functions `Nat → Option Block`; the kernel maintains it by construction (a fresh block only ever names older ids), but the type alone does not imply it.
- `Legal` is a *modelled precondition*, not a validator: `decomposeP` never consults it, so it constrains the correspondence statements rather than the transition relation. A plan that violates `Legal` still commits in the model.

Calibration for this section lives in `AcpFormal/CalibrationValidation.lean` (8 `by decide` examples): a legal copy part inheriting `[0, 1]`, a copy-with-sources part widening to `[2, 0, 1]` while `partA` stays `[0, 1]`, a self-copy part taking `[0, 1]`, `v1` with no frontier edges, and an empty part allocating `⟨[], [], [], some 1, Status.active⟩` with no cover moving to it.

## Empirical calibration and generated test

**Rust calibration:** six tests reported PASS at `a981479`. The hardest establishment test makes one message part of the provenance of two concurrently rendered summaries, then unfolds both and omits that message in a single accepted transaction. The corresponding Lean construction selects both blocks and produces the same visible items.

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

**Generated operations:** append, explicit retain/omit, explicit-source `Fold` (including partial coverage and pinned covers), `FoldRange` with nested children, unfold, restore, refold, rewrite/reconcile with re-projection. Only *reachable, currently renderable* states receive establishment attempts. The generator enforces the preservation theorem's hypotheses for other transitions; it does not generate groups or exercise durable-host recovery and identity fencing.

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

1. **Confirm full Rust acceptance correspondence.** The Lean transition `commit` does not model `prepare`, refs, fences, base views, epochs, or final `check_recoverable`. The generated-run result is strong but bounded evidence. If a universal claim is desired, model or prove the remaining acceptance obligations, including grouped messages.
2. **Review contract changes separately.** Propose precise replacements for I4, I6, D2 and clarify normal `omit` versus optional strict exclusion. Keep normative design decisions distinct from descriptive findings. Don't patch kernel semantics merely to force an obsolete prose statement true.
3. **Determine whether strict exclusion is a product requirement.** The proof specifies a new obligation set `E` external to current accounting. A production API would need to own that obligation and enforce transition guards over new blocks' transitive provenance and excluded-message retention. The test harness maintains `E` externally; ACP-Rust currently does not.
4. **Broaden empirical scope if justified.** Grouped histories, failure paths after rewrite before re-projection, durable recovery, crash/fencing, and cross-process host limitations are outside the current property. Preserve the distinction between a test witness and a proof.
5. **Independent verification:** rerun Lean and both Rust harnesses against the pinned tree; inspect Lean theorem assumptions and Rust correspondence before using these findings to authorize production changes. Replay reconstruction from `State.applied` across commits and the abstract-intent commutation law were discussed but **not proved**.
6. **Calibrate decomposition and reconciliation against real Rust (executed).** Eleven probes run green against the frontier-12 snapshot — see §*Executed Rust correspondence* for the hashes, the command and the per-test claims. Still open: `copy_of` across a durable round trip and crash recovery. One measured divergence is recorded there (`UncoveredBlock` for an empty intersection, which Lean permits). The remaining unmeasured divergences are the four widening ones (`SelfCopy`, `CopyOutsideFrontier`, `CopyWithSources`, `DuplicateCopy`) and the `carry`-versus-`.set` effect difference; record rather than adjust the model to fit.

## Guardrails for handoff

- No production implementation change is requested by this checkpoint.
- The source and tests are evidence for the **pinned** `a981479` implementation. Revalidate after rebases or behavioral changes.
- The abstract model intentionally omits major kernel subsystems. Do not promote its theorems to universal Rust correctness claims.
- Do not conflate the LAS result with a failing Lean proof or with a proof of zero additional trust.
- **v2 decomposition is proved and measured, against one snapshot.** Every Lean decomposition claim is conditional on its stated hypotheses (`DisjointA`, `CoversBelow`, provenance-avoidance for `Safe`, provenance-membership for `Sound`); the twelve probes measure the corresponding kernel behaviours on the snapshot hashed in §*Executed Rust correspondence*. Re-run the probes if the kernel's production sources change.
- The two `disjointness` readings must not be conflated: `DisjointA` is about the **full intersections** `A_i = cov(b) ∩ P(member)`; provenance alone may overlap, and the model proves exactly that case (`d3`).

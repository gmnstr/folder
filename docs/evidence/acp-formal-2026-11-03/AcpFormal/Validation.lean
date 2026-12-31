import AcpFormal.Decompose

/-!
# `Op::Decompose` validation: the frontier, and the four copy guards

`Decompose.lean` derives the *effect* of an accepted decomposition from `commit`. The kernel
also validates the proposal before anything is allocated, and four of its refusals concern
`copy_of` parts:

| kernel defect        | what it refuses                                                    |
| -------------------- | ------------------------------------------------------------------ |
| `SelfCopy`           | a part whose `copy_of` is the block being replaced                  |
| `CopyOutsideFrontier`| a `copy_of` naming a block outside the replaced block's frontier    |
| `CopyWithSources`    | a copy part that also declares `sources` (or children)              |
| `DuplicateCopy`      | two parts naming the same `copy_of`                                 |

This file puts those four guards on the same footing as `DisjointA`: it defines the frontier the
kernel traverses, states a `Legal` predicate mirroring the guards, and proves which of them are
*implied* by the accounting laws and which are genuinely additional. The results are:

* `duplicate_copy_refuted` — `DuplicateCopy` is **redundant** given `DisjointA` plus nonempty
  intersections: two parts with the same member and no sources of their own have *identical*
  `A_i`, so either they overlap (refused by `DisjointA`) or both are empty (refused by the
  no-empty-part rule). The kernel's own check is therefore a fast path, not a second law.
* `empty_part_uncovered` — a part whose `A_i` is empty gets a fresh block that covers nothing.
  That is exactly the material `Defect::UncoveredBlock` refuses. **This is an acceptance
  difference, not a difference of timing**: Lean's `decomposeP` accepts such a plan and
  allocates the block; the kernel refuses it before allocating anything, so the two systems
  disagree about which proposals are legal and their states differ observably. The theorem
  supplies the *rationale* for the kernel's refusal, not equivalence — see `Legal`.
* `self_copy_prov`, `self_copy_takes_all_coverage` — a self-copy part inherits `P(b)` verbatim
  and, under `Sound`, therefore takes *all* of `C(b)`. The model can state the effect; the
  kernel refuses the edge because a copy of the replaced block is not a member of its own
  frontier (`self_not_in_frontier`).
* `copy_with_sources_prov` — a part carrying both `sources` and `copy_of` has strictly wider
  provenance than the member alone, so `CopyWithSources` is **load-bearing**: without it the
  fresh block could carry provenance the copy edge does not explain.
* `InFrontier`, `frontierList_lt`, `self_not_in_frontier` — the frontier is the transitive
  closure of `children ∪ copyOf`, and it is well founded whenever every edge points to an
  older block.

The frontier closure is computed with `S.next` rounds of one-step expansion; `EdgesBelow` is the
hypothesis that makes that bound sufficient. `EdgesBelow` is a property of states the kernel
builds (children and copy edges always name older blocks) but it is *not* derivable from
`Block`'s type alone, so it is stated, not assumed silently.
-/

namespace Acp

/-! ## The block-graph frontier -/

/-- Direct successors of a block in the frontend graph: consumed children and the copy edge. -/
def succs (S : State) (b : Nat) : List Nat :=
  match S.blocks b with
  | none => []
  | some bl => bl.children ++ (match bl.copyOf with | some d => [d] | none => [])

/-- One round of closure: keep what we have and add every successor of every member. -/
def closeStep (S : State) (acc : List Nat) : List Nat :=
  acc ++ acc.flatMap (succs S)

/-- `n` rounds of closure. The frontier is acyclic, so `S.next` rounds reach every member. -/
def closeN (S : State) : Nat → List Nat → List Nat
  | 0, acc => acc
  | Nat.succ n, acc => closeN S n (closeStep S acc)

theorem closeN_succ (S : State) (n : Nat) (acc : List Nat) :
    closeN S (Nat.succ n) acc = closeN S n (closeStep S acc) := rfl

/-- Frontier of `b`: every block reachable from `b` through children and copy edges, not
counting `b` itself (the kernel tests membership against the target's descendants). -/
def frontierList (S : State) (b : Nat) : List Nat :=
  (closeN S S.next (succs S b)).filter (fun c => decide (c ≠ b))

/-- `c` is a member of `b`'s frontier, as `frontier_contains` tests it. -/
def InFrontier (S : State) (b : Nat) (c : Nat) : Prop := c ∈ frontierList S b

/-- Every child and copy edge of every block points to a strictly older block. This is what
makes the frontier well founded; the kernel maintains it because a block can only name blocks
that already existed when it was created. -/
def EdgesBelow (S : State) : Prop :=
  ∀ (b : Nat) (bl : Block), S.blocks b = some bl →
    ∀ c : Nat, c ∈ bl.children ∨ bl.copyOf = some c → c < b

theorem succs_lt (S : State) (hE : EdgesBelow S) {b : Nat} {bl : Block}
    (hb : S.blocks b = some bl) {c : Nat} (h : c ∈ succs S b) : c < b := by
  have hs : succs S b = bl.children ++ (match bl.copyOf with | some d => [d] | none => []) := by
    simp [succs, hb]
  rw [hs] at h
  rcases List.mem_append.mp h with h1 | h2
  · exact hE b bl hb c (Or.inl h1)
  · cases hc : bl.copyOf with
    | none => simp [hc] at h2
    | some d =>
      simp [hc] at h2
      exact h2.symm ▸ hE b bl hb d (Or.inr hc)

theorem closeN_lt (S : State) (hE : EdgesBelow S) (k : Nat) :
    ∀ (n : Nat) (acc : List Nat), (∀ c ∈ acc, c < k) →
      ∀ c ∈ closeN S n acc, c < k := by
  intro n
  induction n with
  | zero =>
    intro acc h c hc
    exact h c hc
  | succ n ih =>
    intro acc h c hc
    have h' : ∀ d ∈ closeStep S acc, d < k := by
      intro d hd
      rcases List.mem_append.mp hd with h1 | h2
      · exact h d h1
      · rcases List.mem_flatMap.mp h2 with ⟨e, he, hde⟩
        cases hb : S.blocks e with
        | none => simp [succs, hb] at hde
        | some bl => exact Nat.lt_trans (succs_lt S hE hb hde) (h e he)
    rw [closeN_succ] at hc
    exact ih (closeStep S acc) h' c hc

/-- Every frontier member is older than the block it is a frontier of. -/
theorem frontierList_lt (S : State) (hE : EdgesBelow S) {b c : Nat}
    (h : c ∈ frontierList S b) : c < b := by
  have h1 : c ∈ closeN S S.next (succs S b) := (List.mem_filter.mp h).1
  refine closeN_lt S hE b S.next (succs S b) ?_ c h1
  intro d hd
  cases hb : S.blocks b with
  | none => simp [succs, hb] at hd
  | some bl => exact succs_lt S hE hb hd

/-- A block is never a member of its own frontier. -/
theorem self_not_in_frontier (S : State) (hE : EdgesBelow S) (b : Nat) :
    ¬ InFrontier S b b := by
  intro h
  exact Nat.lt_irrefl b (frontierList_lt S hE h)

/-! ## The four copy guards, stated -/

/-- A part that satisfies the kernel's copy guards: it does not copy the block it replaces, a copy
part declares neither sources nor children of its own (`resolve_part`, `src/kernel.rs:1539-1541`),
and it copies a frontier member.

The two halves of `CopyWithSources` are both here: a copying part inherits the member's provenance,
so declaring sources of its own would widen coverage the decomposition never had, and declaring
children would consume blocks it must not retire. Only a non-copying part may declare sources or
consume children, and the consuming family is modelled in `AcpFormal.Family`.

Frontier membership is the third guard; it lives in `Legal`, which has the state in hand. -/
def LegalPart (S : State) (b : Nat) (pt : FrontierPart) : Prop :=
  pt.copyOf ≠ some b ∧
    (pt.copyOf = none ∨ pt.sources = []) ∧
    (∀ c, pt.copyOf = some c → pt.children = []) ∧
    (∀ c, pt.copyOf = some c → InFrontier S b c)

/-- The kernel's decomposition validation, as a predicate on the proposal:
per-part copy guards, pairwise disjoint `A_i`, and no part left with nothing to take over. -/
def Legal (S : State) (b : Nat) (parts : List FrontierPart) : Prop :=
  (∀ (i : Nat) (hi : i < parts.length), LegalPart S b (parts.get ⟨i, hi⟩)) ∧
    DisjointA S b parts ∧
    (∀ (i : Nat) (hi : i < parts.length), partA S b (parts.get ⟨i, hi⟩) ≠ [])

/-! ## `DuplicateCopy` is implied, not additional -/

/-- A copy part with no sources of its own carries exactly the member's provenance. -/
theorem copy_part_prov (S : State) (c : Nat) : partProv S ⟨[], some c, []⟩ = S.prov c := by
  simp [partProv]

/-- Hence `A_i` for a copy part is `C(b) ∩ P(member)`. -/
theorem partA_copy_eq (S : State) (b : Nat) (c : Nat) :
    partA S b ⟨[], some c, []⟩ = (cov S b).filter (fun m => decide (m ∈ S.prov c)) := by
  simp [partA, partProv]

/-- Two source-less, child-less parts with the same member have *identical* intersections. -/
theorem duplicate_copy_A (S : State) (b : Nat) {pt₁ pt₂ : FrontierPart}
    (h1 : pt₁.sources = []) (h2 : pt₂.sources = [])
    (hk1 : pt₁.children = []) (hk2 : pt₂.children = [])
    (hc : pt₁.copyOf = pt₂.copyOf) :
    partA S b pt₁ = partA S b pt₂ := by
  simp [partA, partProv, h1, h2, hk1, hk2, hc]

/-- So `DuplicateCopy` follows from disjointness and non-emptiness: identical nonempty
intersections overlap, and `DisjointA` refuses that. The kernel's explicit check is a fast
path, not an independent law. -/
theorem duplicate_copy_refuted (S : State) (b : Nat) (parts : List FrontierPart)
    (hdj : DisjointA S b parts) {i j : Nat} (hi : i < parts.length) (hj : j < parts.length)
    (hne : i ≠ j)
    (hs1 : (parts.get ⟨i, hi⟩).sources = [])
    (hs2 : (parts.get ⟨j, hj⟩).sources = [])
    (hk1 : (parts.get ⟨i, hi⟩).children = [])
    (hk2 : (parts.get ⟨j, hj⟩).children = [])
    (hc : (parts.get ⟨i, hi⟩).copyOf = (parts.get ⟨j, hj⟩).copyOf)
    (hni : partA S b (parts.get ⟨i, hi⟩) ≠ []) : False := by
  cases hA : partA S b (parts.get ⟨i, hi⟩) with
  | nil => exact absurd hA hni
  | cons m ms =>
    have hm : m ∈ partA S b (parts.get ⟨i, hi⟩) := by rw [hA]; simp
    have hEq := duplicate_copy_A S b hs1 hs2 hk1 hk2 hc
    exact hdj i j hi hj hne m hm (hEq ▸ hm)

/-! ## The empty part covers nothing (`UncoveredBlock`) -/

/-- **This is an acceptance divergence, not a timing difference.** `decomposeP` is total over
parts: it *accepts* a plan whose part `i` has `A_i = []` and allocates a block for it. The
kernel refuses such a plan at `prepare` (`Defect::UncoveredBlock { index }`), so the two
systems disagree about which proposals are legal, and the resulting states differ observably:
the model allocates an extra block, shifts every later block id and records a retirement
`Decomposed { into }` that includes it.

What this theorem establishes is the *rationale*, not transition equivalence: if such a part
were performed, its block would cover no message — the unreachable material the kernel's
comment names. It does **not** show that accepting and refusing reach the same state; they do
not.

The divergence is in the **functions**, not in the accepted relations. `decomposeP` and
`commit` are total, so an uncovered plan still has a value; the relations that speak about
acceptance refuse it exactly as the kernel does:
`Acp.Decomposes` carries `Legal`, whose last conjunct is `partA S b (parts.get ⟨i, hi⟩) ≠ []`,
and `Acp.DecomposesF`/`Acp.DecomposesE` (`AcpFormal/Family.lean`) carry `LegalF`/`LegalD`,
whose per-part requirement is `Claimed`/`Claims` — the kernel's own rule, "some message claims
this part". For parts with `children = []` the two forms coincide (`Claimed i` holds exactly
when `partA … ≠ []`), which `legalF_of_legal`, `legal_of_legalF` and
`decomposesF_iff_decomposes` prove. So a claim relating a model `commit` to a Rust commit
carries `Legal` (or `LegalF`) as an explicit precondition, and no claim reads the bare
function `decomposeP` as an accepted transition. -/
theorem empty_part_uncovered (S : State) (b : Nat) (parts : List FrontierPart)
    (hb : b < S.next) (hbelow : CoversBelow S) (i : Nat) (hi : i < parts.length)
    (hA : partA S b (parts.get ⟨i, hi⟩) = []) :
    ∀ m : Msg, ((commit S (decomposeP S b parts)).acc m).cover ≠ some (S.next + i) := by
  intro m hm
  rcases decompose_cover_cases S b parts hb m (S.next + i) hm with ⟨j, hown, hc⟩ | ⟨hold, _⟩
  · obtain ⟨hj, hmj⟩ := owner_index S b parts m j hown
    have hji : j = i := (Nat.add_left_cancel hc).symm
    have hA' : partA S b (parts.get ⟨j, hj⟩) = [] := by
      have hfin : (⟨j, hj⟩ : Fin parts.length) = ⟨i, hi⟩ := Fin.ext hji
      rw [hfin]
      exact hA
    rw [hA'] at hmj
    exact absurd hmj List.not_mem_nil
  · have hlt := hbelow m (S.next + i) hold
    omega

/-! ## `SelfCopy`: the model's effect, and why the kernel refuses the edge -/

/-- A self-copy part inherits the replaced block's provenance verbatim. -/
theorem self_copy_prov (S : State) (b : Nat) : partProv S ⟨[], some b, []⟩ = S.prov b := by
  simp [partProv]

/-- Under `Sound` every message the block covers is in its own provenance, so a source-less
self-copy takes *all* of `C(b)`. The model can therefore evaluate the proposal; the kernel
refuses it, and the reason is structural (`self_not_in_frontier`), not accounting. -/
theorem self_copy_takes_all_coverage (S : State) (b : Nat) (hsound : Sound S)
    {m : Msg} (hmem : m ∈ S.hist) (hc : (S.acc m).cover = some b) :
    m ∈ partA S b ⟨[], some b, []⟩ := by
  obtain ⟨bl, hbl, hprov⟩ := hsound m b hc
  refine List.mem_filter.mpr ⟨?_, ?_⟩
  · exact List.mem_filter.mpr ⟨hmem, by simp [covers, hc]⟩
  · show decide (m ∈ partProv S ⟨[], some b, []⟩) = true
    rw [self_copy_prov]
    simp [State.prov, hbl, hprov]

/-! ## `CopyWithSources` is load-bearing -/

/-- A part carrying both `sources` and `copy_of` has the union as provenance. -/
theorem copy_with_sources_prov (S : State) (srcs : List Msg) (c : Nat) :
    partProv S ⟨srcs, some c, []⟩ = srcs ++ S.prov c := by
  simp [partProv]

/-- The member's provenance is contained in the widened provenance. -/
theorem prov_subset_copy_with_sources (S : State) (srcs : List Msg) (c : Nat) :
    ∀ m ∈ S.prov c, m ∈ partProv S ⟨srcs, some c, []⟩ := by
  intro m hm
  rw [copy_with_sources_prov]
  exact List.mem_append.mpr (Or.inr hm)

/-- A declared source that the member does not carry is *new* provenance the copy edge does
not explain — the widening the guard forbids. -/
theorem copy_with_sources_widens (S : State) (srcs : List Msg) (c : Nat) {m : Msg}
    (hm : m ∈ srcs) (hnot : m ∉ S.prov c) :
    m ∈ partProv S ⟨srcs, some c, []⟩ ∧ m ∉ S.prov c :=
  ⟨by rw [copy_with_sources_prov]; exact List.mem_append.mpr (Or.inl hm), hnot⟩

/-! ## Single-part plans, for calibration -/

/-- A source-only part with no copy edge satisfies the per-part copy guards. -/
theorem legalPart_none (S : State) (b : Nat) (srcs : List Msg) : LegalPart S b ⟨srcs, none, []⟩ := by
  refine ⟨?_, ?_, ?_, ?_⟩
  · simp
  · exact Or.inl rfl
  · intro c hc
    exact absurd hc (by simp)
  · intro c hc
    exact absurd hc (by simp)

/-- The child half of `CopyWithSources`: a legal copy part declares no children, so it retires
nothing and inherits exactly the member's provenance. -/
theorem legalPart_copy_children (S : State) (b : Nat) {pt : FrontierPart} (h : LegalPart S b pt)
    {c : Nat} (hc : pt.copyOf = some c) : pt.children = [] :=
  have h' : pt.copyOf ≠ some b ∧
      ((pt.copyOf = none ∨ pt.sources = []) ∧
        (∀ c, pt.copyOf = some c → pt.children = []) ∧
        (∀ c, pt.copyOf = some c → InFrontier S b c)) := h
  h'.2.2.1 c hc

/-- The only index into a one-part list is `0`. -/
theorem get_single (pt : FrontierPart) (i : Nat) (hi : i < [pt].length) :
    [pt].get ⟨i, hi⟩ = pt := by
  have h1 : i < 1 := by simpa using hi
  have h0 : i = 0 := by omega
  subst h0
  rfl

/-- A one-part plan is legal exactly when that part passes the copy guards, consumes no children,
and takes over something. For this family that is exactly what the kernel requires; a part that
consumes a child is outside the family and may be accepted with an empty intersection. -/
theorem legal_single (S : State) (b : Nat) (pt : FrontierPart)
    (hg : LegalPart S b pt) (hA : partA S b pt ≠ []) : Legal S b [pt] := by
  refine ⟨?_, ?_, ?_⟩
  · intro i hi; rw [get_single pt i hi]; exact hg
  · intro i j hi hj hne _ _ _
    have hi1 : i < 1 := by simpa using hi
    have hj1 : j < 1 := by simpa using hj
    exact hne (by omega)
  · intro i hi; rw [get_single pt i hi]; exact hA

/-! ## The legal decomposition transition

`decomposeP` and `commit` are total: they compute a proposal and its effect for *every* part
list, including one the kernel refuses. The kernel's acceptance condition is therefore modelled
as a guarded transition, `Decomposes`, rather than by making the effect partial. A decomposition
happens only when `Legal` holds. `Legal` includes the nonempty requirement, which is exact for
every part this model can express: `FrontierPart` here has no `children` field, so a part consumes
nothing and the only way it can be claimed is a redistributed default — an empty intersection
therefore leaves it unclaimed, and the kernel refuses exactly such a plan.
A part that consumes a live child can be claimed by a carried message whose cover that child is,
so the kernel may accept an empty intersection there; that family is outside this model by
construction — the type cannot state it — and is measured, not modelled. Making the step itself
partial would have changed the type of every
existing theorem; guarding the relation leaves all of them intact and applies them to exactly the
plans the kernel accepts within the modelled family. -/

/-- The legal decomposition transition: `S` replaces block `b` along `parts`, yielding `S'`. -/
def Decomposes (S : State) (b : Nat) (parts : List FrontierPart) (S' : State) : Prop :=
  Legal S b parts ∧ S' = commit S (decomposeP S b parts)

/-- The transition is exactly "legal, and the state is the effect of the proposal". -/
theorem decomposes_iff (S : State) (b : Nat) (parts : List FrontierPart) (S' : State) :
    Decomposes S b parts S' ↔ Legal S b parts ∧ S' = commit S (decomposeP S b parts) :=
  Iff.rfl

/-- A legal proposal has a successor. -/
theorem decomposes_of_legal (S : State) (b : Nat) (parts : List FrontierPart)
    (h : Legal S b parts) : Decomposes S b parts (commit S (decomposeP S b parts)) :=
  ⟨h, rfl⟩

/-- Every legal transition satisfies the kernel's validation predicate. -/
theorem decomposes_legal (S : State) (b : Nat) (parts : List FrontierPart) (S' : State)
    (h : Decomposes S b parts S') : Legal S b parts :=
  h.1

/-- Any legal successor of a proposal is the one the model computes. -/
theorem decomposes_eq_commit (S : State) (b : Nat) (parts : List FrontierPart) (S' : State)
    (h : Decomposes S b parts S') : S' = commit S (decomposeP S b parts) :=
  h.2

/-- Decomposition is a function: a proposal has at most one legal successor. -/
theorem decomposes_deterministic (S : State) (b : Nat) (parts : List FrontierPart)
    {S₁ S₂ : State} (h₁ : Decomposes S b parts S₁) (h₂ : Decomposes S b parts S₂) : S₁ = S₂ := by
  rw [decomposes_eq_commit S b parts S₁ h₁, decomposes_eq_commit S b parts S₂ h₂]

/-- **The kernel's `Defect::UncoveredBlock`**, within the modelled family: an empty intersection
leaves a part with nothing to take over, so no `S'` satisfies `Decomposes` and the kernel refuses
the plan in `prepare`, before allocating ids.

The scope matters. This model's `FrontierPart` has no `children` field, so every part it can
describe consumes nothing, and for those parts a redistributed default is the only way to be
claimed — which is why the emptiness is fatal. The kernel's part type also carries `children`, and
a part that consumes a live child is claimed by the carried messages whose current cover is that
child (`claim`, `src/kernel.rs:1855-1910`), so the kernel can accept an empty intersection there.
That family is outside the model and is measured by probe D16; see `REPORT.md` §*Version 2c*. -/
theorem no_decomposes_of_uncovered (S : State) (b : Nat) (parts : List FrontierPart)
    (i : Nat) (hi : i < parts.length) (hA : partA S b (parts.get ⟨i, hi⟩) = []) :
    ¬ ∃ S', Decomposes S b parts S' := by
  rintro ⟨S', h, _⟩
  exact h.2.2 i hi hA

/-- Every part of a legal transition takes over at least one message. -/
theorem decomposes_nonempty (S : State) (b : Nat) (parts : List FrontierPart) (S' : State)
    (h : Decomposes S b parts S') (i : Nat) (hi : i < parts.length) :
    partA S b (parts.get ⟨i, hi⟩) ≠ [] :=
  h.1.2.2 i hi

/-- The empty frontier carries no obligations: no parts, no intersections, no coverage. -/
theorem legal_nil (S : State) (b : Nat) : Legal S b [] := by
  refine ⟨?_, ?_, ?_⟩
  · intro i hi; exact absurd hi (Nat.not_lt_zero i)
  · intro i j hi _ _; exact absurd hi (Nat.not_lt_zero i)
  · intro i hi; exact absurd hi (Nat.not_lt_zero i)

/-- **The empty frontier is `Unfold`.** An empty part list is legal — the kernel's nonempty
requirement is vacuous over zero parts — and its effect is exactly `unfoldP`, so restricting
the transition to legal plans leaves `decompose_empty_eq_unfold` unchanged. -/
theorem decomposes_empty (S : State) (b : Nat) :
    Decomposes S b [] (commit S (unfoldP b)) :=
  ⟨legal_nil S b, (decompose_empty_eq_unfold S b).symm⟩

/-- Preservation is unchanged by the guard: a legal commit is sound and bounded. -/
theorem decomposes_sound (S : State) (b : Nat) (parts : List FrontierPart) (S' : State)
    (h : Decomposes S b parts S') (hb : b < S.next) (hsound : Sound S) (hbd : Bounded S) :
    Sound S' ∧ Bounded S' := by
  rw [decomposes_eq_commit S b parts S' h]
  exact decompose_sound S b parts hb hsound hbd

/-- Exclusion is likewise preserved by a legal commit. -/
theorem decomposes_safe (E : Msg → Prop) (S : State) (b : Nat) (parts : List FrontierPart)
    (S' : State) (h : Decomposes S b parts S') (hb : b < S.next) (hsafe : Safe E S)
    (hsound : Sound S) (hprov : ∀ pt ∈ parts, ∀ m, E m → m ∈ partProv S pt → False)
    (hnoret : ∀ m, E m → (S.acc m).retain = false) : Safe E S' := by
  rw [decomposes_eq_commit S b parts S' h]
  exact decompose_safe E S b parts hb hsafe hsound hprov hnoret

/-! ### Dispositions: carried and explicit coverage

The kernel's accounting is one three-way decision on the fate of a message's current cover
(`account_entry`, `src/kernel.rs:1200-1240` with `retired_targets`): a consumed or replaced
block moves the claim to the parent (`Fate::Parent`) or to the redistributed part
(`Fate::Split`), a dropped block withdraws it (`Fate::Dropped`), and an untouched block leaves
it alone. The model's `remap` makes the same three-way decision.

The one piece the model does not have to *check* is the kernel's rule that a carried
disposition may claim the redistributed default: `decomposeP` writes that default out
explicitly, so the canonical proposal is the carry-only proposal with its defaults named.
`carryAsDefault` turns that translation into a definition and `decomposeP_disp_eq` proves the
canonical proposal is exactly it, so the decomposition theorems carry no hidden premise about
what a carried disposition means. The claim is a translation, not an identity of encodings:
the kernel's carry and the model's carry agree on every message the redistribution does not
own, and on an owned message the kernel's carry *is* the explicit cover the model writes.
-/

/-- The disposition a kernel *carry* encodes on a message the redistribution owns: the default
part, carrying the accepted retention and omission; plain `carry` everywhere else. -/
def carryAsDefault (S : State) (b : Nat) (parts : List FrontierPart) (m : Msg) : Disp :=
  match owner S b parts m with
  | some i => Disp.set (S.acc m).retain (some i) (S.acc m).omitted
  | none => Disp.carry

/-- `decomposeP`'s dispositions are the carry encoding with the defaults named. -/
theorem decomposeP_disp_eq (S : State) (b : Nat) (parts : List FrontierPart) :
    (decomposeP S b parts).disp = carryAsDefault S b parts := by
  funext m
  rw [decomposeP]
  rfl

/-- On an owned message the translation names the part. -/
theorem carryAsDefault_owned (S : State) (b : Nat) (parts : List FrontierPart) (m : Msg)
    (i : Nat) (h : owner S b parts m = some i) :
    carryAsDefault S b parts m = Disp.set (S.acc m).retain (some i) (S.acc m).omitted := by
  simp only [carryAsDefault, h]

/-- Off the redistribution the translation is plain carry — the kernel's "leave it alone". -/
theorem carryAsDefault_unowned (S : State) (b : Nat) (parts : List FrontierPart) (m : Msg)
    (h : owner S b parts m = none) : carryAsDefault S b parts m = Disp.carry := by
  simp only [carryAsDefault, h]

/-- The kernel's `withdraw`: clear the cover and restore retention unless the message was
explicitly omitted (`src/kernel.rs:2324-2329`). -/
def withdrawEntry (e : Acc) : Acc :=
  { e with cover := none, retain := if !e.retain && !e.omitted then true else e.retain }

/-- A split that owns nothing for this message withdraws the cover of the replaced block: the
model's `remap` row for `Fate::Split` without a redistributed owner, matching `withdraw`. -/
theorem split_withdraws (next b n : Nat) (e : Acc) :
    remap next [Action.split b n] { e with cover := some b } = withdrawEntry e := by
  cases e with
  | mk retain cover omitted => simp [remap, withdrawEntry, target]

/-- Coverage taken over is monotone in provenance: a part whose provenance is contained in
another's takes over a subset of the coverage. -/
theorem partA_mono (S : State) (b : Nat) {ptInner ptOuter : FrontierPart}
    (h : ∀ m, m ∈ partProv S ptInner → m ∈ partProv S ptOuter) :
    ∀ m, m ∈ partA S b ptInner → m ∈ partA S b ptOuter := by
  intro m hm
  obtain ⟨h1, h2⟩ := List.mem_filter.mp hm
  exact List.mem_filter.mpr ⟨h1, by simpa using h m (by simpa using h2)⟩

/-- Two parts on nested provenances cannot split the shared coverage: the inner part's
intersection is contained in the outer's, so disjointness forces it empty and the nonempty
requirement refuses the plan. This is why "provenances may overlap, coverage may not" is never
satisfied by handing the same message to both parts. -/
theorem disjoint_nested_implies_empty (S : State) (b : Nat) (parts : List FrontierPart)
    (hdisj : DisjointA S b parts) {i j : Nat} (hi : i < parts.length) (hj : j < parts.length)
    (hij : i ≠ j)
    (h : ∀ m, m ∈ partProv S (parts.get ⟨j, hj⟩) → m ∈ partProv S (parts.get ⟨i, hi⟩)) :
    partA S b (parts.get ⟨j, hj⟩) = [] := by
  cases hl : partA S b (parts.get ⟨j, hj⟩) with
  | nil => rfl
  | cons m ms =>
      have hmem : m ∈ partA S b (parts.get ⟨j, hj⟩) := by
        rw [hl]
        exact List.mem_cons_self
      exact absurd (hdisj i j hi hj hij m (partA_mono S b h m hmem) hmem) (by simp)

/-- The copy-part specialisation: nested member provenance nests the taken coverage. -/
theorem copy_partA_mono (S : State) (b : Nat) {cInner cOuter : Nat}
    (h : ∀ m, m ∈ S.prov cInner → m ∈ S.prov cOuter) :
    ∀ m, m ∈ partA S b ⟨[], some cInner, []⟩ → m ∈ partA S b ⟨[], some cOuter, []⟩ :=
  partA_mono S b (by simpa [partProv] using h)

end Acp

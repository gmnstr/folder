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

/-- A part that satisfies the kernel's copy guards: it does not copy the block it replaces,
and a copy part declares no sources of its own. (Children are dropped by `newBlockOf`, so a
part's `children` field is inert in this model and the kernel's child half of `CopyWithSources`
has no model counterpart — see `REPORT.md`.)

Frontier membership is the third guard; it lives in `Legal`, which has the state in hand. -/
def LegalPart (S : State) (b : Nat) (pt : FrontierPart) : Prop :=
  pt.copyOf ≠ some b ∧
    (pt.copyOf = none ∨ pt.sources = []) ∧
    (∀ c, pt.copyOf = some c → InFrontier S b c)

/-- The kernel's decomposition validation, as a predicate on the proposal:
per-part copy guards, pairwise disjoint `A_i`, and no part left with nothing to take over. -/
def Legal (S : State) (b : Nat) (parts : List FrontierPart) : Prop :=
  (∀ (i : Nat) (hi : i < parts.length), LegalPart S b (parts.get ⟨i, hi⟩)) ∧
    DisjointA S b parts ∧
    (∀ (i : Nat) (hi : i < parts.length), partA S b (parts.get ⟨i, hi⟩) ≠ [])

/-! ## `DuplicateCopy` is implied, not additional -/

/-- A copy part with no sources of its own carries exactly the member's provenance. -/
theorem copy_part_prov (S : State) (c : Nat) : partProv S ⟨[], some c⟩ = S.prov c := by
  simp [partProv]

/-- Hence `A_i` for a copy part is `C(b) ∩ P(member)`. -/
theorem partA_copy_eq (S : State) (b : Nat) (c : Nat) :
    partA S b ⟨[], some c⟩ = (cov S b).filter (fun m => decide (m ∈ S.prov c)) := by
  simp [partA, partProv]

/-- Two source-less parts with the same member have *identical* intersections. -/
theorem duplicate_copy_A (S : State) (b : Nat) {pt₁ pt₂ : FrontierPart}
    (h1 : pt₁.sources = []) (h2 : pt₂.sources = []) (hc : pt₁.copyOf = pt₂.copyOf) :
    partA S b pt₁ = partA S b pt₂ := by
  simp [partA, partProv, h1, h2, hc]

/-- So `DuplicateCopy` follows from disjointness and non-emptiness: identical nonempty
intersections overlap, and `DisjointA` refuses that. The kernel's explicit check is a fast
path, not an independent law. -/
theorem duplicate_copy_refuted (S : State) (b : Nat) (parts : List FrontierPart)
    (hdj : DisjointA S b parts) {i j : Nat} (hi : i < parts.length) (hj : j < parts.length)
    (hne : i ≠ j)
    (hs1 : (parts.get ⟨i, hi⟩).sources = [])
    (hs2 : (parts.get ⟨j, hj⟩).sources = [])
    (hc : (parts.get ⟨i, hi⟩).copyOf = (parts.get ⟨j, hj⟩).copyOf)
    (hni : partA S b (parts.get ⟨i, hi⟩) ≠ []) : False := by
  cases hA : partA S b (parts.get ⟨i, hi⟩) with
  | nil => exact absurd hA hni
  | cons m ms =>
    have hm : m ∈ partA S b (parts.get ⟨i, hi⟩) := by rw [hA]; simp
    have hEq := duplicate_copy_A S b hs1 hs2 hc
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
not. Any claim relating a model `commit` to a Rust commit therefore carries `Legal` (which
requires `A_i ≠ []`) as an explicit precondition. -/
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
theorem self_copy_prov (S : State) (b : Nat) : partProv S ⟨[], some b⟩ = S.prov b := by
  simp [partProv]

/-- Under `Sound` every message the block covers is in its own provenance, so a source-less
self-copy takes *all* of `C(b)`. The model can therefore evaluate the proposal; the kernel
refuses it, and the reason is structural (`self_not_in_frontier`), not accounting. -/
theorem self_copy_takes_all_coverage (S : State) (b : Nat) (hsound : Sound S)
    {m : Msg} (hmem : m ∈ S.hist) (hc : (S.acc m).cover = some b) :
    m ∈ partA S b ⟨[], some b⟩ := by
  obtain ⟨bl, hbl, hprov⟩ := hsound m b hc
  refine List.mem_filter.mpr ⟨?_, ?_⟩
  · exact List.mem_filter.mpr ⟨hmem, by simp [covers, hc]⟩
  · show decide (m ∈ partProv S ⟨[], some b⟩) = true
    rw [self_copy_prov]
    simp [State.prov, hbl, hprov]

/-! ## `CopyWithSources` is load-bearing -/

/-- A part carrying both `sources` and `copy_of` has the union as provenance. -/
theorem copy_with_sources_prov (S : State) (srcs : List Msg) (c : Nat) :
    partProv S ⟨srcs, some c⟩ = srcs ++ S.prov c := by
  simp [partProv]

/-- The member's provenance is contained in the widened provenance. -/
theorem prov_subset_copy_with_sources (S : State) (srcs : List Msg) (c : Nat) :
    ∀ m ∈ S.prov c, m ∈ partProv S ⟨srcs, some c⟩ := by
  intro m hm
  rw [copy_with_sources_prov]
  exact List.mem_append.mpr (Or.inr hm)

/-- A declared source that the member does not carry is *new* provenance the copy edge does
not explain — the widening the guard forbids. -/
theorem copy_with_sources_widens (S : State) (srcs : List Msg) (c : Nat) {m : Msg}
    (hm : m ∈ srcs) (hnot : m ∉ S.prov c) :
    m ∈ partProv S ⟨srcs, some c⟩ ∧ m ∉ S.prov c :=
  ⟨by rw [copy_with_sources_prov]; exact List.mem_append.mpr (Or.inl hm), hnot⟩

end Acp

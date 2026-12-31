import AcpFormal.Family

/-!
# Calibration for the consuming family

Concrete witnesses for `AcpFormal/Family.lean`. Message `n` here is `message (n+1)` in the Rust
probes.

The fixture `fA` has two active blocks: block `0` covers messages `0` and `1`, block `1` covers
messages `2` and `3`. The plan decomposes block `0` into

* `pTake`, which declares messages `0` and `1` and so takes over the whole old coverage, and
* `pChild`, which declares no source and consumes block `1`, taking over nothing from the
  redistribution.

`partA fA 0 pChild` is empty — this is exactly the case the kernel accepts and an
"every part is nonempty" guard would have refused.
-/

namespace Acp

namespace FamilyExamples

def f0 : State := init [0, 1, 2, 3]

def fA : State :=
  commit f0
    ⟨[⟨[0, 1], [], none⟩, ⟨[2, 3], [], none⟩], [],
      dispOf [(0, Disp.cover 0), (1, Disp.cover 0), (2, Disp.cover 1), (3, Disp.cover 1)]⟩

def pTake : FrontierPart := ⟨[0, 1], none, []⟩

def pChild : FrontierPart := ⟨[], none, [1]⟩

def plan : List FrontierPart := [pTake, pChild]

/-- The empty part: no source, no copy, no consumed child — claimed by nothing. -/
def pEmpty : FrontierPart := { sources := [], copyOf := none, children := [] }

/-! ### The two intersections

`pTake` takes the whole old coverage; `pChild` takes nothing from the redistribution and is
handed block `1`'s messages instead. -/

example : partA fA 0 pTake = [0, 1] := by decide

example : partA fA 0 pChild = [] := by decide

example : consumes plan 1 = some 1 := by decide

example : handOver fA 0 plan 0 = some 0 := by decide

example : handOver fA 0 plan 2 = some 1 := by decide

example : Claimed fA 0 plan 1 := ⟨2, by decide, by decide⟩

/-! ### The plan is accepted

Every part is claimed, the consumed child is live and below the replaced block's id, and the
intersections are disjoint (one of them is empty). -/

theorem legalPart_pTake : LegalPart fA 0 pTake := by
  simp [LegalPart, pTake]

theorem legalPart_pChild : LegalPart fA 0 pChild := by
  simp [LegalPart, pChild]

theorem plan_len : plan.length = 2 := by decide

theorem next_fA : fA.next = 2 := by decide

theorem legalF_plan : LegalF fA 0 plan := by
  refine ⟨?_, ?_, ?_, ?_, ?_⟩
  · intro i hi
    match i with
    | 0 => simpa [plan] using legalPart_pTake
    | 1 => simpa [plan] using legalPart_pChild
    | n + 2 => exact absurd hi (by rw [plan_len] at hi; omega)
  · intro i hi
    match i with
    | 0 => exact ⟨0, by decide, by decide⟩
    | 1 => exact ⟨2, by decide, by decide⟩
    | n + 2 => exact absurd hi (by rw [plan_len] at hi; omega)
  · intro i hi c hc
    match i with
    | 0 => simp [plan, pTake] at hc
    | 1 =>
      have hc' : c = 1 := by simpa [plan, pChild] using hc
      rw [next_fA]
      omega
    | n + 2 => exact absurd hi (by rw [plan_len] at hi; omega)
  · intro i hi
    match i with
    | 0 => simp [plan, pTake]
    | 1 => simp [plan, pChild]
    | n + 2 => exact absurd hi (by rw [plan_len] at hi; omega)
  · intro i j hi hj hij m hm1 hm2
    match i, j with
    | 0, 0 => exact absurd rfl hij
    | 1, 1 => exact absurd rfl hij
    | 0, 1 =>
      have hget : plan.get ⟨1, hj⟩ = pChild := by simp [plan]
      have hA1 : partA fA 0 pChild = [] := by decide
      rw [hget, hA1] at hm2
      simp at hm2
    | 1, 0 =>
      have hget : plan.get ⟨1, hi⟩ = pChild := by simp [plan]
      have hA1 : partA fA 0 pChild = [] := by decide
      rw [hget, hA1] at hm1
      simp at hm1
    | n + 2, _ => exact absurd hi (by rw [plan_len] at hi; omega)
    | _, n + 2 => exact absurd hj (by rw [plan_len] at hj; omega)

theorem accepted : DecomposesF fA 0 plan (commit fA (decomposeAllP fA 0 plan)) :=
  decomposesF_of_legal legalF_plan

/-! ### What the accepted state looks like

The two new blocks are `2` and `3`. `pTake`'s block covers the old coverage, `pChild`'s block
covers the consumed child's, and block `1` is retired as consumed. -/

example : ((commit fA (decomposeAllP fA 0 plan)).acc 0).cover = some 2 := by decide

example : ((commit fA (decomposeAllP fA 0 plan)).acc 2).cover = some 3 := by decide

example : (commit fA (decomposeAllP fA 0 plan)).blocks 3 =
    some ⟨[], [1], [2, 3], none, Status.active⟩ := by decide

example : (commit fA (decomposeAllP fA 0 plan)).blocks 1 =
    some ⟨[2, 3], [], [2, 3], none, Status.consumed 3⟩ := by decide

example : (commit fA (decomposeAllP fA 0 plan)).blocks 0 =
    some ⟨[0, 1], [], [0, 1], none, Status.decomposed [2, 3]⟩ := by decide

/-! ### A part with nothing handed to it is refused

A part with no source and no consumed child is claimed by nothing: no message owns it in the
redistribution and no consumed child carries coverage into it. This is the model's reading of
`Defect::UncoveredBlock`. -/

theorem handOver_empty_part (S : State) (b : Nat) (m : Msg) :
    handOver S b [pEmpty] m = none := by
  simp [handOver, owner, ownerFrom, partA, partProv, pEmpty, consumes, consumesFrom]
  split <;> rfl

theorem not_claimed_empty_part (S : State) (b : Nat) :
    ¬ Claimed S b [pEmpty] 0 := by
  intro h
  obtain ⟨m, _hm, hh⟩ := h
  rw [handOver_empty_part] at hh
  exact Option.noConfusion hh

example (S' : State) : ¬ DecomposesF fA 0 [pEmpty] S' := by
  refine no_decomposesF_of_unclaimed 0 (by simp) ?_
  exact not_claimed_empty_part fA 0

/-! ### The childless plan is the old transition

With `children = []` everywhere the extended acceptance condition and the old one agree. -/

/-- `pTake` alone is a childless legal plan: its part takes `{0, 1}`, which the replaced block
covers, and nothing else is declared. -/
theorem legal_take : Legal fA 0 [pTake] :=
  legal_single fA 0 pTake legalPart_pTake (by decide)

/-- The bridge is not a tautology in the direction that matters: from the childless `Legal` of
§*Version 2c* it *derives* the `DecomposesF` relation of the consuming family. (The converse is
`decomposesF_iff_decomposes`'s `.mp`.) -/
example : DecomposesF fA 0 [pTake] (commit fA (decomposeP fA 0 [pTake])) :=
  (decomposesF_iff_decomposes (S := fA) (S' := commit fA (decomposeP fA 0 [pTake]))
    (b := 0) (parts := [pTake]) (by intro pt hpt; simp at hpt; subst hpt; rfl)).mpr
    ⟨legal_take, rfl⟩

/-! ### Withdrawal may not strand a part

`Admissible` alone lets a caller withdraw every message of a part. The kernel does not: a pending
block nothing claims is refused with `Defect::UncoveredBlock { index }`
(`src/kernel.rs:1841-1845`), because creating it would lose content. `LegalD`/`Claims` model that
requirement, and probe D17 part (b) measures the refusal on the kernel side. -/

/-- The accepted plan is also a legal explicit decomposition: the derived dispositions claim
exactly the parts `LegalF` requires. -/
example : DecomposesE fA 0 plan (decomposeAllP fA 0 plan).disp
    (commit fA (decomposeAllP fA 0 plan)) :=
  decomposesE_of_decomposesF accepted

/-- Withdrawing every message leaves both parts unclaimed, so no explicit decomposition of this
plan produces any state. -/
example (S' : State) : ¬ DecomposesE fA 0 plan (fun _ => Disp.omitted) S' := by
  refine no_decomposesE_of_unclaimed (i := 0) (by decide) ?_
  intro hc
  obtain ⟨m, _hm, h⟩ := hc
  simp [Disp.omitted] at h

/-- Naming a part the redistribution does not hand the message to is not admissible: message 0
belongs to part 0, so a caller cannot give it to part 1. The kernel side of this guard is
`Defect::FrontierCoverInvented`. -/
example : ¬ Admissible fA 0 plan (fun m => if m = 0 then Disp.cover 1 else Disp.carry) := by
  intro hadm
  have h := hadm 0 false (some 1) false 1 (by decide) rfl
  rw [show owner fA 0 plan 0 = some 0 from by decide] at h
  exact Nat.zero_ne_one (Option.some.inj h)

/-- The same guard on the *consumed-child* route: message 2 is covered by block 1, which part 1
consumes, so `handOver` sends it to part 1 — and naming part 1 explicitly is still inadmissible,
because the replaced block never covered message 2 (`src/kernel.rs:1895-1904`). This is the model
side of probe D20(a); the kernel refuses it with `Defect::FrontierCoverInvented`. -/
example : ¬ Admissible fA 0 plan (fun m => if m = 2 then Disp.cover 1 else Disp.carry) :=
  not_admissible_child_naming (m := 2) (c := 1) (i := 1) (by decide) (by decide)

/-! ### The child rules `LegalK` adds

`LegalF` bounds a child's identifier only.  The kernel also requires the child to be live
(`check_children`, `src/kernel.rs:1766-1789`) and refuses a block consumed twice in one proposal
(`Defect::DuplicateChild`, `:1784-1786`); `LegalK` states both. -/

/-- A block still active is a legal child. -/
example : LiveChild fA 1 :=
  ⟨⟨[2, 3], [], [2, 3], none, Status.active⟩, by decide, rfl⟩

/-- Consuming a block retires it, so the same block can no longer be a child of another plan. -/
def fUsed : State := commit fA ⟨[], [.consume 1 0], fun _ => .carry⟩

example : ¬ LiveChild fUsed 1 := by
  intro h
  obtain ⟨bl, hb, hs⟩ := h
  rw [show fUsed.blocks 1 = some ⟨[2, 3], [], [2, 3], none, Status.consumed 2⟩ from by decide]
    at hb
  injection hb with hbl
  subst hbl
  exact absurd hs (by decide)

/-- Two parts consuming the same block: the kernel refuses the second one with
`Defect::DuplicateChild`, and `NoDupChild` is the model form of that rule. -/
example : ¬ NoDupChild [⟨[], none, [0]⟩, ⟨[], none, [0]⟩] := by
  intro h
  have h2 : (0 : Nat) ∉ [0] :=
    h.2 0 (by decide) 1 (by decide) (by decide) 0 (by simp)
  simp at h2

end FamilyExamples

end Acp

import AcpFormal.Validation
import AcpFormal.Calibration

/-!
# Calibration for the copy guards

Concrete witnesses for `AcpFormal/Validation.lean`. Message `n` here is `message (n+1)` in the
Rust probes, and block ids follow `State.next` as usual.

`v1` is one block covering messages `0` and `1`, with provenance `[0, 1]`.
-/

namespace Acp

namespace ValidationExamples

def v0 : State := init [0, 1, 2]

def v1 : State :=
  commit v0 ⟨[⟨[0, 1], [], none⟩], [], dispOf [(0, Disp.cover 0), (1, Disp.cover 0)]⟩

/-! ### A legal copy part inherits exactly the member's provenance -/

example : (commit v1 (decomposeP v1 0 [⟨[], some 0, []⟩])).prov 1 = [0, 1] := by decide

/-! ### `CopyWithSources` widens provenance but not coverage

Declaring `sources := [2]` next to `copy_of := some 0` adds message 2 to the new block's
provenance while leaving the redistributed coverage (`A`) untouched. That is the widening the
kernel's `CopyWithSources` guard forbids; had message 2 been covered, the part would have
inherited *more* than the copy edge explains.
-/

example : (commit v1 (decomposeP v1 0 [⟨[2], some 0, []⟩])).prov 1 = [2, 0, 1] := by decide

example : partA v1 0 ⟨[2], some 0, []⟩ = partA v1 0 ⟨[], some 0, []⟩ := by decide

example : partA v1 0 ⟨[], some 0, []⟩ = [0, 1] := by decide

/-! ### `SelfCopy` takes the whole coverage

A source-less self-copy part inherits `P(0) = [0, 1]`, which under `Sound` is all of `C(0)`.
The model can evaluate the proposal; the kernel refuses the edge because block `0` is not a
member of its own frontier.
-/

example : partProv v1 ⟨[], some 0, []⟩ = v1.prov 0 := by decide

example : ¬ InFrontier v1 0 0 := by simp [InFrontier, frontierList]

/-! ### An empty part allocates a block that covers nothing

Block `1` does not exist yet, so `P(1) = []` and the part's `A` is empty. The commit still
allocates the block — precisely the unreachable material the kernel refuses as
`Defect::UncoveredBlock` — and no message's cover moves to it.
-/

example : (commit v1 (decomposeP v1 0 [⟨[], some 1, []⟩])).blocks 1 =
    some ⟨[], [], [], some 1, Status.active⟩ := by decide

example : ((commit v1 (decomposeP v1 0 [⟨[], some 1, []⟩])).acc 0).cover = none := by decide

/-! ### The nonempty requirement, as a transition property

`v1` is one block covering messages `0` and `1`. A part declaring only message `2` takes over
nothing (`partA = []`), which is exactly the kernel's `Defect::UncoveredBlock`; a part declaring
message `0` takes over message `0`, so the plan is legal.
-/

example : partA v1 0 ⟨[2], none, []⟩ = [] := by decide

example : ¬ ∃ S', Decomposes v1 0 [⟨[2], none, []⟩] S' :=
  no_decomposes_of_uncovered v1 0 [⟨[2], none, []⟩] 0 (by decide) (by decide)

example : partA v1 0 ⟨[0], none, []⟩ = [0] := by decide

example : Legal v1 0 [⟨[0], none, []⟩] :=
  legal_single v1 0 ⟨[0], none, []⟩ (legalPart_none v1 0 [0]) (by decide)

example :
    Decomposes v1 0 [⟨[0], none, []⟩] (commit v1 (decomposeP v1 0 [⟨[0], none, []⟩])) :=
  decomposes_of_legal v1 0 _ (legal_single v1 0 ⟨[0], none, []⟩ (legalPart_none v1 0 [0]) (by decide))

example : ((commit v1 (decomposeP v1 0 [⟨[0], none, []⟩])).acc 0).cover = some 1 := by decide

example : ((commit v1 (decomposeP v1 0 [⟨[0], none, []⟩])).acc 1).cover = none := by decide

/-! ### The empty frontier stays legal and stays `Unfold` -/

example : Decomposes v1 0 [] (commit v1 (unfoldP 0)) := decomposes_empty v1 0

/-! ### Carried and explicit coverage agree

`carryAsDefault` is exactly what the canonical proposal writes: on `v1` message `0` is owned by
part `0`, so the translation is `Disp.set true (some 0) false` — the explicit cover the model
commits and the kernel records — while a message off the redistribution keeps the plain
`carry` that the kernel leaves alone. `split_withdraws` is the third row: a cover running into
the replaced block that no part owns is withdrawn, not left dangling.
-/

example : carryAsDefault v1 0 [⟨[], some 0, []⟩] 0 = Disp.set false (some 0) false := by decide

example : carryAsDefault v1 0 [⟨[], some 1, []⟩] 0 = Disp.carry := by decide

example : remap 1 [Action.split 0 1] { (v1.acc 0) with cover := some 0 }
    = withdrawEntry (v1.acc 0) :=
  split_withdraws 1 0 1 (v1.acc 0)

/-! ### Overlap outside the replaced block's coverage is legal

The frozen design allows the two provenances to overlap: only the *coverage handed over* must be
disjoint. Here messages `0`, `1`, `2` exist; block `0` covers `0` with provenance `[0, 2]`,
block `1` covers `1` with provenance `[1, 2]`, and the replaced block `2` consumes both, so it
covers `{0, 1}` while its provenance is `[0, 2, 1, 2]`. Message `2` is in both member
provenances and in no intersection, because it is not in the replaced block's coverage.

The two parts therefore take `{0}` and `{1}` — disjoint, nonempty — and the plan is accepted
(`Decomposes`), even though `partProv` overlaps at `2`.
-/

def o0 : FrontierPart := ⟨[], some 0, []⟩

def o1 : FrontierPart := ⟨[], some 1, []⟩

def sO0 : State :=
  commit (init [0, 1, 2])
    ⟨[⟨[0, 2], [], none⟩], [], dispOf [(0, Disp.cover 0), (2, Disp.omitted)]⟩

def sO1 : State :=
  commit sO0 ⟨[⟨[1, 2], [], none⟩], [], dispOf [(1, Disp.cover 1), (2, Disp.omitted)]⟩

def sO : State :=
  commit sO1 ⟨[⟨[], [0, 1], none⟩], [], dispOf [(0, Disp.cover 0), (1, Disp.cover 0)]⟩

example : sO.prov 0 = [0, 2] := by decide

example : sO.prov 1 = [1, 2] := by decide

example : sO.prov 2 = [0, 2, 1, 2] := by decide

example : cov sO 2 = [0, 1] := by decide

example : partA sO 2 o0 = [0] := by decide

example : partA sO 2 o1 = [1] := by decide

/-- The provenances overlap at message `2` … -/
example : (2 : Msg) ∈ partProv sO o0 ∧ (2 : Msg) ∈ partProv sO o1 := by decide

/-- … and the coverage handed over does not. -/
theorem sO_left_disjoint : ∀ m : Msg, m ∈ partA sO 2 o0 → m ∈ partA sO 2 o1 → False := by
  have h0 : partA sO 2 o0 = [0] := by decide
  have h1 : partA sO 2 o1 = [1] := by decide
  intro m hm0 hm1
  rw [h0] at hm0
  rw [h1] at hm1
  simp only [List.mem_singleton] at hm0 hm1
  exact Nat.zero_ne_one (hm0.symm.trans hm1)

/-- The same disjointness read the other way round, as `disjointA_pair` wants it. -/
theorem sO_right_disjoint : ∀ m : Msg, m ∈ partA sO 2 o1 → m ∈ partA sO 2 o0 → False :=
  fun m hm1 hm0 => sO_left_disjoint m hm0 hm1

/-- `DisjointA` for a two-part frontier, from pointwise disjointness of the two intersections. -/
theorem disjointA_pair (S : State) (b : Nat) (pt0 pt1 : FrontierPart)
    (h : ∀ m, m ∈ partA S b pt0 → m ∈ partA S b pt1 → False)
    (h' : ∀ m, m ∈ partA S b pt1 → m ∈ partA S b pt0 → False) :
    DisjointA S b [pt0, pt1] := by
  intro i j hi hj hij m h1 h2
  have hi2 : i < 2 := by simpa using hi
  have hj2 : j < 2 := by simpa using hj
  have hi01 : i = 0 ∨ i = 1 := by omega
  have hj01 : j = 0 ∨ j = 1 := by omega
  rcases hi01 with rfl | rfl <;> rcases hj01 with rfl | rfl
  · exact hij rfl
  · exact h m (by simpa using h1) (by simpa using h2)
  · exact h' m (by simpa using h1) (by simpa using h2)
  · exact hij rfl

/-- A copy part with no declared sources and no children, whose member is in the frontier, is
legal. -/
theorem legalPart_copy (S : State) (b c : Nat) (hne : c ≠ b) (hin : InFrontier S b c) :
    LegalPart S b ⟨[], some c, []⟩ := by
  refine ⟨?_, Or.inr rfl, ?_, ?_⟩
  · simp [hne]
  · intro c' _
    rfl
  · intro c' hc
    simp only [Option.some.injEq] at hc
    subst hc
    exact hin

/-- The two-part plan is legal: each part copies a frontier member and the intersections are
nonempty and disjoint. -/
example : Legal sO 2 [o0, o1] := by
  refine ⟨?_, ?_, ?_⟩
  · intro i hi
    have hi2 : i < 2 := by simpa using hi
    have hi01 : i = 0 ∨ i = 1 := by omega
    rcases hi01 with rfl | rfl
    · simpa [o0] using legalPart_copy sO 2 0 (by decide) (by unfold InFrontier; decide)
    · simpa [o1] using legalPart_copy sO 2 1 (by decide) (by unfold InFrontier; decide)
  · exact disjointA_pair sO 2 o0 o1 sO_left_disjoint sO_right_disjoint
  · intro i hi
    have hi2 : i < 2 := by simpa using hi
    have hi01 : i = 0 ∨ i = 1 := by omega
    rcases hi01 with rfl | rfl
    · simpa [o0] using (show partA sO 2 o0 ≠ [] by decide)
    · simpa [o1] using (show partA sO 2 o1 ≠ [] by decide)

/-- The plan is **accepted**, not merely well formed: `Decomposes` names the successor state. -/
example : Decomposes sO 2 [o0, o1] (commit sO (decomposeP sO 2 [o0, o1])) :=
  decomposes_of_legal sO 2 [o0, o1] (by
    refine ⟨?_, ?_, ?_⟩
    · intro i hi
      have hi2 : i < 2 := by simpa using hi
      have hi01 : i = 0 ∨ i = 1 := by omega
      rcases hi01 with rfl | rfl
      · simpa [o0] using legalPart_copy sO 2 0 (by decide) (by unfold InFrontier; decide)
      · simpa [o1] using legalPart_copy sO 2 1 (by decide) (by unfold InFrontier; decide)
    · exact disjointA_pair sO 2 o0 o1 sO_left_disjoint sO_right_disjoint
    · intro i hi
      have hi2 : i < 2 := by simpa using hi
      have hi01 : i = 0 ∨ i = 1 := by omega
      rcases hi01 with rfl | rfl
      · simpa [o0] using (show partA sO 2 o0 ≠ [] by decide)
      · simpa [o1] using (show partA sO 2 o1 ≠ [] by decide))

/-- The committed state moves the two covered messages to the two new blocks. -/
example : ((commit sO (decomposeP sO 2 [o0, o1])).acc 0).cover = some 3 := by decide

example : ((commit sO (decomposeP sO 2 [o0, o1])).acc 1).cover = some 4 := by decide

end ValidationExamples

end Acp

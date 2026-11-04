import AcpFormal.Decompose

/-!
# Calibration examples for `Op::Decompose`

Concrete states mirroring the Rust kernel scenarios: a `Decidable` check per claim, in the
same style as `AcpFormal/Calibration.lean`. Message `n` here is `message (n+1)` in the Rust
probes of the same directory; block ids and fresh-copy ids are aligned with `next`.
-/

namespace Acp
namespace DecomposeExamples

/-- Three messages, nothing folded yet. -/
def d0 : State := init [0, 1, 2]

/-- Messages 0,1 folded into block 0; message 2 stands verbatim. -/
def d1 : State :=
  commit d0 ⟨[⟨[0, 1], [], none⟩], [], dispOf [(0, Disp.cover 0), (1, Disp.cover 0)]⟩

example : cov d1 0 = [0, 1] := by decide
example : partA d1 0 ⟨[], some 0, []⟩ = [0, 1] := by decide
example : render d1 = [Item.sum 0, Item.msg 2] := by decide

/-! ### A single-part frontier replaces the block in one step -/

def d1dec : State := commit d1 (decomposeP d1 0 [⟨[], some 0, []⟩])

example : render d1dec = [Item.sum 1, Item.msg 2] := by decide
example : (d1dec.blocks 0).map (fun b => b.status) = some (Status.decomposed [1]) := by decide
example : (d1dec.blocks 1).map (fun b => (b.prov, b.children, b.status)) =
    some ([0, 1], [], Status.active) := by decide
example : d1dec.next = 2 := by decide

/-- The same covers, withdrawn by `Unfold` instead: the messages become verbatim. -/
example : render (commit d1 (unfoldP 0)) = [Item.msg 0, Item.msg 1, Item.msg 2] := by decide

/-- Empty frontier is accounting-equivalent to `Unfold`. -/
example : commit d1 (decomposeP d1 0 []) = commit d1 (unfoldP 0) :=
  decompose_empty_eq_unfold d1 0

/-! ### Overlap: provenance may overlap, intersections must not -/

/-- Members 0 (prov `[0,1]`) and 1 (prov `[1,2]`) overlap on message 1. -/
def d2 : State :=
  commit d0 ⟨[⟨[0, 1], [], none⟩, ⟨[1, 2], [], none⟩, ⟨[1], [], none⟩], [],
    dispOf [(0, Disp.cover 0), (2, Disp.cover 1), (1, Disp.cover 2)]⟩

example : cov d2 2 = [1] := by decide
example : partA d2 2 ⟨[], some 0, []⟩ = [1] := by decide
example : partA d2 2 ⟨[], some 1, []⟩ = [1] := by decide
example : partA d2 2 ⟨[], some 2, []⟩ = [1] := by decide
/-- Three frontier parts over block 2 all claim message 1: the full intersections overlap, so
this frontier is rejected even though one part alone would be well formed. -/
example : (1 : Msg) ∈ partA d2 2 ⟨[], some 0, []⟩ ∧ (1 : Msg) ∈ partA d2 2 ⟨[], some 1, []⟩ := by decide

/-- Here message 0 is the only cover of block 2; the two members' provenance still overlaps on
message 1, but their intersections with `C(block)` are disjoint. -/
def d3 : State :=
  commit d0 ⟨[⟨[0, 1], [], none⟩, ⟨[1, 2], [], none⟩, ⟨[0], [], none⟩], [],
    dispOf [(1, Disp.cover 0), (2, Disp.cover 1), (0, Disp.cover 2)]⟩

example : partA d3 2 ⟨[], some 0, []⟩ = [0] := by decide
example : partA d3 2 ⟨[], some 1, []⟩ = [] := by decide
example : (1 : Msg) ∈ partProv d3 ⟨[], some 0, []⟩ ∧ (1 : Msg) ∈ partProv d3 ⟨[], some 1, []⟩ := by decide
example : owner d3 2 [⟨[], some 0, []⟩, ⟨[], some 1, []⟩] 0 = some 0 := by decide

/-- Two parts, disjoint `A`: the covered message goes to the first part, the second copy is
inserted but renders nothing. -/
def d3dec : State := commit d3 (decomposeP d3 2 [⟨[], some 0, []⟩, ⟨[], some 1, []⟩])

example : render d3dec = [Item.sum 3, Item.sum 0, Item.sum 1] := by decide
example : (d3dec.blocks 4).map (fun b => (b.prov, b.status)) =
    some ([1, 2], Status.active) := by decide

/-! ### Withdrawal may only remove coverage -/

def d1wd : State := commit d1 (decomposeWithdrawP d1 0 [⟨[], some 0, []⟩] [0])

example : (d1wd.acc 0).cover = none := by decide
example : (d1wd.acc 0).omitted = true := by decide
example : (d1wd.acc 1).cover = some 1 := by decide
example : render d1wd = [Item.sum 1, Item.msg 2] := by decide

/-! ### Multi-generation copy closure -/

def g1 : State := commit d1 (decomposeP d1 0 [⟨[], some 0, []⟩])

/-- Block 1 copies block 0 (generation 1). -/
example : g1.prov 1 = [0, 1] := by decide
example : (g1.blocks 1).map (fun b => b.copyOf) = some (some 0) := by decide

/-- Block 2 copies block 1 (generation 2): the provenance is inherited again, unchanged. -/
def g2 : State := commit g1 (decomposeP g1 1 [⟨[], some 1, []⟩])

example : g2.prov 2 = [0, 1] := by decide
example : (g2.blocks 2).map (fun b => (b.copyOf, b.children)) = some (some 1, []) := by decide

/-- A member with children: copying it inherits the transitive provenance and consumes no
child a second time. The member must predate the proposal (as in the kernel, children are
existing blocks), so `dch` extends `d1` in a second commit. -/
def dch : State :=
  commit d1 ⟨[⟨[2], [0], none⟩], [], dispOf [(2, Disp.cover 1)]⟩

example : dch.prov 0 = [0, 1] := by decide
example : dch.prov 1 = [2, 0, 1] := by decide

def dch2 : State := commit dch (decomposeP dch 1 [⟨[], some 1, []⟩])

example : dch2.prov 2 = [2, 0, 1] := by decide
example : (dch2.blocks 2).map (fun b => b.children) = some [] := by decide

/-- The member may already be retired when it is copied: retirement changes status
only, never provenance, so the copy inherits the same `P`, and copying does not retire the
member again (its status is untouched). -/
def gr : State := commit d1dec (decomposeP d1dec 1 [⟨[], some 1, []⟩])

example : (d1dec.blocks 0).map (fun b => b.status) = some (Status.decomposed [1]) := by decide
example : gr.prov 2 = [0, 1] := by decide
example : (gr.blocks 2).map (fun b => (b.copyOf, b.children)) = some (some 1, []) := by decide
/-- The decomposed member is retired by the same atomic step, yet the copy still carries its
provenance; and copying a member that is *not* the decomposed block leaves that member active
(`d3dec` copies blocks 0 and 1 while decomposing block 2). -/
example : (gr.blocks 1).map (fun b => b.status) = some (Status.decomposed [2]) := by decide
example : (d3dec.blocks 0).map (fun b => b.status) = some Status.active := by decide
example : (d3dec.blocks 1).map (fun b => b.status) = some Status.active := by decide

/-! ### Cost -/

example : (commit d1 (decomposeP d1 0 [⟨[], some 0, []⟩, ⟨[], some 0, []⟩])).next = 3 := by decide

/-! ### Exclusion constrains rendered copies only -/

/-- Block 1 (`prov [2,3]`) is never rendered; message 3 is omitted. -/
def dx : State :=
  commit (init [0, 1, 2, 3]) ⟨[⟨[0, 1], [], none⟩, ⟨[2, 3], [], none⟩], [],
    dispOf [(0, Disp.cover 0), (1, Disp.cover 0), (3, Disp.omitted)]⟩

example : render dx = [Item.sum 0, Item.msg 2] := by decide
example : partA dx 0 ⟨[], some 1, []⟩ = [] := by decide

/-- The copy inherits an excluded message in its provenance but receives no covers, so it does
not render and the exclusion obligation is not triggered. -/
def dxd : State := commit dx (decomposeP dx 0 [⟨[], some 1, []⟩])

example : dxd.prov 2 = [2, 3] := by decide
example : renderedB dxd 2 = false := by decide

end DecomposeExamples
end Acp

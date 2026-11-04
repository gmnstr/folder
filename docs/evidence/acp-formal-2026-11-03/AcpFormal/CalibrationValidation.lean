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

example : (commit v1 (decomposeP v1 0 [⟨[], some 0⟩])).prov 1 = [0, 1] := by decide

/-! ### `CopyWithSources` widens provenance but not coverage

Declaring `sources := [2]` next to `copy_of := some 0` adds message 2 to the new block's
provenance while leaving the redistributed coverage (`A`) untouched. That is the widening the
kernel's `CopyWithSources` guard forbids; had message 2 been covered, the part would have
inherited *more* than the copy edge explains.
-/

example : (commit v1 (decomposeP v1 0 [⟨[2], some 0⟩])).prov 1 = [2, 0, 1] := by decide

example : partA v1 0 ⟨[2], some 0⟩ = partA v1 0 ⟨[], some 0⟩ := by decide

example : partA v1 0 ⟨[], some 0⟩ = [0, 1] := by decide

/-! ### `SelfCopy` takes the whole coverage

A source-less self-copy part inherits `P(0) = [0, 1]`, which under `Sound` is all of `C(0)`.
The model can evaluate the proposal; the kernel refuses the edge because block `0` is not a
member of its own frontier.
-/

example : partProv v1 ⟨[], some 0⟩ = v1.prov 0 := by decide

example : ¬ InFrontier v1 0 0 := by simp [InFrontier, frontierList]

/-! ### An empty part allocates a block that covers nothing

Block `1` does not exist yet, so `P(1) = []` and the part's `A` is empty. The commit still
allocates the block — precisely the unreachable material the kernel refuses as
`Defect::UncoveredBlock` — and no message's cover moves to it.
-/

example : (commit v1 (decomposeP v1 0 [⟨[], some 1⟩])).blocks 1 =
    some ⟨[], [], [], some 1, Status.active⟩ := by decide

example : ((commit v1 (decomposeP v1 0 [⟨[], some 1⟩])).acc 0).cover = none := by decide

end ValidationExamples

end Acp

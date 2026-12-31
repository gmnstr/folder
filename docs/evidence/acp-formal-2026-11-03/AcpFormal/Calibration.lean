import AcpFormal.Model

/-!
# Calibration against executed Rust behaviour

Every `example` below reproduces a behaviour observed by running the Rust kernel at
`a981479` (probe tests run in this investigation, then deleted). Each is checked by the
kernel with `decide`; none uses `native_decide`. If the model disagreed with the Rust
kernel on any of these, it would not be describing that kernel.

Message `n` here is Rust's `message n+1`; block ids start at 0.
-/

namespace Acp

def init (hist : List Msg) : State :=
  { hist, groupOf := fun _ => none, acc := fun _ => ⟨true, none, false⟩,
    blocks := fun _ => none, next := 0 }

def dispOf (l : List (Msg × Disp)) : Msg → Disp := fun m => (l.lookup m).getD .carry

def unfoldP (b : Nat) : Proposal := ⟨[], [.unfold b], fun _ => .carry⟩

/-! ## Case 0 — I6: one bound message, two positions; an omitted one, none -/

def c0 : State :=
  commit (init [0, 1, 2])
    ⟨[⟨[0, 1], [], none⟩], [], dispOf [(0, Disp.pinned 0), (1, Disp.cover 0), (2, Disp.omitted)]⟩

example : render c0 = [.msg 0, .sum 0] := by decide

/-! ## Case 1 — omit → fold → unfold exposes the omitted message -/

def a1 : State := commit (init [0, 1, 2]) ⟨[], [], dispOf [(0, Disp.omitted)]⟩
def a2 : State := commit a1 ⟨[⟨[0, 1], [], none⟩], [], dispOf [(0, Disp.cover 0), (1, Disp.cover 0)]⟩
def a3 : State := commit a2 (unfoldP 0)

example : render a1 = [.msg 1, .msg 2] := by decide
example : render a2 = [.sum 0, .msg 2] := by decide
example : render a3 = [.msg 0, .msg 1, .msg 2] := by decide
example : render a3 ≠ render a1 := by decide

/-! ## Case 2 — unfolding a parent does not restore its consumed child's summary -/

def n1 : State := commit (init [0, 1, 2, 3, 4]) ⟨[⟨[1, 2], [], none⟩], [], dispOf [(1, Disp.cover 0), (2, Disp.cover 0)]⟩
def n2 : State :=
  commit n1 ⟨[⟨[0, 3, 4], [0], none⟩], [.consume 0 0], dispOf [(0, Disp.cover 0), (3, Disp.cover 0), (4, Disp.cover 0)]⟩
def n3 : State := commit n2 (unfoldP 1)

example : render n1 = [.msg 0, .sum 0, .msg 3, .msg 4] := by decide
example : render n2 = [.sum 1] := by decide
example : render n3 = [.msg 0, .msg 1, .msg 2, .msg 3, .msg 4] := by decide
example : (n2.blocks 0).map Block.status = some (.consumed 1) := by decide

/-! ## Case 3 — a later explicit retain survives unfold (shared and inert variants) -/

def r1 : State := commit (init [0, 1, 2]) ⟨[], [], dispOf [(0, Disp.omitted)]⟩
-- shared: b covers m0 and m1
def s2 : State := commit r1 ⟨[⟨[0, 1], [], none⟩], [], dispOf [(0, Disp.cover 0), (1, Disp.cover 0)]⟩
def s3 : State := commit s2 ⟨[], [], dispOf [(0, Disp.retain)]⟩
def s4 : State := commit s3 (unfoldP 0)

example : render s3 = [.msg 0, .sum 0, .msg 2] := by decide
example : render s4 = [.msg 0, .msg 1, .msg 2] := by decide

-- inert: b covers only m0, then loses it
def i2 : State := commit r1 ⟨[⟨[0], [], none⟩], [], dispOf [(0, Disp.cover 0)]⟩
def i3 : State := commit i2 ⟨[], [], dispOf [(0, Disp.retain)]⟩
def i4 : State := commit i3 (unfoldP 0)

example : render i3 = [.msg 0, .msg 1, .msg 2] := by decide
example : render i4 = render i3 := by decide
/-- A historical-restoration unfold (restore the pre-fold `omit`) would hide a message
that is currently visible: unfold would no longer be visibility-monotone. -/
example : render (commit i3 ⟨[], [.unfold 0], dispOf [(0, Disp.omitted)]⟩) = [.msg 1, .msg 2] := by decide

/-! ## Case 4 — `Fold` admits partial coverage; `FoldRange` does not -/

/-- The new block has at least one claim (`Defect::UncoveredBlock` refuses otherwise). -/
def claimed (p : Proposal) (i : Nat) (nb : NewBlock) : Bool :=
  nb.sources.any fun m => p.disp m == Disp.cover i || p.disp m == Disp.pinned i

/-- `check_range_coverage` (childless form): every message in the span is covered by the
new block. -/
def rangeCovered (p : Proposal) (i : Nat) (nb : NewBlock) : Bool :=
  nb.sources.all fun m => p.disp m == Disp.cover i || p.disp m == Disp.pinned i

def partialFold : Proposal := ⟨[⟨[0, 1], [], none⟩], [], dispOf [(0, Disp.omitted), (1, Disp.cover 0)]⟩
def q1 : State := commit (init [0, 1]) partialFold
def q2 : State := commit q1 (unfoldP 0)

example : claimed partialFold 0 ⟨[0, 1], [], none⟩ = true := by decide
example : rangeCovered partialFold 0 ⟨[0, 1], [], none⟩ = false := by decide
example : render q1 = [.sum 0] := by decide
example : render q2 = [.msg 1] := by decide
/-- I4 overclaims: m0 is a declared source the summary did not replace. -/
example : (q1.blocks 0).map Block.sources = some [0, 1] ∧ (q1.acc 0).cover = none := by decide

end Acp

import AcpFormal.Reconcile

/-!
# Calibration: copy edges, invalidation and reconciliation

Companion of `rust-probes/probes_decompose.rs`
(`reconciliation_closes_over_copy_edges` and the `copy_of` cases).  Message `n`
here is `message (n+1)` in the Rust fixtures, as in `CalibrationDecompose.lean`.

`Chg.msgsOnly S ms` is the rewrite that changes the identity of the messages in
`ms` and leaves membership and grouping as the state itself has them — the shape
a content rewrite has.

These are *model* facts.  They are marked as model-only in `REPORT.md`; the Rust
counterpart is measured by the probe, not by this file.
-/

namespace Acp
namespace ReconcileExamples

/-- Block 0 folds message 1. -/
def rc0a : State :=
  commit (init [0, 1]) ⟨[⟨[1], [], none⟩], [], dispOf [(0, Disp.cover 0)]⟩

/-- Block 1 copies block 0 *and* declares message 0 as a source.  The kernel
refuses this shape (`CopyWithSources`).  The model accepts it, and that is
exactly why it is the negative calibration case: the extra source makes the copy
drop on its own, while the block it copied survives. -/
def rc0 : State :=
  commit rc0a ⟨[⟨[0], [], some 0⟩], [], dispOf [(1, Disp.cover 1)]⟩

/-- The copy edge lives on the block, not only on the proposal. -/
example : (rc0.blocks 1).map Block.copyOf = some (some 0) := by decide

/-- A copy inherits provenance verbatim: its own source 0 plus all of block 0's
message 1 — nothing is re-consumed, because block 0 keeps its own provenance. -/
example : rc0.prov 1 = [0, 1] := by decide

/-- Rewriting message 0 — its identity changed, membership and grouping stand —
drops the copy-with-sources. -/
example : Invalid rc0 (Chg.msgsOnly rc0 [0]) 1 :=
  Invalid.sources (b := 1) (bl := ⟨[0], [], [0, 1], some 0, Status.active⟩)
    (m := 0) (by decide) (by decide) (Or.inl (by decide))

/-- …while the block it copied is untouched by that rewrite.  This is the case
the kernel makes unreachable by refusing `CopyWithSources`: a copy that carries
sources of its own can drop without its member dropping. -/
example : ¬ Invalid rc0 (Chg.msgsOnly rc0 [0]) 0 := by
  intro h
  have hb0 : rc0.blocks 0 = some ⟨[1], [], [1], none, Status.active⟩ := by decide
  rw [invalid_iff] at h
  obtain ⟨bl, hb, h'⟩ := h
  rw [hb0] at hb
  cases hb
  rcases h' with ⟨m, hm, hc⟩ | ⟨g, m, hm, hg, _⟩ | ⟨c, hc, _⟩ | ⟨c, hcopy, _⟩
    | ⟨p, hst, _⟩ | ⟨into, hst, _⟩
  · simp only [List.mem_singleton] at hm
    subst hm
    rcases hc with hc | hc | hc
    · exact absurd hc (by decide)
    · exact hc (by decide)
    · exact absurd rfl hc
  · simp only [List.mem_singleton] at hm
    subst hm
    cases hg
  · exact absurd hc List.not_mem_nil
  · cases hcopy
  · cases hst
  · cases hst

/-- Three generations: block 0 folds message 0, block 1 copies it, block 2
copies block 1 — pure copy parts, the shape the kernel accepts. -/
def g0 : State :=
  commit (init [0, 1, 2]) ⟨[⟨[0], [], none⟩], [], dispOf [(0, Disp.cover 0)]⟩

def g1 : State := commit g0 ⟨[⟨[], [], some 0⟩], [], dispOf [(1, Disp.cover 0)]⟩

def g2 : State := commit g1 ⟨[⟨[], [], some 1⟩], [], dispOf [(2, Disp.cover 0)]⟩

example : (g2.blocks 2).map Block.copyOf = some (some 1) := by decide

/-- Provenance is inherited across generations without re-consumption. -/
example : g2.prov 2 = [0] := by decide

/-- The whole chain drops when the original block's source is rewritten. -/
example : Invalid g2 (Chg.msgsOnly g2 [0]) 2 := by
  have h0 : Invalid g2 (Chg.msgsOnly g2 [0]) 0 :=
    Invalid.sources (b := 0) (bl := ⟨[0], [], [0], none, Status.active⟩)
      (m := 0) (by decide) (by decide) (Or.inl (by decide))
  have h1 : Invalid g2 (Chg.msgsOnly g2 [0]) 1 :=
    Invalid.copied (b := 1) (bl := ⟨[], [], [0], some 0, Status.active⟩)
      (c := 0) (by decide) (by decide) h0
  exact Invalid.copied (b := 2) (bl := ⟨[], [], [0], some 1, Status.active⟩)
    (c := 1) (by decide) (by decide) h1

/-- The same claim through the closure theorem: generation 2 drops exactly when
the block it ultimately copies drops. -/
example : Invalid g2 (Chg.msgsOnly g2 [0]) 2 ↔ Invalid g2 (Chg.msgsOnly g2 [0]) 0 :=
  invalid_copy_gen2 (b1 := 2) (b2 := 1) (b3 := 0)
    (bl1 := ⟨[], [], [0], some 1, Status.active⟩)
    (bl2 := ⟨[], [], [0], some 0, Status.active⟩)
    (by decide) (by decide) (by decide) (by decide) (by decide)
    (by decide) (by decide) (by decide) (by decide) (by decide)

/-- A drop set that agrees with `Invalid` removes the chain and clears the covers
it owned; retention is untouched.  (`g2.next = 3`: blocks 0, 1, 2 are the three
chain members, each allocated by its own commit.) -/
def dropChain : Nat → Bool := fun b => decide (b ≤ 2)

example : (reconcileWith g2 dropChain).blocks 2 = none := by decide

example : ((reconcileWith g2 dropChain).acc 2).cover = none := by decide

example : ((reconcileWith g2 dropChain).acc 0).retain = (g2.acc 0).retain := by decide

/-! ### A decomposed block drops with its parts

The two-ended edge the kernel writes as `Retired(Decomposed { into })`: a retired
block names the parts that replaced it, and that name must not outlive them. -/

/-- Two blocks fold the two halves of a four-message history. -/
def dpa : State :=
  commit (init [0, 1, 2, 3]) ⟨[⟨[0, 1], [], none⟩], [], dispOf [(0, Disp.cover 0), (1, Disp.cover 0)]⟩

def dpb : State :=
  commit dpa ⟨[⟨[2, 3], [], none⟩], [], dispOf [(2, Disp.cover 1), (3, Disp.cover 1)]⟩

/-- The parent folds both children, so it stands for all four messages. -/
def dp : State :=
  commit dpb ⟨[⟨[], [0, 1], none⟩], [],
    dispOf [(0, Disp.cover 2), (1, Disp.cover 2), (2, Disp.cover 2), (3, Disp.cover 2)]⟩

/-- Cutting block 2 into one part replaces it: the status records the part ids. -/
def dpSplit : State := commit dp (decomposeP dp 2 [⟨[], some 0, []⟩])

example : (dpSplit.blocks 2).map Block.status = some (Status.decomposed [3]) := by decide

example : (dpSplit.blocks 3).map Block.copyOf = some (some 0) := by decide

/-- Rewriting a message of the copied child invalidates the part through its
copy edge, and the split block through a part it names — the edge that has no
counterpart in the other rules. -/
example : Invalid dpSplit (Chg.msgsOnly dpSplit [0]) 2 := by
  have hchild : Invalid dpSplit (Chg.msgsOnly dpSplit [0]) 0 :=
    Invalid.sources (b := 0) (bl := ⟨[0, 1], [], [0, 1], none, Status.active⟩)
      (m := 0) (by decide) (by decide) (Or.inl (by decide))
  have hpart : Invalid dpSplit (Chg.msgsOnly dpSplit [0]) 3 :=
    Invalid.copied (b := 3) (bl := ⟨[], [], [0, 1], some 0, Status.active⟩)
      (hb := by decide) (c := 0) (by decide) hchild
  exact Invalid.decomposed (b := 2)
    (bl := ⟨[], [0, 1], [0, 1, 2, 3], none, Status.decomposed [3]⟩)
    (hb := by decide) (into := [3]) (hst := by decide) (hp := by decide) hpart

/-- The same part is untouched by a rewrite that misses every source it copies:
the part survives, and the retired block survives with it. -/
example : ¬ Invalid dpSplit (Chg.msgsOnly dpSplit [3]) 3 := by
  intro h
  rw [invalid_iff] at h
  obtain ⟨bl, hb, h'⟩ := h
  have hb3 : dpSplit.blocks 3 = some ⟨[], [], [0, 1], some 0, Status.active⟩ := by decide
  rw [hb3] at hb
  cases hb
  rcases h' with ⟨m, hm, hc⟩ | ⟨g, m, hm, hg, _⟩ | ⟨c, hc, _⟩ | ⟨c, hcopy, hchild⟩
    | ⟨p, hst, _⟩ | ⟨into, hst, _⟩
  · exact absurd hm List.not_mem_nil
  · exact absurd hm List.not_mem_nil
  · exact absurd hc List.not_mem_nil
  · have hc0 : c = 0 := by
      injection hcopy with h
      exact h.symm
    subst hc0
    have h0 : ¬ Invalid dpSplit (Chg.msgsOnly dpSplit [3]) 0 := by
      intro hi
      rw [invalid_iff] at hi
      obtain ⟨bl0, hb0, hi'⟩ := hi
      have hb0' : dpSplit.blocks 0 = some ⟨[0, 1], [], [0, 1], none, Status.active⟩ := by
        decide
      rw [hb0'] at hb0
      cases hb0
      rcases hi' with ⟨m, hm, hc⟩ | ⟨g, m, hm, hg, _⟩ | ⟨c, hc, _⟩ | ⟨c, hcopy, _⟩
        | ⟨p, hst, _⟩ | ⟨into, hst, _⟩
      · have hm' : m = 0 ∨ m = 1 := by simpa using hm
        rcases hm' with rfl | rfl
        · rcases hc with hc | hc | hc
          · exact absurd hc (by decide)
          · exact hc (by decide)
          · exact absurd rfl hc
        · rcases hc with hc | hc | hc
          · exact absurd hc (by decide)
          · exact hc (by decide)
          · exact absurd rfl hc
      · cases hg
      · exact absurd hc List.not_mem_nil
      · cases hcopy
      · cases hst
      · cases hst
    exact h0 hchild
  · cases hst
  · cases hst

/-! ### A consumed block drops with the parent it names

The other two-ended edge: `Retired(Consumed(parent))` names the block that
absorbed this one, and `<Kernel>::reconcile` drops the child when the parent goes
(`block_invalidated`'s first arm). The case is easy to miss because a consumed
child is usually also a `children` entry of its parent, and then the child rule
fires first; here the child survives structurally and drops only through the
parent edge. -/

/-- Two blocks fold the two halves of a four-message history. -/
def cpa : State :=
  commit (init [0, 1, 2, 3]) ⟨[⟨[0, 1], [], none⟩], [], dispOf [(0, Disp.cover 0), (1, Disp.cover 0)]⟩

/-- The parent consumes block 0 and folds the tail on top of it, so it stands for
all four messages and block 0 is retired as consumed by block 1. -/
def cpb : State :=
  commit cpa ⟨[⟨[2, 3], [0], none⟩], [.consume 0 0],
    dispOf [(0, Disp.cover 0), (1, Disp.cover 0), (2, Disp.cover 0), (3, Disp.cover 0)]⟩

example : (cpb.blocks 0).map Block.status = some (.consumed 1) := by decide

example : cpb.blocks 1 = some ⟨[2, 3], [0], [2, 3, 0, 1], none, Status.active⟩ := by decide

/-- Rewriting message 2 changes a source of the parent only; the child's own
sources `[0, 1]` are untouched, and it still goes — through the parent edge. -/
example : Invalid cpb (Chg.msgsOnly cpb [2]) 0 := by
  have hparent : Invalid cpb (Chg.msgsOnly cpb [2]) 1 :=
    Invalid.sources (b := 1)
      (bl := ⟨[2, 3], [0], [2, 3, 0, 1], none, Status.active⟩)
      (hb := by decide) (m := 2) (hm := by decide) (hc := Or.inl (by decide))
  exact Invalid.consumed (b := 0)
    (bl := ⟨[0, 1], [], [0, 1], none, Status.consumed 1⟩)
    (hb := by decide) (p := 1) (hst := by decide) hparent

/-! ### Post-reconcile retention: where the model and the kernel differ

The kernel deletes an accounting entry that is unretained, coverless and unomitted, and
`accepted` reads an absent entry as retained (`src/kernel.rs:1292-1300`, `:1239-1241`). The
model's `reconcileWith` keeps the entry and only clears the cover, so the same state is
`retain = false, cover = none, omitted = false` — exactly what `ReconciledK` forbids.
Probe `a_cleared_cover_leaves_an_explicit_gap_not_a_retained_message` measures the kernel
side; it found that the deleted entry is *not* silently re-read as retained, because
`projection` refuses the gap with `ProjectionError::Unaccounted` (`src/kernel.rs:700-712`).
The model keeps a ledger entry where the kernel keeps none, so the two agree on what is not
presented as covered and differ in representation. -/

/-- Block 0 folds messages 0 and 1; both are covered, so neither is retained. -/
def rk0 : State :=
  commit (init [0, 1]) ⟨[⟨[0, 1], [], none⟩], [], dispOf [(0, Disp.cover 0), (1, Disp.cover 0)]⟩

/-- Dropping the block through `reconcileWith` clears both covers and keeps both entries, still
unretained. -/
example : (reconcileWith rk0 (fun b => b = 0)).acc 0 =
    { retain := false, cover := none, omitted := false } := by decide

/-- So the model's own reconciliation result is *not* a `ReconciledK` state: the kernel's default
retention is a real condition on the kernel, not a consequence of the model's rules. This is the
matching witness for probe D26, and it is deliberately a negative one — no theorem here claims the
two reconciles agree. -/
example : ¬ ReconciledK rk0 (reconcileWith rk0 (fun b => b = 0)) (Chg.msgsOnly rk0 [0]) :=
  not_reconciledK_of_unretained_coverless (m := 0) (by decide) (by decide) (by decide)

end ReconcileExamples
end Acp

import AcpFormal.Reconcile

/-!
# Calibration: copy edges, invalidation and reconciliation

Companion of `tests/formal_correspondence.rs`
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
invalidated on its own, while the block it copied survives. -/
def rc0 : State :=
  commit rc0a ⟨[⟨[0], [], some 0⟩], [], dispOf [(1, Disp.cover 1)]⟩

/-- The copy edge lives on the block, not only on the proposal. -/
example : (rc0.blocks 1).map Block.copyOf = some (some 0) := by decide

/-- A copy inherits provenance verbatim: its own source 0 plus all of block 0's
message 1 — nothing is re-consumed, because block 0 keeps its own provenance. -/
example : rc0.prov 1 = [0, 1] := by decide

/-- Rewriting message 0 — its identity changed, membership and grouping stand —
invalidates the copy-with-sources. -/
example : Invalid rc0 (Chg.msgsOnly rc0 [0]) 1 :=
  Invalid.sources (b := 1) (bl := ⟨[0], [], [0, 1], some 0, Status.active⟩)
    (m := 0) (by decide) (by decide) (Or.inl (by decide))

/-- …while the block it copied is untouched by that rewrite.  This is the case
the kernel makes unreachable by refusing `CopyWithSources`: a copy that carries
sources of its own can be invalidated without its member being invalidated. -/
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

/-- The whole chain is invalidated when the original block's source is rewritten. -/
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

/-- A drop set that agrees with `Invalid` retires the chain in place and clears
the covers it owned; retention is untouched.  (`g2.next = 3`: blocks 0, 1, 2 are
the three chain members, each allocated by its own commit.) -/
def dropChain : Nat → Bool := fun b => decide (b ≤ 2)

example : (reconcileWith g2 dropChain).blocks 2 =
    some ⟨[], [], [0], some 1, Status.invalidated⟩ := by decide

example : Tomb (reconcileWith g2 dropChain) 2 :=
  ⟨⟨[], [], [0], some 1, Status.invalidated⟩, by decide, rfl⟩

example : ((reconcileWith g2 dropChain).acc 2).cover = none := by decide

example : ((reconcileWith g2 dropChain).acc 0).retain = (g2.acc 0).retain := by decide

/-! ### A decomposed block is retired with its parts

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

/-! ### A consumed block is retired with the parent it names

The other two-ended edge: `Retired(Consumed(parent))` names the block that
absorbed this one, and `<Kernel>::reconcile` retires the child in place when the
parent goes (`block_invalidated`'s first arm). The case is easy to miss because a
consumed child is usually also a `children` entry of its parent, and then the
child rule fires first; here the child survives structurally and is retired only
through the parent edge. -/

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

/-! ### A three-edge `copy_of` chain

The chain lemmas in `AcpFormal/Reconcile.lean` are stated for chains of any
length; this fixture witnesses one of length three, so the general statements are
not vacuous.  Block 0 folds the history, and blocks 1, 2 and 3 are successive
copies: `1 → 0`, `2 → 1`, `3 → 2`. -/

/-- Block 0 covers both messages. -/
def cc0 : State :=
  commit (init [0, 1]) ⟨[⟨[0, 1], [], none⟩], [], dispOf [(0, Disp.cover 0), (1, Disp.cover 0)]⟩

/-- Block 1 copies block 0. -/
def cc1 : State := commit cc0 ⟨[⟨[], [], some 0⟩], [], fun _ => Disp.carry⟩

/-- Block 2 copies block 1. -/
def cc2 : State := commit cc1 ⟨[⟨[], [], some 1⟩], [], fun _ => Disp.carry⟩

/-- Block 3 copies block 2 — three copy edges above block 0. -/
def cc3 : State := commit cc2 ⟨[⟨[], [], some 2⟩], [], fun _ => Disp.carry⟩

/-- The rewritten message, as a change set over the chain fixture. -/
def ccChg : Chg := Chg.msgsOnly cc3 [0]

example : cc3.blocks 3 = some ⟨[], [], [0, 1], some 2, Status.active⟩ := by decide

/-- The chain itself: three `copy_of` steps and the reflexivity case at the
foot. Non-vacuous in the sense that matters — each step is a real block of the
fixture, not a hypothesis. -/
theorem cc_chain : CopyChain cc3 3 0 :=
  CopyChain.step (bl := ⟨[], [], [0, 1], some 2, Status.active⟩) (by decide) rfl
    (CopyChain.step (bl := ⟨[], [], [0, 1], some 1, Status.active⟩) (by decide) rfl
      (CopyChain.step (bl := ⟨[], [], [0, 1], some 0, Status.active⟩) (by decide) rfl
        (CopyChain.refl 0)))

/-- The same chain with the purity hypotheses discharged: every copy in the
fixture is active and declares no sources and no children. -/
theorem cc_chainP : CopyChainP cc3 3 0 :=
  CopyChainP.step (bl := ⟨[], [], [0, 1], some 2, Status.active⟩) (by decide) rfl rfl rfl
    (by decide)
    (CopyChainP.step (bl := ⟨[], [], [0, 1], some 1, Status.active⟩) (by decide) rfl rfl rfl
      (by decide)
      (CopyChainP.step (bl := ⟨[], [], [0, 1], some 0, Status.active⟩) (by decide) rfl rfl rfl
        (by decide)
        (CopyChainP.refl 0)))

/-- Rewriting message 0 invalidates the block that holds it. -/
theorem cc_base_invalid : Invalid cc3 ccChg 0 :=
  Invalid.sources (b := 0) (bl := ⟨[0, 1], [], [0, 1], none, Status.active⟩)
    (hb := by decide) (m := 0) (hm := by decide) (hc := Or.inl (by decide))

/-- **Three-edge propagation.** The invalidation reaches block 3 through three
`copied` edges — the statement `invalid_copy_gen2` could only make for two. -/
example : Invalid cc3 ccChg 3 := invalid_copy_chain cc_chain cc_base_invalid

/-- **Three-edge equivalence.** Under the purity hypotheses the closure is an
equivalence, so the whole chain is invalid exactly when its foot is. -/
example : (Invalid cc3 ccChg 3 ↔ Invalid cc3 ccChg 0) := invalid_copy_chain_iff cc_chainP

/-- **Three-edge reconciliation closure.** Any reconciled state of this fixture
that retired the foot of the chain retired the top as well.  (The converse needs
`Reconciled` to be supplied, which `reconciled_copy_chain_iff` covers for pure
chains; constructing a concrete `Reconciled` here would require replaying
`reconcileWith`'s fixed point by hand.) -/
example (S' : State) (h : Reconciled cc3 S' ccChg) (htomb : Tomb S' 0) :
    Tomb S' 3 :=
  reconciled_copy_tomb_chain (bl := ⟨[], [], [0, 1], some 2, Status.active⟩)
    (bld := ⟨[0, 1], [], [0, 1], none, Status.active⟩) h cc_chain (by decide) (by decide)
    (by decide) (by decide) htomb

/-- **Locality, transitively.** The rewrite only touches message 0, yet block 3
is invalidated, because the chain reaches it: the law is stated over the
dependency cone, not over the edited range. -/
example : Invalid cc3 ccChg 3 :=
  invalid_of_reaches (S := cc3) (chg := ccChg) (d := 0)
    (Reaches.step (Depends.copied (bl := ⟨[], [], [0, 1], some 2, Status.active⟩)
        (b := 3) (c := 2) (by decide) rfl)
      (Reaches.step (Depends.copied (bl := ⟨[], [], [0, 1], some 1, Status.active⟩)
          (b := 2) (c := 1) (by decide) rfl)
        (Reaches.step (Depends.copied (bl := ⟨[], [], [0, 1], some 0, Status.active⟩)
            (b := 1) (c := 0) (by decide) rfl)
          (Reaches.refl 0))))
    cc_base_invalid

/-- **Locality, one step.** Blocks the fixture allocated by copying declare no
sources of their own, so no rewrite can change their own material: they are
invalidated only through the cone they name. -/
example (chg : Chg) : ¬ OwnChanged cc3 chg ⟨[], [], [0, 1], some 2, Status.active⟩ :=
  own_unchanged_of_no_sources rfl

/-- **Locality, as an equivalence.** Block 3 is invalid exactly when something in
its dependency cone is — never because of what the rewrite touched directly. -/
example (chg : Chg) :
    Invalid cc3 chg 3 ↔ ∃ c, Depends cc3 3 c ∧ Invalid cc3 chg c := by
  rw [invalid_iff_own_or_dep (bl := ⟨[], [], [0, 1], some 2, Status.active⟩) (by decide)]
  constructor
  · rintro (hown | hdep)
    · exact absurd hown (own_unchanged_of_no_sources rfl)
    · exact hdep
  · exact Or.inr

/-! ### A non-vacuous witness for the transitive locality law

Two blocks, neither of which names anything: no children, no copy edge, no
retirement.  Then `Depends` is empty, the cone of block 1 is `{1}`, and the law
applies without any way of failing for the wrong reason.  The fixture is small on
purpose — the point of the witness is that the hypotheses are inhabited, and that
the conclusion is about a block that really exists. -/

/-- Two source-less blocks with no edges of any kind. -/
def w2 : State where
  hist := [0, 1]
  groupOf := fun _ => none
  acc := fun _ => ⟨true, none, false⟩
  blocks := fun b => if b < 2 then some ⟨[], [], [], none, Status.active⟩ else none
  next := 2

theorem w2_block {b : Nat} {bl : Block} (h : w2.blocks b = some bl) :
    bl = ⟨[], [], [], none, Status.active⟩ := by
  by_cases hb : b < 2
  · simp [w2, hb] at h
    exact h.symm
  · simp [w2, hb] at h

/-- Both blocks of `w2` declare no sources, so no rewrite can change their own
material — whatever the cone turns out to be. -/
theorem w2_cone (chg : Chg) (b : Nat) : ConeUnchanged w2 chg b :=
  fun _ _ bl hbl => own_unchanged_of_no_sources (by rw [w2_block hbl])

/-- The cone hypothesis of the locality law is inhabited: whatever the rewrite,
block 1's transitive provenance has nothing to change. -/
example (chg : Chg) : ConeUnchanged w2 chg 1 := w2_cone chg 1

/-- …and the law's conclusion follows for a block that exists. -/
example (chg : Chg) : ¬ Invalid w2 chg 1 :=
  not_invalid_of_cone_unchanged (w2_cone chg 1)

/-- The second hypothesis of the locality law is inhabited by the same witness:
no block of `w2` is a tombstone. -/
theorem w2_no_tombstones : NoTombstones w2 := fun _ _ hb => by
  rw [w2_block hb]; intro h; cases h

/-- …and the third: `w2` has no dependency edge at all, so every edge it has
resolves trivially. -/
theorem w2_no_depends {b c : Nat} : ¬ Depends w2 b c := by
  intro hd
  cases hd with
  | child hb hm => rw [w2_block hb] at hm; exact absurd hm (by intro h; cases h)
  | copied hb hc => rw [w2_block hb] at hc; exact absurd hc (by intro h; cases h)
  | consumed hb hs => rw [w2_block hb] at hs; exact absurd hs (by intro h; cases h)
  | decomposed hb hs _ => rw [w2_block hb] at hs; exact absurd hs (by intro h; cases h)

theorem w2_deps_exist : DepsExist w2 := fun _ _ hd => absurd hd w2_no_depends

/-- `w2` has no dependency edge, so every reachable block in it is the starting
block. -/
theorem w2_reaches_refl {b d : Nat} (hr : Reaches w2 b d) : d = b := by
  induction hr with
  | refl _ => rfl
  | step hd _ _ => exact absurd hd w2_no_depends

/-- The clean cone of the general law is inhabited by the same witness: no edge
leaves block 1, and every block it reaches is live with no sources. -/
theorem w2_cone_clean (chg : Chg) : ConeClean w2 chg 1 := by
  constructor
  · intro _ _ _ hd
    exact absurd hd w2_no_depends
  · intro d hr bl hbl
    have hdb : d = 1 := w2_reaches_refl hr
    subst hdb
    constructor
    · intro hs
      rw [w2_block hbl] at hs
      exact absurd hs (by decide)
    · exact own_unchanged_of_no_sources (by rw [w2_block hbl])

/-- A state that already holds a tombstone — the case the kernel's seeding rule
covers and this model's `Invalid` does not. -/
def w2tomb : State where
  hist := [0, 1]
  groupOf := fun _ => none
  acc := fun _ => ⟨true, none, false⟩
  blocks := fun b =>
    if b = 0 then some ⟨[], [], [], none, Status.invalidated⟩
    else if b = 1 then some ⟨[], [], [], none, Status.active⟩
    else none
  next := 2

example : Tomb w2tomb 0 := ⟨⟨[], [], [], none, Status.invalidated⟩, by decide, rfl⟩

/-- `NoTombstones` is exactly the hypothesis that excludes a pre-existing tombstone,
so it is not vacuously true of every state. -/
example : ¬ NoTombstones w2tomb := by
  intro h
  have hb : w2tomb.blocks 0 = some ⟨[], [], [], none, Status.invalidated⟩ := by decide
  exact (h 0 _ hb) rfl

/-- The seed fires on a block that is already a tombstone, whatever the rewrite says. -/
example : InvalidSeeded w2tomb ccChg 0 :=
  InvalidSeeded.seeded (b := 0) (bl := ⟨[], [], [], none, Status.invalidated⟩) (by decide) rfl

/-- …so its cone is not clean, and the block does not survive a seeded reconcile —
the case the tombstone-free law cannot state at all. -/
example : ¬ ConeClean w2tomb ccChg 0 :=
  fun hc => not_invalidSeeded_of_cone_clean hc (InvalidSeeded.seeded (b := 0) (bl := ⟨[], [], [], none, Status.invalidated⟩) (by decide) rfl)

/-- A tombstone whose copy is still live: block 1 copies block 0, which is a
tombstone, so block 1 is seeded-invalid although nothing in it changed and
`Invalid` — which has no seed — does not hold of it. -/
def w3 : State where
  hist := [0, 1]
  groupOf := fun _ => none
  acc := fun _ => ⟨true, none, false⟩
  blocks := fun b =>
    if b = 0 then some ⟨[], [], [], none, Status.invalidated⟩
    else if b = 1 then some ⟨[], [], [0], some 0, Status.active⟩
    else none
  next := 2

example : ¬ NoTombstones w3 :=
  fun h => (h 0 ⟨[], [], [], none, Status.invalidated⟩ (by decide)) rfl

example : Depends w3 1 0 :=
  Depends.copied (b := 1) (c := 0) (bl := ⟨[], [], [0], some 0, Status.active⟩)
    (by decide) (by decide)

/-- The seeded closure invalidates the copy of a tombstone… -/
example : InvalidSeeded w3 ccChg 1 :=
  InvalidSeeded.dep (Depends.copied (b := 1) (c := 0)
      (bl := ⟨[], [], [0], some 0, Status.active⟩) (by decide) (by decide))
    (InvalidSeeded.seeded (b := 0) (bl := ⟨[], [], [], none, Status.invalidated⟩)
      (by decide) rfl)

/-- …so its cone is unclean and it does not survive, which is what the general law
says and what the `NoTombstones` corollary cannot express. -/
example : ¬ ConeClean w3 ccChg 1 :=
  fun hc => not_invalidSeeded_of_cone_clean hc
    (InvalidSeeded.dep (Depends.copied (b := 1) (c := 0)
        (bl := ⟨[], [], [0], some 0, Status.active⟩) (by decide) (by decide))
      (InvalidSeeded.seeded (b := 0) (bl := ⟨[], [], [], none, Status.invalidated⟩)
        (by decide) rfl))

/-- …and the clean cone is inhabited where the law should apply: `w2`'s seam is
clean, so the general law's hypothesis is not vacuous. -/
example (chg : Chg) : ConeClean w2 chg 1 := w2_cone_clean chg

/-- A block whose copy target the state does not hold: the kernel's
`!contains_key` rule invalidates it, and the general law's edge-resolution
conjunct is exactly what keeps such a state out of the clean case.  `DepsExist`
fails here, which is why the corollary carries it. -/
def w4 : State where
  hist := [0, 1]
  groupOf := fun _ => none
  acc := fun _ => ⟨true, none, false⟩
  blocks := fun b =>
    if b = 0 then some ⟨[], [], [0], some 7, Status.active⟩ else none
  next := 1

example : Depends w4 0 7 :=
  Depends.copied (b := 0) (c := 7) (bl := ⟨[], [], [0], some 7, Status.active⟩)
    (by decide) (by decide)

example : InvalidSeeded w4 ccChg 0 :=
  InvalidSeeded.missing
    (Depends.copied (b := 0) (c := 7) (bl := ⟨[], [], [0], some 7, Status.active⟩)
      (by decide) (by decide))
    (by decide)

example : ¬ ConeClean w4 ccChg 0 :=
  fun hc => not_invalidSeeded_of_cone_clean hc
    (InvalidSeeded.missing
      (Depends.copied (b := 0) (c := 7) (bl := ⟨[], [], [0], some 7, Status.active⟩)
        (by decide) (by decide))
      (by decide))

example : ¬ DepsExist w4 := by
  intro h
  have hex := h 0 7 (Depends.copied (b := 0) (c := 7)
    (bl := ⟨[], [], [0], some 7, Status.active⟩) (by decide) (by decide))
  rw [show w4.blocks 7 = none from by decide] at hex
  simp at hex

/-- The other direction is inhabited too: in the chain fixture the rewritten
message is the foot block's source, so the top of the chain is *not* cone
unchanged — the law would be vacuous for `cc3` if `Reaches` did not close over
the copy edges. -/
example : ¬ ConeUnchanged cc3 ccChg 3 := by
  have hreach : Reaches cc3 3 0 :=
    Reaches.step
      (Depends.copied (b := 3) (c := 2) (bl := ⟨[], [], [0, 1], some 2, Status.active⟩)
        (by decide) (by decide))
      (Reaches.step
        (Depends.copied (b := 2) (c := 1) (bl := ⟨[], [], [0, 1], some 1, Status.active⟩)
          (by decide) (by decide))
        (Reaches.step
          (Depends.copied (b := 1) (c := 0) (bl := ⟨[], [], [0, 1], some 0, Status.active⟩)
            (by decide) (by decide))
          (Reaches.refl 0)))
  exact fun hc =>
    (hc 0 hreach ⟨[0, 1], [], [0, 1], none, Status.active⟩ (by decide))
      (Or.inl ⟨0, by decide, Or.inl (by decide)⟩)

end ReconcileExamples
end Acp

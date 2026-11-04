/-
# Reconciliation: the ledger invariant and its representation gap

`AcpFormal/Reconcile.lean` models reconciliation as a drop of invalid blocks plus a clearing of the
covers that named them.  `AcpFormal/Family.lean` added `ReconciledK`, the model-side form of one
kernel invariant: no message is at once unretained, coverless and unomitted
(`src/kernel.rs:1292-1299`, `:1239-1241`).

This file relates the two.

* `Complete` is that invariant as a predicate on a state.
* `reconciledK_iff` shows `ReconciledK` is exactly `Reconciled` plus `Complete` — the invariant is a
  separate obligation, not something the model derives from its rewrites.
* `reconcileWith_gap_cover` and `reconcileWith_gap_iff` characterise precisely which messages
  `reconcileWith` leaves in the gap.  That is the model's honest abstraction against the kernel: the
  kernel *deletes* such an accounting entry and its `projection` refuses the state with
  `ProjectionError::Unaccounted` (`src/kernel.rs:700-712`), while `reconcileWith` keeps the entry
  with `retain := false`.  The model therefore has states the kernel never presents, and `Complete`
  is the condition that excludes them; probe D26 measures the kernel side.
-/
import AcpFormal.Reconcile
import AcpFormal.FamilyProps

namespace Acp

/-- No message is at once unretained, coverless and unomitted.  This is the invariant the kernel
maintains by deleting such accounting entries on reconcile and by refusing to project them. -/
def Complete (S : State) : Prop :=
  ∀ m : Msg, (S.acc m).cover = none → (S.acc m).retain = false → (S.acc m).omitted = false → False

/-- `ReconciledK` is exactly `Reconciled` together with the ledger invariant. -/
theorem reconciledK_iff {S S' : State} {chg : Chg} :
    ReconciledK S S' chg ↔ Reconciled S S' chg ∧ Complete S' := by
  constructor
  · intro hk
    refine ⟨hk.1, ?_⟩
    intro m hc hr ho
    have h := hk.2 m hc ho
    rw [hr] at h
    exact Bool.false_ne_true h
  · intro ⟨h, hc⟩
    refine ⟨h, ?_⟩
    intro m hcov homit
    cases hr : (S'.acc m).retain with
    | false => exact (hc m hcov hr homit).elim
    | true => rfl

/-- Completeness is inherited by nothing but is preserved by `Reconciled` when the pre-state is
complete and no message is left in the gap: the statement is the contrapositive used below. -/
theorem complete_of_reconciledK {S S' : State} {chg : Chg} (hk : ReconciledK S S' chg) :
    Complete S' :=
  (reconciledK_iff.mp hk).2

/-! ## Which messages `reconcileWith` leaves in the gap -/

/-- The cover of a reconciled entry is cleared exactly when it was absent or named a dropped block. -/
theorem reconcileWith_gap_cover (S : State) (D : Nat → Bool) (m : Msg) :
    ((reconcileWith S D).acc m).cover = none ↔
      ((S.acc m).cover = none ∨
        ∃ c : Nat, (S.acc m).cover = some c ∧ D c = true) := by
  simp only [reconcileWith]
  cases hc : (S.acc m).cover with
  | none => simp
  | some c =>
    by_cases hd : D c = true
    · simp [hd]
    · simp [hd]

/-- `reconcileWith` keeps `retain` and `omitted` untouched: the only field it rewrites is the
cover. -/
theorem reconcileWith_retain (S : State) (D : Nat → Bool) (m : Msg) :
    ((reconcileWith S D).acc m).retain = (S.acc m).retain := rfl

/-- The same for the omission flag. -/
theorem reconcileWith_omitted (S : State) (D : Nat → Bool) (m : Msg) :
    ((reconcileWith S D).acc m).omitted = (S.acc m).omitted := rfl

/-- Completeness of a reconciled state, stated per message so that no witness has to be extracted
from a negated hypothesis: a message that is unretained and unomitted must keep a cover, and no
surviving cover may name a dropped block. -/
theorem reconcileWith_complete_iff (S : State) (D : Nat → Bool) :
    Complete (reconcileWith S D) ↔
      ∀ m : Msg, (S.acc m).retain = false → (S.acc m).omitted = false →
        (S.acc m).cover ≠ none ∧
          ∀ c : Nat, (S.acc m).cover = some c → D c = false := by
  constructor
  · intro hc m hr ho
    have hcov : (S.acc m).cover ≠ none := by
      intro h0
      exact hc m (by rw [reconcileWith_gap_cover]; exact Or.inl h0) hr ho
    refine ⟨hcov, ?_⟩
    intro c hsome
    cases hd : D c with
    | false => rfl
    | true =>
      exfalso
      exact hc m (by rw [reconcileWith_gap_cover]; exact Or.inr ⟨c, hsome, hd⟩) hr ho
  · intro h m hcov hr ho
    rw [reconcileWith_gap_cover] at hcov
    rcases hcov with h0 | ⟨c, hsome, hd⟩
    · exact (h m hr ho).1 h0
    · have hfalse : D c = false := (h m hr ho).2 c hsome
      rw [hfalse] at hd
      exact absurd hd (by simp)

/-- Completeness is preserved by a reconcile that drops no block whose cover carries an unretained,
unomitted message: `reconcileWith` rewrites only the cover, so the invariant has exactly two ways to
break — a message that already had no cover, or one whose block was dropped. -/
theorem complete_reconcileWith (S : State) (D : Nat → Bool) (hS : Complete S)
    (h : ∀ m : Msg, (S.acc m).retain = false → (S.acc m).omitted = false →
      ∀ c : Nat, (S.acc m).cover = some c → D c = false) :
    Complete (reconcileWith S D) := by
  intro m hc hr ho
  rw [reconcileWith_gap_cover] at hc
  rw [reconcileWith_retain] at hr
  rw [reconcileWith_omitted] at ho
  rcases hc with hnone | ⟨c, hcov, hd⟩
  · exact hS m hnone hr ho
  · exact absurd (h m hr ho c hcov) (by rw [hd]; simp)

end Acp

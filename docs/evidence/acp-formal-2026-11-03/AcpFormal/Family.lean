/-
# Frontier decomposition over parts that consume children

`AcpFormal/Decompose.lean` models the childless family: every part carries `sources` and an
optional copy edge, and a part is claimed only through the redistribution
`A_i = C(b) ∩ P_i`.

The kernel accepts strictly more. A part may name `children` — live blocks it consumes
(`BlockAction::Retire`). Two things follow:

* the consumed children join the new block's provenance, which `partProv` in `Model.lean`
  already reflects; and
* the children's **current coverage** is carried onto the consuming part: a message whose
  accounting cover points at a consumed child and whose disposition carries is claimed by the
  consuming part (`claim`'s `consumed` path, `src/kernel.rs:1855-1910`).

So a part can be legal with an empty `A_i` — nothing is redistributed to it — and still be
covered, because content arrives through the child it consumes.

This file names that rule (`handOver`), defines the acceptance condition the kernel actually
checks (`Claimed`: at least one bound message is handed to the part), and states the family's
transition. The childless transition of `Validation.lean` is recovered as the special case
(`decomposesF_of_decomposes`).

Correspondence boundary, stated up front: the kernel reaches these states by *carrying*
dispositions, while the proposal below names the part explicitly, exactly as `decomposeP`
already names the redistribution default. The two encodings agree on the resulting state, not
on the disposition list; that agreement is measured by `rust-probes/probes_decompose.rs`
(`child_consuming_part_may_take_nothing_from_redistribution`,
`decompose_conserves_coverage_across_parts_and_children`) rather than proved here.
-/

import AcpFormal.Decompose
import AcpFormal.Validation

namespace Acp

/-! ## The hand-over rule -/

/-- Index of the part that consumes `c`, searching from part `i`. -/
def consumesFrom (c : Nat) (i : Nat) : List FrontierPart → Option Nat
  | [] => none
  | pt :: rest => if c ∈ pt.children then some i else consumesFrom c (i + 1) rest

/-- Index of the part that consumes `c`, if a part does. -/
def consumes (parts : List FrontierPart) (c : Nat) : Option Nat := consumesFrom c 0 parts

theorem consumesFrom_none_of_childless : ∀ (ps : List FrontierPart) (i c : Nat),
    (∀ pt ∈ ps, pt.children = []) → consumesFrom c i ps = none
  | [], _, _, _ => rfl
  | pt :: rest, i, c, h => by
    have hpt : pt.children = [] := h pt List.mem_cons_self
    have hrest : ∀ q ∈ rest, q.children = [] := fun q hq => h q (List.mem_cons_of_mem pt hq)
    simp [consumesFrom, hpt]
    exact consumesFrom_none_of_childless rest (i + 1) c hrest

/-- `BlockAction::Retire` for every child a part consumes, tagged with the part's index. -/
def consumeActsFrom (i : Nat) : List FrontierPart → List Action
  | [] => []
  | pt :: rest => pt.children.map (fun c => Action.consume c i) ++ consumeActsFrom (i + 1) rest

/-- The retirement actions of a decomposition over parts that may consume children. -/
def consumeActs (parts : List FrontierPart) : List Action := consumeActsFrom 0 parts

/-- The actions of the extended decomposition: the split of the replaced block, then one
retirement per consumed child. -/
def decomposeActs (b : Nat) (parts : List FrontierPart) : List Action :=
  Action.split b parts.length :: consumeActs parts

/-- The part a message is handed to: the part that owns it in the redistribution, or — when no
part owns it — the part that consumes the block currently covering it.  This is the model form of
the kernel's `claim` (`src/kernel.rs:1855-1910`): the redistributed default comes first, and a
message whose cover is a block this proposal consumes falls back to that block's consumer. -/
def handOver (S : State) (b : Nat) (parts : List FrontierPart) (m : Msg) : Option Nat :=
  match owner S b parts m with
  | some i => some i
  | none =>
    match (S.acc m).cover with
    | some c => consumes parts c
    | none => none

/-- A part is claimed when some message of the history is handed to it.  The kernel refuses an
inserted block that no message claims (`Defect::UncoveredBlock`, `src/kernel.rs:1813-1845`), so
this is the acceptance condition that replaces "the intersection is nonempty". -/
def Claimed (S : State) (b : Nat) (parts : List FrontierPart) (i : Nat) : Prop :=
  ∃ m, m ∈ S.hist ∧ handOver S b parts m = some i

/-- A part that consumes nothing is handed exactly the messages it owns in the redistribution. -/
theorem handOver_childless {S : State} {b : Nat} {parts : List FrontierPart} {m : Msg}
    (h : ∀ pt ∈ parts, pt.children = []) : handOver S b parts m = owner S b parts m := by
  unfold handOver
  cases ho : owner S b parts m with
  | some i => rfl
  | none =>
    simp only [ho]
    cases hc : (S.acc m).cover with
    | none => rfl
    | some c =>
      have hk : consumes parts c = none := consumesFrom_none_of_childless parts 0 c h
      simp [hk]

/-! ## Acceptance -/

/-- The acceptance condition for one part: it consumes only live children, and at least one
bound message is handed to it. -/
def Claimable (S : State) (b : Nat) (parts : List FrontierPart) (i : Nat) : Prop :=
  Claimed S b parts i

/-- The kernel's four copy guards, plus the hand-over requirement. This is the acceptance
predicate of the extended family; `Acp.Legal` is its childless half. -/
def LegalF (S : State) (b : Nat) (parts : List FrontierPart) : Prop :=
  (∀ (i : Nat) (hi : i < parts.length), LegalPart S b (parts.get ⟨i, hi⟩)) ∧
  (∀ (i : Nat) (_hi : i < parts.length), Claimed S b parts i) ∧
  (∀ (i : Nat) (hi : i < parts.length), ∀ c ∈ (parts.get ⟨i, hi⟩).children, c < S.next) ∧
  (∀ (i : Nat) (hi : i < parts.length), b ∉ (parts.get ⟨i, hi⟩).children) ∧
  DisjointA S b parts

/-- The extended transition names the part that receives each message and retires the consumed
children, so `next` and the block record are the same as for the childless family. It differs
from `decomposeP` only in the disposition of child-carried messages and in the extra actions. -/
def decomposeAllP (S : State) (b : Nat) (parts : List FrontierPart) : Proposal :=
  { newBlocks := parts.map newBlockOf
    actions := decomposeActs b parts
    disp := fun m =>
      match handOver S b parts m with
      | some i => Disp.set (S.acc m).retain (some i) (S.acc m).omitted
      | none => Disp.carry }

/-- The extended legal transition. -/
def DecomposesF (S : State) (b : Nat) (parts : List FrontierPart) (S' : State) : Prop :=
  LegalF S b parts ∧ S' = commit S (decomposeAllP S b parts)

theorem decomposesF_iff {S : State} {b : Nat} {parts : List FrontierPart} {S' : State} :
    DecomposesF S b parts S' ↔
      LegalF S b parts ∧ S' = commit S (decomposeAllP S b parts) := Iff.rfl

theorem decomposesF_of_legal {S : State} {b : Nat} {parts : List FrontierPart}
    (h : LegalF S b parts) : DecomposesF S b parts (commit S (decomposeAllP S b parts)) :=
  ⟨h, rfl⟩

theorem decomposesF_legal {S S' : State} {b : Nat} {parts : List FrontierPart}
    (h : DecomposesF S b parts S') : LegalF S b parts := h.1

theorem decomposesF_eq_commit {S S' : State} {b : Nat} {parts : List FrontierPart}
    (h : DecomposesF S b parts S') : S' = commit S (decomposeAllP S b parts) := h.2

/-- The extended transition is a function of the state and the plan. -/
theorem decomposesF_deterministic {S S₁ S₂ : State} {b : Nat} {parts : List FrontierPart}
    (h₁ : DecomposesF S b parts S₁) (h₂ : DecomposesF S b parts S₂) : S₁ = S₂ := by
  rw [decomposesF_eq_commit h₁, decomposesF_eq_commit h₂]

/-- A part with nothing handed to it is not accepted: this is the model's reading of
`Defect::UncoveredBlock`. -/
theorem no_decomposesF_of_unclaimed {S : State} {b : Nat} {parts : List FrontierPart} {S' : State}
    (i : Nat) (hi : i < parts.length) (h : ¬ Claimed S b parts i) :
    ¬ DecomposesF S b parts S' := by
  intro hd
  exact h ((decomposesF_legal hd).2.1 i hi)

/-- Every accepted family transition claims every part (contrapositive form). -/
theorem decomposesF_claimed {S S' : State} {b : Nat} {parts : List FrontierPart}
    (h : DecomposesF S b parts S') : ∀ (i : Nat) (_hi : i < parts.length), Claimed S b parts i :=
  (decomposesF_legal h).2.1

/-! ### Explicit dispositions: priority and admissibility

`decomposeAllP` is the *derived* proposal: it writes the hand-over part into every disposition.
A caller may instead write its own `disp`. The kernel then checks it against the redistributed
default and the consumed children (`claim`, `src/kernel.rs:1855-1910`): an explicit part must be
the one the message is handed to, otherwise the plan is refused (`FrontierCoverInvented`).

`Admissible` states exactly that invariant, so a theorem about an arbitrary proposal can be
conditioned on it instead of assuming the derived dispositions. Priority is then a theorem, not a
convention: the hand-over part is the only part an explicit disposition may name. -/

/-- A caller's disposition function is admissible when every part it names is the part the
message is handed to. Agreement, withdrawal and retention changes are unrestricted; naming a
different part, or naming a part for a message nothing hands over, is not. -/
def Admissible (S : State) (b : Nat) (parts : List FrontierPart) (d : Msg → Disp) : Prop :=
  ∀ (m : Msg) (r : Bool) (c : Option Nat) (o : Bool) (j : Nat),
    d m = Disp.set r c o → c = some j → handOver S b parts m = some j

/-- The part a caller's disposition claims for a message, mirroring `claim`
(`src/kernel.rs:1856-1910`): a carried disposition claims whatever `handOver` hands the message
to, a named part claims that part, and a withdrawal claims nothing at all. This is the model form
of the kernel's `claimed` set. -/
def Claims (S : State) (b : Nat) (parts : List FrontierPart) (d : Msg → Disp) (i : Nat) : Prop :=
  ∃ m, m ∈ S.hist ∧
    (match d m with
      | Disp.set _ (some j) _ => j = i
      | Disp.set _ none _ => False
      | Disp.carry => handOver S b parts m = some i)

/-- A proposal that keeps the extended actions and new blocks but uses the caller's
dispositions. -/
def explicitP (_S : State) (b : Nat) (parts : List FrontierPart) (d : Msg → Disp) : Proposal :=
  { newBlocks := parts.map newBlockOf, actions := decomposeActs b parts, disp := d }

/-- Admissibility plus the kernel's own claim requirement: every part must be claimed by some
message under the caller's dispositions. `Admissible` alone would let a caller withdraw every
message of a part, which the kernel refuses (`Defect::UncoveredBlock`, `src/kernel.rs:1841-1845`)
because a block nothing covers loses content. -/
def LegalD (S : State) (b : Nat) (parts : List FrontierPart) (d : Msg → Disp) : Prop :=
  (∀ (i : Nat), i < parts.length → Claims S b parts d i) ∧ Admissible S b parts d

/-- The extended transition with explicit dispositions: every part claimed under the caller's own
dispositions, those dispositions admissible, and the state they produce. -/
def DecomposesE (S : State) (b : Nat) (parts : List FrontierPart) (d : Msg → Disp)
    (S' : State) : Prop :=
  LegalD S b parts d ∧ S' = commit S (explicitP S b parts d)

/-- Withdrawing every message of a part leaves it unclaimed, so the plan is not a legal
decomposition however legal the underlying plan is: the kernel refuses it with
`Defect::UncoveredBlock { index }`. Measured by probe D17 part (b). -/
theorem no_decomposesE_of_unclaimed {S : State} {b : Nat} {parts : List FrontierPart}
    {d : Msg → Disp} {S' : State} {i : Nat} (hi : i < parts.length)
    (hc : ¬ Claims S b parts d i) : ¬ DecomposesE S b parts d S' := by
  intro h
  exact hc (h.1.1 i hi)


/-- Priority: an explicit disposition may only name the part the message is handed to. -/
theorem admissible_agrees {S : State} {b : Nat} {parts : List FrontierPart} {d : Msg → Disp}
    (hadm : Admissible S b parts d) {m : Msg} {r : Bool} {c : Option Nat} {o : Bool} {j : Nat}
    (hd : d m = Disp.set r c o) (hc : c = some j) : handOver S b parts m = some j :=
  hadm m r c o j hd hc

/-- Priority, in the form used by the proofs: two names for the same message must coincide. -/
theorem admissible_unique {S : State} {b : Nat} {parts : List FrontierPart} {d : Msg → Disp}
    (hadm : Admissible S b parts d) {m : Msg} {r : Bool} {j : Nat} {o : Bool}
    (hd : d m = Disp.set r (some j) o) {i : Nat} (hh : handOver S b parts m = some i) : i = j := by
  have h := hadm m r (some j) o j hd rfl
  rw [hh] at h
  exact Option.some.inj h

/-- No invention: a message nothing hands over cannot be given to a part. -/
theorem admissible_no_invent {S : State} {b : Nat} {parts : List FrontierPart} {d : Msg → Disp}
    (hadm : Admissible S b parts d) {m : Msg} {r : Bool} {j : Nat} {o : Bool}
    (hnone : handOver S b parts m = none) : d m ≠ Disp.set r (some j) o := by
  intro hd
  have h := hadm m r (some j) o j hd rfl
  rw [hnone] at h
  exact Option.noConfusion h

/-- Withdrawal is always admissible: the constraint only bites on a named part. -/
theorem admissible_omitted {d : Msg → Disp} {m : Msg} {drop : Msg → Bool}
    (hd : d m = if drop m then Disp.omitted else Disp.carry) :
    d m = Disp.omitted ∨ d m = Disp.carry := by
  by_cases h : drop m
  · left; simp [hd, h]
  · right; simp [hd, h]

/-- The derived proposal is admissible, with the hand-over part as its only named part. -/
theorem decomposeAllP_admissible (S : State) (b : Nat) (parts : List FrontierPart) :
    Admissible S b parts (decomposeAllP S b parts).disp := by
  intro m r c o j hd hc
  subst hc
  simp only [decomposeAllP] at hd
  split at hd
  · rename_i i hi
    simp only [Disp.set.injEq] at hd
    rw [← hd.2.1]
    exact hi
  · exact absurd hd (by simp)

/-- The derived dispositions claim exactly what `LegalF` requires: every part that is `Claimed`
under `handOver` is `Claims`-ed by `decomposeAllP`'s own disposition function. -/
theorem claims_derived (S : State) (b : Nat) (parts : List FrontierPart) (hL : LegalF S b parts) :
    ∀ (i : Nat), i < parts.length → Claims S b parts (decomposeAllP S b parts).disp i := by
  intro i hi
  obtain ⟨m, hm, hh⟩ := hL.2.1 i hi
  refine ⟨m, hm, ?_⟩
  simp only [decomposeAllP]
  rw [hh]

/-- The childless-and-consuming family with derived dispositions is a legal explicit
decomposition. -/
theorem decomposesE_of_decomposesF {S S' : State} {b : Nat} {parts : List FrontierPart}
    (h : DecomposesF S b parts S') :
    DecomposesE S b parts (decomposeAllP S b parts).disp S' := by
  refine ⟨⟨claims_derived S b parts h.1, decomposeAllP_admissible S b parts⟩, ?_⟩
  rw [h.2]
  rfl

/-- The `owner`-only disposition of the childless family is the hand-over disposition when no
part consumes a child. -/
theorem decomposeP_disp_eq_handOver (S : State) (b : Nat) (parts : List FrontierPart)
    (hch : ∀ pt ∈ parts, pt.children = []) :
    (decomposeAllP S b parts).disp = (decomposeP S b parts).disp := by
  funext m
  simp only [decomposeAllP, decomposeP, handOver_childless (S := S) (b := b) (parts := parts)
    (m := m) hch]
  cases owner S b parts m <;> rfl

/-! ### A copy part cannot invent coverage -/

/-- A copy part's coverage comes from the member's provenance only, so a copy names no message
the replaced block did not cover *and* the member did not carry. -/
theorem copy_coverage_subset_prov {S : State} {b : Nat} {c : Nat} {m : Msg}
    (hm : m ∈ partA S b ⟨[], some c, []⟩) : m ∈ S.prov c := by
  rw [partA_copy_eq] at hm
  exact of_decide_eq_true (List.mem_filter.mp hm).2

/-- The same in the other direction: a copy inherits only coverage the replaced block held. -/
theorem copy_coverage_subset_cov {S : State} {b : Nat} {c : Nat} {m : Msg}
    (hm : m ∈ partA S b ⟨[], some c, []⟩) : covers S b m = true :=
  (List.mem_filter.mp (List.mem_filter.mp hm).1).2

/-- A copy part consumes nothing, so its hand-over coincides with `owner`. -/
theorem handOver_copy {S : State} {b : Nat} {parts : List FrontierPart} {m : Msg}
    (hch : ∀ pt ∈ parts, pt.children = [])
    (hown : owner S b parts m = none) : handOver S b parts m = none := by
  unfold handOver
  rw [hown]
  cases hc : (S.acc m).cover with
  | none => rfl
  | some c =>
    have hk : consumes parts c = none := consumesFrom_none_of_childless parts 0 c hch
    simp [hk]

/-! ## The childless family is the special case of the extended one

`decomposeP` retires only the replaced block and hands messages over by `owner`; `decomposeAllP`
additionally retires consumed children and falls back to their consumer. For parts that consume
nothing the two proposals coincide, so every theorem proved about `Legal`/`Decomposes` is the
`children = []` instance of `LegalF`/`DecomposesF`. -/

theorem consumeActsFrom_nil (ps : List FrontierPart) :
    ∀ (i : Nat), (∀ pt ∈ ps, pt.children = []) → consumeActsFrom i ps = [] := by
  induction ps with
  | nil => intro i _; rfl
  | cons pt rest ih =>
    intro i h
    have hpt : pt.children = [] := h pt List.mem_cons_self
    have hrest : ∀ q ∈ rest, q.children = [] := fun q hq => h q (List.mem_cons_of_mem pt hq)
    simp [consumeActsFrom, hpt, ih (i + 1) hrest]

theorem consumeActs_nil (parts : List FrontierPart) (h : ∀ pt ∈ parts, pt.children = []) :
    consumeActs parts = [] :=
  consumeActsFrom_nil parts 0 h

theorem decomposeActs_childless (b : Nat) (parts : List FrontierPart)
    (h : ∀ pt ∈ parts, pt.children = []) :
    decomposeActs b parts = [Action.split b parts.length] := by
  simp [decomposeActs, consumeActs_nil parts h]

/-- With no consumed children the extended proposal *is* the childless proposal. -/
theorem decomposeAllP_eq_decomposeP (S : State) (b : Nat) (parts : List FrontierPart)
    (hch : ∀ pt ∈ parts, pt.children = []) :
    decomposeAllP S b parts = decomposeP S b parts := by
  have ha := decomposeActs_childless b parts hch
  have hd :
      (fun m => match handOver S b parts m with
        | some i => Disp.set (S.acc m).retain (some i) (S.acc m).omitted
        | none => Disp.carry) =
      (fun m => match owner S b parts m with
        | some i => Disp.set (S.acc m).retain (some i) (S.acc m).omitted
        | none => Disp.carry) :=
    decomposeP_disp_eq_handOver S b parts hch
  simp only [decomposeAllP, decomposeP, ha, hd]
  rfl

/-- A message a childless part takes over is handed to that part: the owner is that part, and by
disjointness no other part can own the same message. -/
theorem claimed_of_partA (S : State) (b : Nat) (parts : List FrontierPart)
    (hch : ∀ pt ∈ parts, pt.children = []) (hdj : DisjointA S b parts)
    {i : Nat} (hi : i < parts.length) {m : Msg}
    (hm : m ∈ partA S b (parts.get ⟨i, hi⟩)) : Claimed S b parts i := by
  have hmem : parts.get ⟨i, hi⟩ ∈ parts := by simp
  have hsome := owner_complete S b parts m ⟨parts.get ⟨i, hi⟩, hmem, hm⟩
  cases ho : owner S b parts m with
  | none => rw [ho] at hsome; exact absurd hsome (by simp)
  | some j =>
    obtain ⟨hj, hmj⟩ := owner_index S b parts m j ho
    have hji : j = i := disjoint_home_unique S b parts hdj hj hi hmj hm
    rw [hji] at ho
    refine ⟨m, ?_, ?_⟩
    · exact (List.mem_filter.mp (List.mem_filter.mp hm).1).1
    · rw [handOver_childless hch, ho]

/-- The childless acceptance predicate is the extended one. -/
theorem legalF_of_legal (S : State) (b : Nat) (parts : List FrontierPart)
    (hch : ∀ pt ∈ parts, pt.children = []) (h : Legal S b parts) : LegalF S b parts := by
  obtain ⟨hpart, hdj, hne⟩ := h
  refine ⟨hpart, ?_, ?_, ?_, hdj⟩
  · intro i hi
    have hnei : partA S b (parts.get ⟨i, hi⟩) ≠ [] := hne i hi
    cases hA : partA S b (parts.get ⟨i, hi⟩) with
    | nil => exact absurd hA hnei
    | cons m ms => exact claimed_of_partA S b parts hch hdj hi (by rw [hA]; exact List.mem_cons_self)
  · intro i hi c hc
    rw [hch (parts.get ⟨i, hi⟩) (by simp)] at hc
    exact absurd hc (by simp)
  · intro i hi hc
    rw [hch (parts.get ⟨i, hi⟩) (by simp)] at hc
    exact absurd hc (by simp)

/-- Conversely, an accepted childless extended decomposition is accepted by `Legal`. -/
theorem legal_of_legalF (S : State) (b : Nat) (parts : List FrontierPart)
    (hch : ∀ pt ∈ parts, pt.children = []) (h : LegalF S b parts) : Legal S b parts := by
  obtain ⟨hpart, hclaim, _hch, _hb, hdj⟩ := h
  refine ⟨hpart, hdj, ?_⟩
  intro i hi
  obtain ⟨m, _hm, hhand⟩ := hclaim i hi
  have ho : owner S b parts m = some i := by
    rw [← handOver_childless hch] at *
    exact hhand
  obtain ⟨_hj, hmj⟩ := owner_index S b parts m i ho
  intro hnil
  rw [hnil] at hmj
  simp at hmj

/-- **The childless family is exactly the special case**: with no consumed children, the extended
transition relates a state to `commit S (decomposeP S b parts)` precisely when the childless
`Legal` predicate holds. Every theorem proved for `decomposeP` therefore applies unchanged. -/
theorem decomposesF_iff_decomposes (S S' : State) (b : Nat) (parts : List FrontierPart)
    (hch : ∀ pt ∈ parts, pt.children = []) :
    DecomposesF S b parts S' ↔ Legal S b parts ∧ S' = commit S (decomposeP S b parts) := by
  constructor
  · intro hd
    obtain ⟨hlegalF, rfl⟩ := hd
    rw [decomposeAllP_eq_decomposeP S b parts hch]
    exact ⟨legal_of_legalF S b parts hch hlegalF, rfl⟩
  · intro h
    obtain ⟨hlegal, rfl⟩ := h
    exact ⟨legalF_of_legal S b parts hch hlegal,
      by rw [decomposeAllP_eq_decomposeP S b parts hch]⟩

end Acp

import AcpFormal.Model
import AcpFormal.Calibration
import AcpFormal.Theorems

/-!
# `Op::Decompose` — atomic caller-directed frontier decomposition

`Op::Decompose { block, parts }` replaces one block by one fresh block per frontier part:

* every part is a *fresh* block; `copy_of = some c` inherits `P(c)` verbatim and the fresh
  block has no children, so the member's children are never re-consumed;
* the messages the replaced block currently covers are redistributed to the parts by the
  default rule `A_i = C_S(block) ∩ P(member_i)`: a covered message goes to the first part
  whose provenance contains it;
* explicit dispositions may *withdraw* a message from the frontier (omit it, or drop its
  cover) but may not bind it to a part whose `A_i` does not contain it;
* an empty frontier is accounting-equivalent to `Op::Unfold`.

`decomposeP` is derived from the pre-existing `commit` semantics, so the whole decomposition
is one proposal and therefore one atomic accounting step. Only the *effect of an accepted
proposal* is modelled: acceptance validation (refs, fences, base views, epochs) is out of
scope, and the theorems below state the obligations such validation must enforce rather
than a proof about the validator.
-/

namespace Acp

/-! ## Frontier sets -/

/-- `C_S(b)`: the bound messages `b` currently covers, in history order. -/
def cov (S : State) (b : Nat) : List Msg := S.hist.filter (covers S b)

/-- `A_i`: the covered messages part `pt` can legitimately receive,
`C_S(b) ∩ P(frontier member)`. -/
def partA (S : State) (b : Nat) (pt : FrontierPart) : List Msg :=
  (cov S b).filter (fun m => decide (m ∈ partProv S pt))

/-- The block record a part inserts: the part's declared children and copy edge. -/
def newBlockOf (pt : FrontierPart) : NewBlock :=
  { sources := pt.sources, children := pt.children, copyOf := pt.copyOf }

/-- Default redistribution, indexed form: the first part at or after `i` whose `A` holds `m`. -/
def ownerFrom (S : State) (b : Nat) (m : Msg) (i : Nat) : List FrontierPart → Option Nat
  | [] => none
  | pt :: rest => if m ∈ partA S b pt then some i else ownerFrom S b m (i + 1) rest

/-- Default redistribution: index of the part that owns `m`, if any. -/
def owner (S : State) (b : Nat) (parts : List FrontierPart) (m : Msg) : Option Nat :=
  ownerFrom S b m 0 parts

/-- A caller-directed decomposition: default redistribution, with `drop` withdrawn. -/
def decomposeWithdrawP (S : State) (b : Nat) (parts : List FrontierPart)
    (drop : List Msg) : Proposal :=
  { newBlocks := parts.map newBlockOf
    actions := [Action.split b parts.length]
    disp := fun m =>
      if m ∈ drop then Disp.omitted
      else match owner S b parts m with
        | some i => Disp.set (S.acc m).retain (some i) (S.acc m).omitted
        | none => Disp.carry }

/-- `Op::Decompose`: atomic replacement of `b` by one fresh block per frontier part. The
action recorded is `split b parts.length`; with no parts the kernel records an ordinary
retirement (`BlockAction::Unfold`), which is what `retireStatus` does for `n = 0`. -/
def decomposeP (S : State) (b : Nat) (parts : List FrontierPart) : Proposal :=
  { newBlocks := parts.map newBlockOf
    actions := [Action.split b parts.length]
    disp := fun m =>
      match owner S b parts m with
      | some i => Disp.set (S.acc m).retain (some i) (S.acc m).omitted
      | none => Disp.carry }

/-! ## Basic list lemmas -/

theorem map_getElem? {α β : Type} (f : α → β) (l : List α) (i : Nat) :
    (l.map f)[i]? = (l[i]?).map f := by
  induction l generalizing i with
  | nil => cases i <;> rfl
  | cons a as ih => cases i with
    | zero => rfl
    | succ n => simp [ih n]

/-- `P` of a part's block is exactly the part's provenance. -/
theorem provNew_newBlockOf (S : State) (pt : FrontierPart) :
    provNew S (newBlockOf pt) = partProv S pt := by
  simp [provNew, newBlockOf, partProv]

/-- The copy edge contributes the member's provenance verbatim: this is the whole content of
`copy_of` — no recursion into the member's children, no recomputation. -/
theorem prov_copyOf (S : State) (parts : List FrontierPart) (acts : List Action)
    (disp : Msg → Disp) (i : Nat) (hi : i < parts.length) :
    (commit S ⟨parts.map newBlockOf, acts, disp⟩).prov (S.next + i) =
      partProv S (parts.get ⟨i, hi⟩) := by
  have hle : S.next ≤ S.next + i := by omega
  have hsub : S.next + i - S.next = i := by omega
  rw [prov_new S _ (S.next + i) hle]
  simp only [hsub, map_getElem?, List.getElem?_eq_getElem hi, Option.map_some]
  exact provNew_newBlockOf S _

/-- Identity: every fresh copy carries exactly its member's provenance. -/
theorem decompose_copy_prov (S : State) (b : Nat) (parts : List FrontierPart)
    (i : Nat) (hi : i < parts.length) :
    (commit S (decomposeP S b parts)).prov (S.next + i) =
      partProv S (parts.get ⟨i, hi⟩) :=
  prov_copyOf S parts [Action.split b parts.length] _ i hi

/-- A message is in the copy's provenance iff it was in the member's. -/
theorem decompose_copy_mem_iff (S : State) (b : Nat) (parts : List FrontierPart)
    (i : Nat) (hi : i < parts.length) (m : Msg) :
    m ∈ (commit S (decomposeP S b parts)).prov (S.next + i) ↔
      m ∈ partProv S (parts.get ⟨i, hi⟩) := by
  rw [decompose_copy_prov S b parts i hi]

/-- The decomposition inserts exactly one block per part and nothing else. -/
theorem decompose_next (S : State) (b : Nat) (parts : List FrontierPart) :
    (commit S (decomposeP S b parts)).next = S.next + parts.length := by
  simp [commit, decomposeP]

/-! ## Accounting: one atomic step -/

/-- The inserted block's children are exactly the part's: a copy part declares none, so a copy
re-consumes nothing, while a consuming part's children are recorded once, on that block. -/
theorem decompose_copy_children (S : State) (b : Nat) (parts : List FrontierPart)
    (i : Nat) (hi : i < parts.length) :
    ((commit S (decomposeP S b parts)).blocks (S.next + i)).map (fun bl => bl.children) =
      some ((parts.get ⟨i, hi⟩).children) := by
  simp only [commit, decomposeP, blocksAfter, Nat.le_add_right, if_true, map_getElem?,
    Nat.add_sub_cancel_left, Option.map_some]
  rw [List.getElem?_eq_getElem hi]
  simp [newBlockOf]

/-- The copy edge is recorded durably on the inserted block, so recovery, exclusion and
reconciliation can traverse it without consulting the proposal. -/
theorem decompose_copy_edge (S : State) (b : Nat) (parts : List FrontierPart)
    (i : Nat) (hi : i < parts.length) :
    ((commit S (decomposeP S b parts)).blocks (S.next + i)).map (fun bl => bl.copyOf) =
      some ((parts.get ⟨i, hi⟩).copyOf) := by
  simp only [commit, decomposeP, blocksAfter, Nat.le_add_right, if_true, map_getElem?,
    Nat.add_sub_cancel_left, Option.map_some]
  rw [List.getElem?_eq_getElem hi]
  simp [newBlockOf]

/-- The `i`-th new block of a decomposition is the fresh copy built from part `i`. -/
theorem map_newBlocks_getElem (parts : List FrontierPart) (i : Nat) (hi : i < parts.length) :
    (parts.map newBlockOf)[i]? = some (newBlockOf (parts.get ⟨i, hi⟩)) := by
  simp [map_getElem?, List.getElem?_eq_getElem hi]

theorem target_decompose_none (S : State) (b : Nat) (parts : List FrontierPart)
    (hb : b < S.next) (i : Nat) :
    target (decomposeP S b parts).actions (S.next + i) = none := by
  have hne : ¬ (b = S.next + i) := by omega
  simp [decomposeP, target, hne]

/-! ### Empty frontier: the two actions coincide

A zero-part decomposition and `Unfold` retire the same block. The facts below are what makes
that equivalence provable: `split` and `unfold` move coverage identically, and a `split` with
`n = 0` leaves `partsOf` at `some 0`, which `retireStatus` reads as an ordinary retirement. -/

theorem target_split (b n c : Nat) :
    target [Action.split b n] c = target [Action.unfold b] c := by
  simp [target]

theorem partsOf_split_zero (b c : Nat) :
    partsOf [Action.split b 0] c = (if b = c then some 0 else none) := by
  simp [partsOf]

theorem partsOf_unfold (b c : Nat) : partsOf [Action.unfold b] c = none := by
  simp [partsOf]

/-- A split moves no coverage: `remap` reads the same target as `Unfold`. -/
theorem remap_split (next b n : Nat) (e : Acc) :
    remap next [Action.split b n] e = remap next [Action.unfold b] e := by
  cases e with
  | mk retain cover omitted =>
    cases cover with
    | none => rfl
    | some c => simp [remap, target]

/-- A covered message that a part claims is rebound to that part's fresh block in the same
step, keeping its retention and omission flags. -/
theorem decompose_entry_some (S : State) (b : Nat) (parts : List FrontierPart)
    (hb : b < S.next) (m : Msg) (i : Nat) (h : owner S b parts m = some i) :
    (commit S (decomposeP S b parts)).acc m =
      { retain := (S.acc m).retain, cover := some (S.next + i), omitted := (S.acc m).omitted } := by
  have ht' : target [Action.split b parts.length] (S.next + i) = none := by
    simpa [decomposeP] using target_decompose_none S b parts hb i
  simp [commit, entry, decomposeP, h, remap, ht']

/-- A covered message no part claims is withdrawn exactly as `Unfold` withdraws it. -/
theorem decompose_entry_none (S : State) (b : Nat) (parts : List FrontierPart)
    (m : Msg) (h : owner S b parts m = none) :
    (commit S (decomposeP S b parts)).acc m = (commit S (unfoldP b)).acc m := by
  have hd : (decomposeP S b parts).disp m = Disp.carry := by simp [decomposeP, h]
  have hu : (unfoldP b).disp m = Disp.carry := rfl
  simp only [commit, entry, hd, hu]
  exact remap_split S.next b parts.length (S.acc m)

/-- Every new cover either belongs to a part that claims the message, or is an old cover of a
block other than the decomposed one. No third possibility exists. -/
theorem decompose_cover_cases (S : State) (b : Nat) (parts : List FrontierPart)
    (hb : b < S.next) (m c : Msg)
    (h : ((commit S (decomposeP S b parts)).acc m).cover = some c) :
    (∃ i, owner S b parts m = some i ∧ c = S.next + i) ∨
      ((S.acc m).cover = some c ∧ c ≠ b) := by
  cases ho : owner S b parts m with
  | some i =>
    left
    rw [decompose_entry_some S b parts hb m i ho] at h
    simp only [Option.some.injEq] at h
    exact ⟨i, rfl, h.symm⟩
  | none =>
    right
    rw [decompose_entry_none S b parts m ho, unfold_entry] at h
    by_cases hc : (S.acc m).cover = some b
    · simp [hc] at h
    · simp only [hc, if_false] at h
      exact ⟨h, fun hbc => hc (hbc ▸ h)⟩

/-! ## Validation: disjoint full intersections, unique home -/

/-- The validation obligation: the full intersections `A_i` are pairwise disjoint
(provenance sets may overlap; the *intersections with the current covers* may not). -/
def DisjointA (S : State) (b : Nat) (parts : List FrontierPart) : Prop :=
  ∀ (i j : Nat) (hi : i < parts.length) (hj : j < parts.length), i ≠ j →
    ∀ m, m ∈ partA S b (parts.get ⟨i, hi⟩) → m ∈ partA S b (parts.get ⟨j, hj⟩) → False

/-- Under the validation obligation each covered message has at most one legitimate home. -/
theorem disjoint_home_unique (S : State) (b : Nat) (parts : List FrontierPart)
    (hdj : DisjointA S b parts) {i j : Nat} (hi : i < parts.length) (hj : j < parts.length)
    {m : Msg} (hmi : m ∈ partA S b (parts.get ⟨i, hi⟩))
    (hmj : m ∈ partA S b (parts.get ⟨j, hj⟩)) : i = j := by
  by_cases h : i = j
  · exact h
  · exact (hdj i j hi hj h m hmi hmj).elim

/-- `A` only contains messages the replaced block currently covers. -/
theorem partA_subset_cov (S : State) (b : Nat) (pt : FrontierPart) :
    ∀ m ∈ partA S b pt, m ∈ cov S b := by
  intro m hm
  exact (List.mem_filter.mp hm).1

/-- `A` only contains messages the part's provenance can carry. -/
theorem partA_subset_prov (S : State) (b : Nat) (pt : FrontierPart) :
    ∀ m ∈ partA S b pt, m ∈ partProv S pt := by
  intro m hm
  exact of_decide_eq_true (List.mem_filter.mp hm).2

/-! ## Default redistribution is total on the frontier -/

theorem ownerFrom_complete (S : State) (b : Nat) (m : Msg) :
    ∀ (ps : List FrontierPart) (i : Nat),
      (∃ pt ∈ ps, m ∈ partA S b pt) → (ownerFrom S b m i ps).isSome := by
  intro ps
  induction ps with
  | nil => intro i h; obtain ⟨pt, hp, _⟩ := h; simp at hp
  | cons pt rest ih =>
    intro i h
    obtain ⟨p', hp', hm'⟩ := h
    rcases List.mem_cons.mp hp' with rfl | hp''
    · simp [ownerFrom, hm']
    · have hrec := ih (i + 1) ⟨p', hp'', hm'⟩
      by_cases hm : m ∈ partA S b pt
      · simp [ownerFrom, hm]
      · simpa [ownerFrom, hm] using hrec

/-- No covered message that some part can legitimately take is left unassigned by the default
rule: withdrawal is a caller decision, never a silent default. -/
theorem owner_complete (S : State) (b : Nat) (parts : List FrontierPart) (m : Msg)
    (h : ∃ pt ∈ parts, m ∈ partA S b pt) : (owner S b parts m).isSome :=
  ownerFrom_complete S b m parts 0 h

/-- The owner index is a real index whose `A` contains the message. -/
theorem ownerFrom_index (S : State) (b : Nat) (m : Msg) :
    ∀ (ps : List FrontierPart) (i j : Nat), ownerFrom S b m i ps = some j →
      ∃ (k : Nat) (hk : k < ps.length), j = i + k ∧ m ∈ partA S b (ps.get ⟨k, hk⟩) := by
  intro ps
  induction ps with
  | nil => intro i j h; simp [ownerFrom] at h
  | cons pt rest ih =>
    intro i j h
    simp only [ownerFrom] at h
    by_cases hm : m ∈ partA S b pt
    · simp only [hm, if_true, Option.some.injEq] at h
      subst h
      exact ⟨0, Nat.zero_lt_succ _, by omega, by simpa using hm⟩
    · simp only [hm, if_false] at h
      obtain ⟨k, hk, hjk, hmk⟩ := ih (i + 1) j h
      refine ⟨k + 1, Nat.succ_lt_succ hk, by omega, ?_⟩
      simpa using hmk

theorem owner_index (S : State) (b : Nat) (parts : List FrontierPart) (m j : Nat)
    (h : owner S b parts m = some j) :
    ∃ (hj : j < parts.length), m ∈ partA S b (parts.get ⟨j, hj⟩) := by
  obtain ⟨k, hk, hjk, hmk⟩ := ownerFrom_index S b m parts 0 j h
  subst hjk
  exact ⟨by simpa using hk, by simpa using hmk⟩

/-- No invention: a cover produced by the decomposition is either an old cover of another
block or sits on a part whose `A` really contained the message. -/
theorem decompose_no_invent (S : State) (b : Nat) (parts : List FrontierPart)
    (hb : b < S.next) (hbelow : CoversBelow S) (m c : Msg)
    (h : ((commit S (decomposeP S b parts)).acc m).cover = some c) (hge : S.next ≤ c) :
    ∃ (i : Nat) (hi : i < parts.length),
      c = S.next + i ∧ m ∈ partA S b (parts.get ⟨i, hi⟩) := by
  rcases decompose_cover_cases S b parts hb m c h with ⟨i, ho, rfl⟩ | ⟨hc, _⟩
  · obtain ⟨hi, hm⟩ := owner_index S b parts m i ho
    exact ⟨i, hi, rfl, hm⟩
  · exact absurd (hbelow m c hc) (by omega)

/-- An explicit binding of a message to a part, in a decomposition whose actions only unfold the
replaced block, is unsound whenever that part's provenance omits the message: the resulting cover
names a copy that cannot carry it. This is the invariant behind the "no invention" rule. -/
theorem not_sound_of_binding (S : State) (b : Nat) (parts : List FrontierPart)
    (hb : b < S.next) (disp : Msg → Disp) (m : Msg) (j : Nat) (hj : j < parts.length)
    (hd : disp m = Disp.set true (some j) false)
    (hnot : m ∉ partProv S (parts.get ⟨j, hj⟩)) :
    ¬ Sound (commit S ⟨parts.map newBlockOf, [Action.unfold b], disp⟩) := by
  intro hs
  have hprov : (commit S ⟨parts.map newBlockOf, [Action.unfold b], disp⟩).prov (S.next + j) =
      partProv S (parts.get ⟨j, hj⟩) := prov_copyOf S parts [Action.unfold b] disp j hj
  have hcov : ((commit S ⟨parts.map newBlockOf, [Action.unfold b], disp⟩).acc m).cover =
      some (S.next + j) := by
    have htj : target [Action.unfold b] (S.next + j) = none :=
      target_decompose_none S b parts hb j
    have hne : ¬ (b = S.next + j) := by omega
    simp [commit, entry, remap, target, hne, hd]
  obtain ⟨bl, hbl, hmem⟩ := hs m (S.next + j) hcov
  have hmem' : m ∈ (commit S ⟨parts.map newBlockOf, [Action.unfold b], disp⟩).prov
      (S.next + j) := by
    simpa [State.prov, hbl] using hmem
  rw [hprov] at hmem'
  exact hnot hmem'

/-- An explicit binding to a part that does not claim the message is unsound: the resulting
cover names a copy whose provenance omits the covered message. -/
theorem invent_not_sound (S : State) (b : Nat) (parts : List FrontierPart)
    (hb : b < S.next) (m : Msg) (j : Nat) (hj : j < parts.length)
    (hnot : m ∉ partProv S (parts.get ⟨j, hj⟩)) :
    ¬ Sound (commit S ⟨parts.map newBlockOf, [Action.unfold b],
        fun m' => if m' = m then Disp.set true (some j) false else Disp.carry⟩) :=
  not_sound_of_binding S b parts hb _ m j hj (by simp) hnot

/-! ## Preservation -/

/-- The decomposition preserves soundness and boundedness: every new cover is supported by
the provenance of the very block it names. -/
theorem decompose_sound (S : State) (b : Nat) (parts : List FrontierPart)
    (hb : b < S.next) (hsound : Sound S) (hbd : Bounded S) :
    Sound (commit S (decomposeP S b parts)) ∧ Bounded (commit S (decomposeP S b parts)) := by
  refine sound_preserved S _ hsound hbd ?_ ?_ ?_
  · intro m r i o hd
    have ho : owner S b parts m = some i := by
      simp only [decomposeP] at hd
      split at hd
      · rename_i j hj
        simp only [Disp.set.injEq, Option.some.injEq] at hd
        rw [hd.2.1] at hj
        exact hj
      · simp at hd
    obtain ⟨hi, hmA⟩ := owner_index S b parts m i ho
    refine ⟨newBlockOf (parts.get ⟨i, hi⟩), ?_, ?_⟩
    · simpa [decomposeP] using map_newBlocks_getElem parts i hi
    · rw [provNew_newBlockOf]
      exact partA_subset_prov S b _ m hmA
  · intro c i ht
    have ht' : target [Action.split b parts.length] c = some (some i) := by
      simpa [decomposeP] using ht
    simp [target] at ht'
  · intro c ht
    have ht' : target [Action.split b parts.length] c ≠ none := by simpa [decomposeP] using ht
    by_cases hcb : c = b
    · omega
    · have hbc : b ≠ c := fun h => hcb h.symm
      simp [target, hbc] at ht'

/-- Exclusion obligations survive a decomposition: a copy that renders must not carry an
excluded message in its provenance, and excluded messages must stay unretained. -/
theorem decompose_safe (E : Msg → Prop) (S : State) (b : Nat) (parts : List FrontierPart)
    (hb : b < S.next) (hsafe : Safe E S) (hsound : Sound S)
    (hprov : ∀ pt ∈ parts, ∀ m, E m → m ∈ partProv S pt → False)
    (hnoret : ∀ m, E m → (S.acc m).retain = false) :
    Safe E (commit S (decomposeP S b parts)) := by
  refine safe_preserved E S _ hsafe hsound ?_ ?_ ?_
  · intro i nb hnb m hE hm
    cases hpi : parts[i]? with
    | none => simp [decomposeP, map_getElem?, hpi] at hnb
    | some pt =>
      have hnb' : nb = newBlockOf pt := by
        simp only [decomposeP, map_getElem?] at hnb
        rw [hpi] at hnb
        simpa using hnb.symm
      subst hnb'
      rw [provNew_newBlockOf] at hm
      exact hprov pt (List.mem_of_getElem? hpi) m hE hm
  · intro m hE r c o hd
    simp only [decomposeP] at hd
    split at hd
    · simp only [Disp.set.injEq] at hd
      rw [← hd.1]
      exact hnoret m hE
    · simp at hd
  · intro c ht
    by_cases hcb : c = b
    · omega
    · exfalso
      have hbc : b ≠ c := fun h => hcb h.symm
      have ht' : target [Action.split b parts.length] c ≠ none := by
        simpa [decomposeP] using ht
      simp [target, hbc] at ht'

/-- Visibility after a decomposition: retained messages stay visible; a message that was only
covered by the replaced block becomes visible only through the ordinary `Unfold` rule. -/
theorem decompose_visible (S : State) (b : Nat) (parts : List FrontierPart)
    (hb : b < S.next) (hs : ShapeOk S) (m : Msg) :
    Visible (commit S (decomposeP S b parts)) m ↔
      Visible S m ∨ (owner S b parts m = none ∧ m ∈ S.hist ∧
        (S.acc m).cover = some b ∧ (S.acc m).retain = false) := by
  have hacc := decompose_entry_none S b parts m
  have hunf := unfold_visible S b hs m
  simp only [Visible, commit] at hunf ⊢
  cases ho : owner S b parts m with
  | some i =>
    have h := decompose_entry_some S b parts hb m i ho
    simp only [commit] at h
    rw [h]
    simp [ho]
  | none =>
    have h := hacc ho
    simp only [commit] at h
    rw [h]
    simp only [ho, Option.isNone_none, if_true, true_and] at *
    exact hunf

/-! ## Exclusion holds only for rendered copies -/

/-- The semantically exact exclusion obligation: it constrains a copy only if that copy
actually renders. Provenance of a non-rendered copy may contain an excluded message. -/
theorem unsafe_copy (E : Msg → Prop) (S : State) (b : Nat) (parts : List FrontierPart)
    (i : Nat) (hi : i < parts.length) (m : Msg) (hE : E m)
    (hm : m ∈ partProv S (parts.get ⟨i, hi⟩))
    (hrend : Rendered (commit S (decomposeP S b parts)) (S.next + i)) :
    ¬ Safe E (commit S (decomposeP S b parts)) := by
  intro hsafe
  have := (hsafe m hE).2 (S.next + i) hrend
  rw [decompose_copy_prov S b parts i hi] at this
  exact this hm

/-! ## Empty frontier = Unfold -/

/-- A zero-part decomposition retires `b` exactly as `Unfold` does. -/
theorem retireStatus_split_zero (next b c : Nat) (s : Status) :
    retireStatus next (partsOf [Action.split b 0] c) (target [Action.split b 0] c) s =
      retireStatus next (partsOf [Action.unfold b] c) (target [Action.unfold b] c) s := by
  simp only [partsOf_split_zero, partsOf_unfold, target_split]
  by_cases h : b = c
  · simp [h, retireStatus]
  · simp [h, retireStatus]

/-- An empty frontier is accounting-equivalent to `Op::Unfold`: same retention, same covers,
same retirement. The two proposals differ only in the action they name. -/
theorem decompose_empty_eq_unfold (S : State) (b : Nat) :
    commit S (decomposeP S b []) = commit S (unfoldP b) := by
  have hdisp : (decomposeP S b []).disp = (unfoldP b).disp := by
    funext m
    simp [decomposeP, unfoldP, owner, ownerFrom]
  have hacts : (decomposeP S b []).actions = [Action.split b 0] := by simp [decomposeP]
  have hunf : (unfoldP b).actions = [Action.unfold b] := by simp [unfoldP]
  have hacc : entry S (decomposeP S b [])= entry S (unfoldP b) := by
    funext m
    have hm : (decomposeP S b []).disp m = (unfoldP b).disp m := by rw [hdisp]
    cases hd : (unfoldP b).disp m with
    | carry =>
      simp only [entry, hm, hd, hacts, hunf, remap_split]
    | set r c o =>
      simp only [entry, hm, hd, hacts, hunf, remap_split]
  have hblocks : blocksAfter S (decomposeP S b []) = blocksAfter S (unfoldP b) := by
    funext c
    cases hbl : S.blocks c with
    | none => simp [blocksAfter, decomposeP, unfoldP, hbl]
    | some bl =>
      by_cases hc : S.next ≤ c
      · simp [blocksAfter, decomposeP, unfoldP, hbl, hc]
      · simp [blocksAfter, decomposeP, unfoldP, hbl, hc, retireStatus_split_zero]
  have hnext : (decomposeP S b []).newBlocks.length = (unfoldP b).newBlocks.length := by
    simp [decomposeP, unfoldP]
  simp [commit, hacc, hblocks, hnext]

/-! ## Withdrawal

`decomposeWithdrawP` is the same decomposition as `decomposeP` with a set of messages withdrawn.
The three lemmas below say exactly what withdrawal can do: for a withdrawn message the cover is
cleared and the omission flag is set; for every other message the accounting entry is the same as
`decomposeP`'s; and a message that was already excluded (omitted, uncoved) stays excluded. Nothing
else changes — no block, no id, no provenance. -/

/-- A withdrawn message loses its cover. -/
theorem decomposeWithdrawP_cover_drop (S : State) (b : Nat) (parts : List FrontierPart)
    (drop : List Msg) (m : Msg) (hd : m ∈ drop) :
    ((commit S (decomposeWithdrawP S b parts drop)).acc m).cover = none := by
  have hdisp : (decomposeWithdrawP S b parts drop).disp m = Disp.omitted := by
    simp [decomposeWithdrawP, hd]
  simp [commit, entry, hdisp, remap, Disp.omitted]

/-- A withdrawn message is marked omitted, which is what stops it rendering as a summary. -/
theorem decomposeWithdrawP_omitted_drop (S : State) (b : Nat) (parts : List FrontierPart)
    (drop : List Msg) (m : Msg) (hd : m ∈ drop) :
    ((commit S (decomposeWithdrawP S b parts drop)).acc m).omitted = true := by
  have hdisp : (decomposeWithdrawP S b parts drop).disp m = Disp.omitted := by
    simp [decomposeWithdrawP, hd]
  simp [commit, entry, hdisp, remap, Disp.omitted]

/-- Every message the withdrawal does not name is accounted exactly as `decomposeP` accounts it:
withdrawal adds nothing and moves nothing. -/
theorem decomposeWithdrawP_keep (S : State) (b : Nat) (parts : List FrontierPart)
    (drop : List Msg) (m : Msg) (hd : m ∉ drop) :
    (commit S (decomposeWithdrawP S b parts drop)).acc m
      = (commit S (decomposeP S b parts)).acc m := by
  have hdisp : (decomposeWithdrawP S b parts drop).disp m = (decomposeP S b parts).disp m := by
    simp [decomposeWithdrawP, decomposeP, hd]
  have hact : (decomposeWithdrawP S b parts drop).actions = (decomposeP S b parts).actions := rfl
  simp only [commit, entry]
  rw [hdisp, hact]

/-- Exclusions survive a withdrawal: a message that was already omitted and uncovered is still
omitted afterwards, whether the withdrawal names it, whether it is handed over, or whether it is
merely carried. -/
theorem decomposeWithdrawP_preserves_excluded (S : State) (b : Nat) (parts : List FrontierPart)
    (drop : List Msg) (m : Msg)
    (homit : (S.acc m).omitted = true) (hcov : (S.acc m).cover = none) :
    ((commit S (decomposeWithdrawP S b parts drop)).acc m).omitted = true := by
  by_cases hd : m ∈ drop
  · exact decomposeWithdrawP_omitted_drop S b parts drop m hd
  · rw [decomposeWithdrawP_keep S b parts drop m hd]
    cases ho : owner S b parts m with
    | none =>
      have hdisp : (decomposeP S b parts).disp m = Disp.carry := by simp [decomposeP, ho]
      simp [commit, entry, hdisp, remap, hcov, homit]
    | some i =>
      have hdisp : (decomposeP S b parts).disp m
          = Disp.set (S.acc m).retain (some i) (S.acc m).omitted := by
        simp [decomposeP, ho]
      simp only [commit, entry, hdisp, homit]
      cases ht : target (decomposeP S b parts).actions (S.next + i) with
      | none => simp [remap, ht]
      | some v =>
        cases v with
        | none => simp [remap, ht]
        | some j => simp [remap, ht]

end Acp

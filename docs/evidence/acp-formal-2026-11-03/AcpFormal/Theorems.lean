import AcpFormal.Model
import AcpFormal.Calibration
namespace Acp

/-! ## Projection characterisation: `render` lists exactly the visible messages and rendered blocks -/


theorem msg_not_sumPart (S : State) (m x : Msg) : Item.msg x ∉ sumPart S m := by
  unfold sumPart; split
  · split <;> simp
  · simp

theorem sum_not_msgPart (S : State) (m : Msg) (b : Nat) : Item.sum b ∉ msgPart S m := by
  unfold msgPart; split <;> simp

theorem msg_mem_renderOne (S : State) (m x : Msg) :
    Item.msg x ∈ renderOne S m ↔ x = m ∧ (S.acc m).retain = true := by
  simp only [renderOne, List.mem_append, msg_not_sumPart, or_false, msgPart]
  cases hr : (S.acc m).retain <;> simp

theorem sum_mem_renderOne (S : State) (m : Msg) (b : Nat) :
    Item.sum b ∈ renderOne S m ↔ (S.acc m).cover = some b ∧ anchor S b = some m := by
  simp only [renderOne, List.mem_append, sum_not_msgPart, false_or, sumPart]
  cases hc : (S.acc m).cover with
  | none => simp
  | some c =>
    by_cases ha : anchor S c = some m
    · simp only [ha, if_true, List.mem_singleton, Item.sum.injEq, Option.some.injEq]
      constructor
      · rintro rfl; exact ⟨rfl, ha⟩
      · rintro ⟨rfl, _⟩; rfl
    · simp only [ha, if_false, List.not_mem_nil, false_iff, Option.some.injEq, not_and]
      rintro rfl; exact ha

theorem render_msg (S : State) (m : Msg) : Item.msg m ∈ render S ↔ Visible S m := by
  simp only [render, List.mem_flatMap, msg_mem_renderOne, Visible]
  constructor
  · rintro ⟨a, ha, rfl, hr⟩; exact ⟨ha, hr⟩
  · rintro ⟨ha, hr⟩; exact ⟨m, ha, rfl, hr⟩

theorem render_sum (S : State) (b : Nat) : Item.sum b ∈ render S ↔ Rendered S b := by
  simp only [render, List.mem_flatMap, sum_mem_renderOne, Rendered]
  constructor
  · rintro ⟨m, hm, hc, _⟩; exact ⟨m, hm, hc⟩
  · rintro ⟨m, hm, hc⟩
    have hsome : (S.hist.find? (covers S b)).isSome := by
      rw [List.find?_isSome]; exact ⟨m, hm, by simp [covers, hc]⟩
    obtain ⟨a, ha⟩ := Option.isSome_iff_exists.mp hsome
    have hpa : covers S b a = true := List.find?_some ha
    exact ⟨a, List.mem_of_find?_eq_some ha, by simpa [covers] using hpa, ha⟩

/-! ## T1 — coverage monotonicity

For a block that existed before the commit, coverage can only be lost, and a block named
by any action loses all of it. This holds for the accounting step of *every* proposal:
no validation rule is used. Consequence: an inert block never renders again. -/

theorem remap_cover_cases (n : Nat) (acts : List Action) (e : Acc) (b : Nat)
    (h : (remap n acts e).cover = some b) :
    (e.cover = some b ∧ target acts b = none) ∨
      ∃ c i, e.cover = some c ∧ target acts c = some (some i) ∧ b = n + i := by
  unfold remap at h
  cases hc : e.cover with
  | none => simp [hc] at h
  | some c =>
    simp only [hc] at h
    cases ht : target acts c with
    | none =>
      simp only [ht] at h; rw [hc] at h; injection h with h; subst h; exact Or.inl ⟨rfl, ht⟩
    | some o =>
      cases o with
      | none => simp [ht] at h
      | some i => simp [ht] at h; exact Or.inr ⟨c, i, rfl, ht, h.symm⟩

theorem cover_monotone (S : State) (p : Proposal) (m : Msg) (b : Nat) (hb : b < S.next)
    (h : ((commit S p).acc m).cover = some b) :
    (S.acc m).cover = some b ∧ target p.actions b = none := by
  simp only [commit, entry] at h
  split at h
  · rcases remap_cover_cases _ _ _ _ h with h1 | ⟨c, i, _, _, rfl⟩
    · exact h1
    · exfalso; omega
  · rename_i r c o _
    rcases remap_cover_cases _ _ _ _ h with ⟨h1, _⟩ | ⟨c', i, h1, _, rfl⟩
    · cases c with
      | none => simp at h1
      | some j => simp at h1; exfalso; omega
    · exfalso; omega

theorem rendered_monotone (S : State) (p : Proposal) (b : Nat) (hb : b < S.next)
    (h : Rendered (commit S p) b) : Rendered S b ∧ target p.actions b = none := by
  obtain ⟨m, hm, hc⟩ := h
  have := cover_monotone S p m b hb hc
  exact ⟨⟨m, hm, this.1⟩, this.2⟩

/-! ## T2 — exact visibility effect of unfold

For a carry-all unfold of `b`, the verbatim set grows by exactly the messages `b`
covered without retaining them, and `b` is the only summary that leaves. -/

def ShapeOk (S : State) : Prop := ∀ m, (S.acc m).cover.isSome → (S.acc m).omitted = false

theorem unfold_entry (S : State) (b : Nat) (m : Msg) :
    (commit S (unfoldP b)).acc m =
      if (S.acc m).cover = some b then
        { S.acc m with cover := none,
                       retain := if !(S.acc m).retain && !(S.acc m).omitted then true else (S.acc m).retain }
      else S.acc m := by
  simp only [commit, entry, unfoldP, remap]
  cases hc : (S.acc m).cover with
  | none => simp
  | some c =>
    by_cases hbc : b = c
    · subst hbc; simp [target]
    · have : c ≠ b := fun h => hbc h.symm
      simp [target, hbc, this]

theorem unfold_visible (S : State) (b : Nat) (hs : ShapeOk S) (m : Msg) :
    Visible (commit S (unfoldP b)) m ↔
      Visible S m ∨ (m ∈ S.hist ∧ (S.acc m).cover = some b ∧ (S.acc m).retain = false) := by
  simp only [Visible, unfold_entry]
  show m ∈ S.hist ∧ _ ↔ _
  by_cases hc : (S.acc m).cover = some b
  · have ho : (S.acc m).omitted = false := hs m (by simp [hc])
    cases hr : (S.acc m).retain <;> simp [hc, hr, ho]
  · simp [hc]

theorem unfold_rendered (S : State) (b c : Nat) :
    Rendered (commit S (unfoldP b)) c ↔ Rendered S c ∧ c ≠ b := by
  simp only [Rendered, show (commit S (unfoldP b)).hist = S.hist from rfl, unfold_entry]
  constructor
  · rintro ⟨m, hm, h⟩
    by_cases hc : (S.acc m).cover = some b
    · simp [hc] at h
    · simp [hc] at h; exact ⟨⟨m, hm, h⟩, by rintro rfl; exact hc h⟩
  · rintro ⟨⟨m, hm, h⟩, hne⟩
    refine ⟨m, hm, ?_⟩
    have : ¬ (S.acc m).cover = some b := by rw [h]; simpa using hne
    simp [this, h, hne]

/-! ## T3 — round trip of a childless range fold

A childless `FoldRange` over `srcs` that carries everything else, followed by its unfold,
exposes exactly `srcs`. The round trip restores verbatim visibility iff every bound
source was already visible: the D2 precondition, derived rather than assumed. For an
explicit-source `Fold` this precondition is not sufficient (Calibration, case 4), because
the fold proposal may itself change other dispositions. -/

def rangeFold (srcs : List Msg) : Proposal :=
  ⟨[⟨srcs, [], none⟩], [], fun m => if m ∈ srcs then Disp.cover 0 else .carry⟩

def CoversBelow (S : State) : Prop := ∀ m c, (S.acc m).cover = some c → c < S.next

theorem rangeFold_entry (S : State) (srcs : List Msg) (m : Msg) :
    (commit S (rangeFold srcs)).acc m =
      if m ∈ srcs then ⟨false, some S.next, false⟩ else S.acc m := by
  simp only [commit, entry, rangeFold]
  by_cases h : m ∈ srcs
  · simp [h, Disp.cover, remap, target]
  · simp only [h, if_false]; unfold remap; split <;> simp [target]

theorem range_roundtrip_visible (S : State) (srcs : List Msg)
    (hlt : CoversBelow S) (m : Msg) :
    Visible (commit (commit S (rangeFold srcs)) (unfoldP S.next)) m ↔
      Visible S m ∨ (m ∈ S.hist ∧ m ∈ srcs) := by
  simp only [Visible, unfold_entry, rangeFold_entry]
  show m ∈ S.hist ∧ _ ↔ _
  by_cases hm : m ∈ srcs
  · simp only [hm, if_true]; simp
    exact fun h _ => h
  · have hne : (S.acc m).cover ≠ some S.next := fun h => Nat.lt_irrefl _ (hlt m _ h)
    simp [hm, hne]

theorem range_roundtrip_iff (S : State) (srcs : List Msg) (hlt : CoversBelow S) :
    (∀ m, Visible (commit (commit S (rangeFold srcs)) (unfoldP S.next)) m ↔ Visible S m) ↔
      (∀ m ∈ srcs, m ∈ S.hist → Visible S m) := by
  simp only [range_roundtrip_visible S srcs hlt]
  constructor
  · intro h m hm hh; exact (h m).mp (Or.inr ⟨hh, hm⟩)
  · intro h m
    constructor
    · rintro (hv | ⟨hh, hm⟩)
      · exact hv
      · exact h m hm hh
    · exact Or.inl

/-! ## T4 — structural exclusion: preservation

`E` is an exclusion obligation independent of accounting. `Safe E S`: no excluded
message renders verbatim, and no rendered summary has an excluded message in its
provenance. Provenance is the declared boundary; summary text is not inspected.

`safe_preserved` needs no hypothesis about unfold: in a safe, sound state no bound
excluded message is covered at all (`excluded_uncovered`), so unfold cannot expose one.
The only obligations are on construction (transitive provenance of new blocks, consumed
children included) and on explicit retains. -/

def Sound (S : State) : Prop := ∀ m c, (S.acc m).cover = some c → ∃ bl, S.blocks c = some bl ∧ m ∈ bl.prov
def Bounded (S : State) : Prop := ∀ b, S.next ≤ b → S.blocks b = none

def Safe (E : Msg → Prop) (S : State) : Prop :=
  ∀ m, E m → ¬ Visible S m ∧ ∀ b, Rendered S b → m ∉ S.prov b

theorem excluded_uncovered (E : Msg → Prop) (S : State) (hsafe : Safe E S) (hsound : Sound S)
    (m : Msg) (hE : E m) (hm : m ∈ S.hist) : (S.acc m).cover = none := by
  cases hc : (S.acc m).cover with
  | none => rfl
  | some c =>
    obtain ⟨bl, hbl, hp⟩ := hsound m c hc
    have := (hsafe m hE).2 c ⟨m, hm, hc⟩
    simp [State.prov, hbl] at this
    exact absurd hp this

theorem lt_of_block (S : State) (hbd : Bounded S) (b : Nat) (bl : Block)
    (h : S.blocks b = some bl) : b < S.next :=
  Nat.lt_of_not_le fun hge => by rw [hbd b hge] at h; cases h

theorem prov_old (S : State) (p : Proposal) (b : Nat) (hb : b < S.next) :
    (commit S p).prov b = S.prov b := by
  have h' : ¬ S.next ≤ b := Nat.not_le.mpr hb
  simp only [commit, State.prov, blocksAfter, h', if_false]
  cases hb' : S.blocks b <;> simp

theorem prov_new (S : State) (p : Proposal) (b : Nat) (hb : S.next ≤ b) :
    (commit S p).prov b = match p.newBlocks[b - S.next]? with
      | some nb => provNew S nb
      | none => [] := by
  simp only [commit, State.prov, blocksAfter, hb, if_true]
  cases p.newBlocks[b - S.next]? <;> simp

theorem target_new_none (S : State) (p : Proposal)
    (hact : ∀ c, target p.actions c ≠ none → c < S.next) (i : Nat) :
    target p.actions (S.next + i) = none := by
  cases h : target p.actions (S.next + i) with
  | none => rfl
  | some _ =>
    exfalso
    have := hact _ (by rw [h]; simp)
    omega

theorem safe_preserved (E : Msg → Prop) (S : State) (p : Proposal)
    (hsafe : Safe E S) (hsound : Sound S)
    (hnew : ∀ (i : Nat) (nb : NewBlock), p.newBlocks[i]? = some nb → ∀ m, E m → m ∉ provNew S nb)
    (hexp : ∀ m, E m → ∀ r c o, p.disp m = .set r c o → r = false)
    (hact : ∀ c, target p.actions c ≠ none → c < S.next) :
    Safe E (commit S p) := by
  intro m hE
  constructor
  · rintro ⟨hm, hr⟩
    simp only [commit, entry] at hr
    split at hr
    · have hnc := excluded_uncovered E S hsafe hsound m hE hm
      simp only [remap, hnc] at hr
      exact (hsafe m hE).1 ⟨hm, hr⟩
    · rename_i r c o hd
      have hr0 := hexp m hE r c o hd
      subst hr0
      cases c with
      | none => simp [remap] at hr
      | some i => simp [remap, target_new_none S p hact i] at hr
  · intro b hb hmem
    by_cases hlt : b < S.next
    · have hR := (rendered_monotone S p b hlt hb).1
      rw [prov_old S p b hlt] at hmem
      exact (hsafe m hE).2 b hR hmem
    · rw [prov_new S p b (by omega)] at hmem
      cases hnb : p.newBlocks[b - S.next]? with
      | none => simp [hnb] at hmem
      | some nb => simp only [hnb] at hmem; exact hnew _ nb hnb m hE hmem

/-- Cover soundness and boundedness are preserved under the coverage checks the kernel
makes (`check_cover`, `check_children`, the cover-index range check, D5). Together with
`safe_preserved` this makes `Safe ∧ Sound ∧ Bounded` an inductive invariant. -/
theorem sound_preserved (S : State) (p : Proposal) (hsound : Sound S) (hbd : Bounded S)
    (hc1 : ∀ m r i o, p.disp m = .set r (some i) o →
      ∃ nb, p.newBlocks[i]? = some nb ∧ m ∈ provNew S nb)
    (hc2 : ∀ c i, target p.actions c = some (some i) →
      ∃ nb, p.newBlocks[i]? = some nb ∧ c ∈ nb.children)
    (hact : ∀ c, target p.actions c ≠ none → c < S.next) :
    Sound (commit S p) ∧ Bounded (commit S p) := by
  constructor
  · intro m b hcov
    show ∃ bl, blocksAfter S p b = some bl ∧ m ∈ bl.prov
    have new_ok : ∀ i, b = S.next + i → (∃ nb, p.newBlocks[i]? = some nb ∧ m ∈ provNew S nb) →
        ∃ bl, blocksAfter S p b = some bl ∧ m ∈ bl.prov := by
      rintro i rfl ⟨nb, hnb, hp⟩
      refine ⟨⟨nb.sources, nb.children, provNew S nb, nb.copyOf, .active⟩, ?_, hp⟩
      simp [blocksAfter, Nat.add_sub_cancel_left, hnb]
    simp only [commit, entry] at hcov
    split at hcov
    · rcases remap_cover_cases _ _ _ _ hcov with ⟨h1, _⟩ | ⟨c, i, h1, ht, rfl⟩
      · obtain ⟨bl, hbl, hp⟩ := hsound m b h1
        have hblt := lt_of_block S hbd b bl hbl
        refine ⟨{ bl with status := retireStatus S.next (partsOf p.actions b) (target p.actions b) bl.status }, ?_, hp⟩
        simp [blocksAfter, Nat.not_le.mpr hblt, hbl]
      · obtain ⟨nb, hnb, hch⟩ := hc2 c i ht
        obtain ⟨bl, hbl, hp⟩ := hsound m c h1
        refine new_ok i rfl ⟨nb, hnb, ?_⟩
        have hchild : m ∈ nb.children.flatMap S.prov :=
          List.mem_flatMap.mpr ⟨c, hch, by simp [State.prov, hbl, hp]⟩
        exact List.mem_append.mpr (Or.inr hchild)
    · rename_i r c o hd
      rcases remap_cover_cases _ _ _ _ hcov with ⟨h1, _⟩ | ⟨c', i, h1, ht, rfl⟩
      · cases c with
        | none => simp at h1
        | some i =>
          simp at h1
          exact new_ok i h1.symm (hc1 m r i o hd)
      · cases c with
        | none => simp at h1
        | some j =>
          simp at h1
          subst h1
          rw [target_new_none S p hact j] at ht
          cases ht
  · intro b hb
    simp only [commit] at hb
    simp only [commit, blocksAfter, show S.next ≤ b by omega, if_true]
    have : p.newBlocks[b - S.next]? = none := by
      rw [List.getElem?_eq_none_iff]; omega
    simp [this]

/-! ## T5 — structural exclusion: establishment in one commit

From any safe, sound, bounded state, exclusion of a further message `m0` is established by
one commit: unfold every rendered block whose provenance contains `m0`, explicitly omit
`m0`, carry everything else. Whether the Rust kernel *accepts* that proposal is not
modelled here. -/

def renderedB (S : State) (b : Nat) : Bool := S.hist.any (covers S b)

def affected (S : State) (m0 : Msg) : List Nat :=
  (List.range S.next).filter fun b => renderedB S b && decide (m0 ∈ S.prov b)

def excludeP (S : State) (m0 : Msg) : Proposal :=
  ⟨[], (affected S m0).map .unfold, fun m => if m = m0 then Disp.omitted else .carry⟩

theorem target_unfolds (l : List Nat) (c : Nat) :
    target (l.map .unfold) c = if c ∈ l then some none else none := by
  induction l with
  | nil => simp [target]
  | cons a as ih =>
    simp only [List.map_cons, target, ih, List.mem_cons]
    by_cases h : a = c
    · subst h; simp
    · have : c ≠ a := fun e => h e.symm
      simp [h, this]

theorem establish (E : Msg → Prop) (S : State) (m0 : Msg)
    (hsafe : Safe E S) (hsound : Sound S) (hbd : Bounded S) :
    Safe (fun m => E m ∨ m = m0) (commit S (excludeP S m0)) := by
  have hcov : ∀ m b, ((commit S (excludeP S m0)).acc m).cover = some b →
      (S.acc m).cover = some b ∧ b ∉ affected S m0 := by
    intro m b h
    simp only [commit, entry, excludeP] at h
    split at h
    · rcases remap_cover_cases _ _ _ _ h with ⟨h1, ht⟩ | ⟨c, i, _, ht, _⟩
      · rw [target_unfolds] at ht
        exact ⟨h1, by intro hb; simp [hb] at ht⟩
      · rw [target_unfolds] at ht; split at ht <;> simp at ht
    · rename_i r c o hd
      by_cases hm : m = m0
      · simp only [hm, if_true, Disp.omitted, Disp.set.injEq] at hd
        obtain ⟨_, rfl, _⟩ := hd
        simp [remap] at h
      · simp [hm] at hd
  intro m hE
  constructor
  · rintro ⟨hm, hr⟩
    simp only [commit, entry, excludeP] at hr
    split at hr
    · rename_i hd
      rcases hE with hE | rfl
      · have hnc := excluded_uncovered E S hsafe hsound m hE hm
        simp only [remap, hnc] at hr
        exact (hsafe m hE).1 ⟨hm, hr⟩
      · simp [Disp.omitted] at hd
    · rename_i r c o hd
      by_cases hm0 : m = m0
      · simp only [hm0, if_true, Disp.omitted, Disp.set.injEq] at hd
        obtain ⟨rfl, rfl, _⟩ := hd
        simp [remap] at hr
      · simp [hm0] at hd
  · intro b hb hmem
    obtain ⟨m', hm', hc'⟩ := hb
    obtain ⟨hc, hnot⟩ := hcov m' b hc'
    obtain ⟨bl, hbl, _⟩ := hsound m' b hc
    have hblt := lt_of_block S hbd b bl hbl
    rw [prov_old S _ b hblt] at hmem
    have hR : Rendered S b := ⟨m', hm', hc⟩
    rcases hE with hE | rfl
    · exact (hsafe m hE).2 b hR hmem
    · apply hnot
      simp only [affected, List.mem_filter, List.mem_range, Bool.and_eq_true, decide_eq_true_eq]
      refine ⟨hblt, ?_, hmem⟩
      simp only [renderedB, List.any_eq_true]
      exact ⟨m', hm', by simp [covers, hc]⟩

/-- `establish` keeps the whole invariant, so exclusion can be established repeatedly. -/
theorem establish_invariant (E : Msg → Prop) (S : State) (m0 : Msg)
    (hsafe : Safe E S) (hsound : Sound S) (hbd : Bounded S) :
    Safe (fun m => E m ∨ m = m0) (commit S (excludeP S m0)) ∧
      Sound (commit S (excludeP S m0)) ∧ Bounded (commit S (excludeP S m0)) := by
  refine ⟨establish E S m0 hsafe hsound hbd, sound_preserved S _ hsound hbd ?_ ?_ ?_⟩
  · intro m r i o hd
    simp only [excludeP] at hd
    split at hd <;> simp [Disp.omitted] at hd
  · intro c i ht
    simp only [excludeP, target_unfolds] at ht
    split at ht <;> simp at ht
  · intro c ht
    simp only [excludeP, target_unfolds] at ht
    split at ht
    · rename_i hc
      simp only [affected, List.mem_filter, List.mem_range] at hc
      exact hc.1
    · exact absurd rfl ht

/-! ### Calibration of the establishment construction

Executed against Rust at `a981479`: m1 sits in the provenance of two rendered blocks (an
explicit retain withdrew it from the first, a later range fold took it into the second).
The Rust kernel accepts one proposal unfolding both and omitting m1; the result renders
`message 1, message 3, message 4`. The model's `excludeP` picks the same two blocks and
produces the same projection. -/

def x1 : State := commit (init [0, 1, 2, 3]) ⟨[⟨[0, 1], [], none⟩], [], dispOf [(0, Disp.cover 0), (1, Disp.cover 0)]⟩
def x2 : State := commit x1 ⟨[], [], dispOf [(1, Disp.retain)]⟩
def x3 : State := commit x2 ⟨[⟨[1, 2], [], none⟩], [], dispOf [(1, Disp.cover 0), (2, Disp.cover 0)]⟩

example : render x3 = [.sum 0, .sum 1, .msg 3] := by decide
example : affected x3 1 = [0, 1] := by decide
example : render (commit x3 (excludeP x3 1)) = [.msg 0, .msg 2, .msg 3] := by decide

end Acp

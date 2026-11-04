/-
# Properties of the consuming family

`AcpFormal/Family.lean` defines the accepted relation for a decomposition whose parts may consume
live children (`LegalF`/`DecomposesF`).  It proves what that relation *is* — the closed action list
of `decomposeActs`, the kernel-shaped disposition function built from `handOver`, and the bridge to
the childless relation of `AcpFormal/Decompose.lean` — but not what it *preserves*.  This file adds
the properties the childless family already had and the consuming one did not:

* which block a retirement action can name (`target_decomposeActs_some`), which is the fact the
  kernel's `check_children` and `Fate::Parent` rules both depend on;
* preservation of `Sound` and `Bounded` (`decomposeAllP_sound`, `decomposesF_sound`);
* no invention of coverage (`decomposeAllP_cover_named`, `decomposeAllP_cover_carried`): a cover
  produced by the decomposition is a part whose intersection with the replaced block contained the
  message, or a part that consumes a block whose provenance already held it — never anything else;
* exclusion stability (`decomposeAllP_excluded_stable`) and omission preservation
  (`decomposeAllP_omitted`);
* the empty frontier (`decomposesF_empty_eq_unfold`), which is the childless
  `decompose_empty_eq_unfold` in the consuming vocabulary.

Every theorem here is stated over the model's own definitions.  None of them says that the Rust
kernel satisfies `LegalF`, and none of them is a statement about wall-clock behaviour: the
correspondence to the kernel is the one recorded in `REPORT.md` §*Version 2d* — modelled predicates
plus the measured probes D16, D17, D20, D24, D25.
-/
import AcpFormal.Family

namespace Acp

/-! ## `remap` keeps the omission flag -/

/-- `remap` never clears `omitted`: it either leaves the entry alone, or rewrites the cover, or
withdraws the cover and possibly raises `retain`. -/
theorem remap_omitted (n : Nat) (acts : List Action) (e : Acc) :
    (remap n acts e).omitted = e.omitted := by
  unfold remap
  split
  · rfl
  · split <;> rfl

/-! ## What a retirement action can name -/

/-- `target` over a concatenation: the first list that answers wins. -/
theorem target_append (as bs : List Action) (c : Nat) :
    target (as ++ bs) c =
      (match target as c with
        | some v => some v
        | none => target bs c) := by
  induction as with
  | nil => simp [target]
  | cons a rest ih =>
    cases a with
    | unfold d =>
      simp only [List.cons_append, target]
      by_cases h : d = c
      · simp [h]
      · simp [h, ih]
    | consume d i =>
      simp only [List.cons_append, target]
      by_cases h : d = c
      · simp [h]
      · simp [h, ih]
    | split d n =>
      simp only [List.cons_append, target]
      by_cases h : d = c
      · simp [h]
      · simp [h, ih]

/-- Consuming a list of children is answered exactly by the first child that matches the query. -/
theorem target_consumeMap (children : List Nat) (i c : Nat) :
    target (children.map (fun c' => Action.consume c' i)) c =
      (if c ∈ children then some (some i) else none) := by
  induction children with
  | nil => simp [target]
  | cons d rest ih =>
    simp only [List.map_cons, target]
    by_cases h : d = c
    · subst h
      simp
    · have h' : ¬ (c = d) := fun hc => h hc.symm
      simp [h, h', ih]

/-- A retirement produced by a part names a child of that part, at that part's index. -/
theorem target_consumeActsFrom (parts : List FrontierPart) :
    ∀ (i c j : Nat), target (consumeActsFrom i parts) c = some (some j) →
      ∃ (k : Nat) (hk : k < parts.length),
        c ∈ (parts.get ⟨k, hk⟩).children ∧ j = i + k := by
  induction parts with
  | nil =>
    intro i c j h
    simp [consumeActsFrom, target] at h
  | cons pt rest ih =>
    intro i c j h
    rw [consumeActsFrom, target_append] at h
    by_cases hc : c ∈ pt.children
    · rw [target_consumeMap, if_pos hc] at h
      simp at h
      refine ⟨0, ?_, ?_, by omega⟩
      · simp
      · subst h
        simpa using hc
    · rw [target_consumeMap, if_neg hc] at h
      obtain ⟨k, hk, hmem, hj⟩ := ih (i + 1) c j h
      refine ⟨k + 1, ?_, ?_, by omega⟩
      · simp only [List.length_cons]
        omega
      · simpa [List.getElem_cons_succ] using hmem

/-- No retirement of the consuming family answers `some none`: the only blocks retired with a fate
are the replaced block (`split`) and consumed children. -/
theorem target_consumeActsFrom_ne_none (parts : List FrontierPart) :
    ∀ (i c : Nat), target (consumeActsFrom i parts) c ≠ some none := by
  induction parts with
  | nil =>
    intro i c h
    simp [consumeActsFrom, target] at h
  | cons pt rest ih =>
    intro i c h
    rw [consumeActsFrom, target_append] at h
    by_cases hc : c ∈ pt.children
    · rw [target_consumeMap, if_pos hc] at h
      simp at h
    · rw [target_consumeMap, if_neg hc] at h
      exact ih (i + 1) c h

/-- A cover that the decomposition redirects to a new block names a part that consumes the block
that previously held the message. -/
theorem target_decomposeActs_some (b : Nat) (parts : List FrontierPart) (c j : Nat)
    (h : target (decomposeActs b parts) c = some (some j)) :
    ∃ (k : Nat) (hk : k < parts.length), j = k ∧ c ∈ (parts.get ⟨k, hk⟩).children := by
  have hstep : target (decomposeActs b parts) c =
      (if b = c then some none else target (consumeActs parts) c) := by
    simp [decomposeActs, target, consumeActs]
  rw [hstep] at h
  by_cases hbc : b = c
  · rw [if_pos hbc] at h
    simp at h
  · rw [if_neg hbc] at h
    obtain ⟨k, hk, hmem, hjk⟩ := target_consumeActsFrom parts 0 c j h
    exact ⟨k, hk, by omega, hmem⟩

/-- No action of the decomposition targets a fresh identifier: the split names the replaced block
and the retirements name consumed children, all of which are older than `S.next`. -/
theorem target_decomposeActs_of_ge (S : State) (b : Nat) (parts : List FrontierPart)
    (hb : b < S.next)
    (hch : ∀ (i : Nat) (hi : i < parts.length), ∀ c ∈ (parts.get ⟨i, hi⟩).children, c < S.next)
    {c : Nat} (hc : S.next ≤ c) : target (decomposeActs b parts) c = none := by
  have hbc : ¬ (b = c) := by omega
  have hstep : target (decomposeActs b parts) c =
      (if b = c then some none else target (consumeActs parts) c) := by
    simp [decomposeActs, target, consumeActs]
  rw [hstep, if_neg hbc]
  by_cases ht : target (consumeActs parts) c = none
  · exact ht
  · exfalso
    cases hcase : target (consumeActs parts) c with
    | none => exact ht hcase
    | some v =>
      cases v with
      | none => exact target_consumeActsFrom_ne_none parts 0 c hcase
      | some j =>
        obtain ⟨k, hk, hmem, -⟩ := target_consumeActsFrom parts 0 c j hcase
        exact absurd (hch k hk c hmem) (by omega)

/-! ## Preservation -/

/-- A message in a part's intersection is in that part's provenance. -/
theorem partA_prov (S : State) (b : Nat) (pt : FrontierPart) {m : Msg}
    (h : m ∈ partA S b pt) : m ∈ partProv S pt := by
  have h' := (List.mem_filter.mp h).2
  simpa using h'

/-- The action list of the consuming proposal, in the vocabulary the `target` lemmas use. -/
theorem decomposeAllP_actions (S : State) (b : Nat) (parts : List FrontierPart) :
    (decomposeAllP S b parts).actions = decomposeActs b parts := rfl

/-- Soundness and boundedness are preserved by the consuming decomposition: every redirected cover
is supported by the provenance of the block it now names, either through the part's own provenance
(redistribution) or through the consumed child's provenance (`remap` on `Action.consume`). -/
theorem decomposeAllP_sound (S : State) (b : Nat) (parts : List FrontierPart)
    (hb : b < S.next) (hsound : Sound S) (hbd : Bounded S)
    (hch : ∀ (i : Nat) (hi : i < parts.length), ∀ c ∈ (parts.get ⟨i, hi⟩).children, c < S.next) :
    Sound (commit S (decomposeAllP S b parts)) ∧
      Bounded (commit S (decomposeAllP S b parts)) := by
  refine sound_preserved S _ hsound hbd ?_ ?_ ?_
  · intro m r i o hd
    have ho : owner S b parts m = some i := by
      simp only [decomposeAllP] at hd
      split at hd
      · rename_i j hj
        simp only [Disp.set.injEq] at hd
        have hji : j = i := Option.some.inj hd.2.1
        subst hji
        exact hj
      · simp at hd
    obtain ⟨hi, hm⟩ := owner_index S b parts m i ho
    refine ⟨newBlockOf (parts.get ⟨i, hi⟩), ?_, ?_⟩
    · show (parts.map newBlockOf)[i]? = some (newBlockOf (parts.get ⟨i, hi⟩))
      rw [map_getElem?, List.getElem?_eq_getElem hi]
      rfl
    · rw [provNew_newBlockOf]
      exact partA_prov S b _ hm
  · intro c i ht
    obtain ⟨k, hk, hji, hmem⟩ := target_decomposeActs_some b parts c i ht
    refine ⟨newBlockOf (parts.get ⟨k, hk⟩), ?_, ?_⟩
    · show (decomposeAllP S b parts).newBlocks[i]? = some (newBlockOf (parts.get ⟨k, hk⟩))
      rw [show i = k from hji]
      simp only [decomposeAllP]
      rw [map_getElem?, List.getElem?_eq_getElem hk]
      rfl
    · simpa [newBlockOf] using hmem
  · intro c ht
    by_cases hcs : c < S.next
    · exact hcs
    · exfalso
      have hnone := target_decomposeActs_of_ge S b parts hb hch (c := c) (by omega)
      rw [decomposeAllP_actions] at ht
      rw [hnone] at ht
      exact ht rfl

/-- The accepted consuming transition preserves soundness and boundedness. -/
theorem decomposesF_sound {S S' : State} (b : Nat) (parts : List FrontierPart)
    (hd : DecomposesF S b parts S') (hb : b < S.next)
    (hsound : Sound S) (hbd : Bounded S) :
    Sound S' ∧ Bounded S' := by
  obtain ⟨hL, rfl⟩ := hd
  exact decomposeAllP_sound S b parts hb hsound hbd hL.2.2.1

/-! ## No invention of coverage -/

/-- A message the redistribution assigns to a part is covered by that part's fresh block. -/
theorem decomposeAllP_cover_named (S : State) (b : Nat) (parts : List FrontierPart)
    (hb : b < S.next)
    (hch : ∀ (i : Nat) (hi : i < parts.length), ∀ c ∈ (parts.get ⟨i, hi⟩).children, c < S.next)
    {m : Msg} {i : Nat} (ho : owner S b parts m = some i) :
    ((commit S (decomposeAllP S b parts)).acc m).cover = some (S.next + i) := by
  have hd : (decomposeAllP S b parts).disp m =
      Disp.set (S.acc m).retain (some i) (S.acc m).omitted := by
    simp [decomposeAllP, ho]
  have ht : target (decomposeActs b parts) (S.next + i) = none :=
    target_decomposeActs_of_ge S b parts hb hch (c := S.next + i) (by omega)
  simp only [commit, entry, hd, decomposeAllP_actions]
  show (remap S.next (decomposeActs b parts)
      { retain := (S.acc m).retain, cover := some (S.next + i),
        omitted := (S.acc m).omitted }).cover = some (S.next + i)
  simp [remap, ht]

/-- A message the redistribution leaves alone can only be re-covered by a part that consumes the
block currently holding it.  Nothing else can appear on the carried route. -/
theorem decomposeAllP_cover_carried (S : State) (b : Nat) (parts : List FrontierPart)
    (hbelow : CoversBelow S) {m : Msg} (ho : owner S b parts m = none) {c : Nat}
    (hge : S.next ≤ c)
    (h : ((commit S (decomposeAllP S b parts)).acc m).cover = some c) :
    ∃ (i : Nat) (hi : i < parts.length) (c₀ : Nat),
      c = S.next + i ∧ (S.acc m).cover = some c₀ ∧ c₀ ∈ (parts.get ⟨i, hi⟩).children := by
  have hd : (decomposeAllP S b parts).disp m = Disp.carry := by
    simp [decomposeAllP, ho]
  have hmain : (remap S.next (decomposeAllP S b parts).actions (S.acc m)).cover = some c := by
    simpa [commit, entry, hd] using h
  rcases remap_cover_cases _ _ _ _ hmain with ⟨h1, -⟩ | ⟨c₀, i, h1, ht, hc⟩
  · exact absurd (hbelow m c h1) (by omega)
  · obtain ⟨k, hk, hji, hmem⟩ := target_decomposeActs_some b parts c₀ i ht
    exact ⟨k, hk, c₀, by omega, h1, by simpa [hji] using hmem⟩

/-! ## Exclusion -/

/-- Exclusions are stable under a decomposition that touches neither the message nor the block
currently holding it: the message keeps exactly the entry it had. -/
theorem decomposeAllP_excluded_stable (S : State) (b : Nat) (parts : List FrontierPart)
    (m : Msg) (hx : owner S b parts m = none)
    (hkeep : ∀ c : Nat, (S.acc m).cover = some c →
      target (decomposeActs b parts) c = none) :
    (commit S (decomposeAllP S b parts)).acc m = S.acc m := by
  have hd : (decomposeAllP S b parts).disp m = Disp.carry := by
    simp [decomposeAllP, hx]
  simp only [commit, entry, hd, decomposeAllP_actions]
  unfold remap
  split
  · rfl
  · rename_i c hcov
    rw [hkeep c hcov]

/-- An omitting disposition survives the decomposition: `omitted` is never cleared, on either the
named or the carried route. -/
theorem decomposeAllP_omitted (S : State) (b : Nat) (parts : List FrontierPart)
    (hb : b < S.next)
    (hch : ∀ (i : Nat) (hi : i < parts.length), ∀ c ∈ (parts.get ⟨i, hi⟩).children, c < S.next)
    (m : Msg) (hm : (S.acc m).omitted = true) :
    ((commit S (decomposeAllP S b parts)).acc m).omitted = true := by
  cases ho : owner S b parts m with
  | none =>
    have hd : (decomposeAllP S b parts).disp m = Disp.carry := by
      simp [decomposeAllP, ho]
    simp only [commit, entry, hd]
    rw [remap_omitted]
    exact hm
  | some i =>
    have hd : (decomposeAllP S b parts).disp m =
        Disp.set (S.acc m).retain (some i) (S.acc m).omitted := by
      simp [decomposeAllP, ho]
    have ht : target (decomposeActs b parts) (S.next + i) = none :=
      target_decomposeActs_of_ge S b parts hb hch (c := S.next + i) (by omega)
    simp only [commit, entry, hd, decomposeAllP_actions]
    show (remap S.next (decomposeActs b parts)
        { retain := (S.acc m).retain, cover := some (S.next + i),
          omitted := (S.acc m).omitted }).omitted = true
    simp [remap, ht, hm]

/-! ## The empty frontier -/

/-- With no parts the consuming decomposition is the childless one: the action lists and the
disposition function coincide. -/
theorem decomposeAllP_nil_eq_decomposeP (S : State) (b : Nat) :
    decomposeAllP S b [] = decomposeP S b [] := rfl

/-- Empty frontier equivalence, in the consuming vocabulary: committing a decomposition with no
parts is committing an unfold. -/
theorem decomposesF_empty_eq_unfold (S : State) (b : Nat) :
    commit S (decomposeAllP S b []) = commit S (unfoldP b) := by
  rw [decomposeAllP_nil_eq_decomposeP]
  exact decompose_empty_eq_unfold S b

end Acp

import AcpFormal.Decompose

/-!
# Reconciliation over copy edges (`copy_of`)

`Kernel::reconcile` (`src/kernel.rs:1246`) walks a history rewrite and drops
every block that no longer has material to stand for: a block whose own sources
changed, and any block that depends on such a block through a consumption,
child or copy edge.  The walk is a fixed point (`block_invalidated`,
`src/kernel.rs:1318`), which for a finite block set is the least set of blocks
closed under those edges.

This file models exactly that relation and proves the closure laws that the
Rust probe `probes_decompose::reconciliation_closes_over_copy_edges` measures.

## Abstraction (stated, not hidden)

* A rewrite is a `Chg`: the messages whose identity changed, the full message
  membership of the rewired history, and the rewired grouping.  This is enough to
  model `block_invalidated` rules (5) and (6) directly:
  * rule (5) — every source must still match `seq`/`content`/`group` — is the
    `sources` arm, whose side condition is "the message's identity moved, or it
    left the history, or its group changed";
  * rule (6) — group structure preserved, no member added, removed or moved — is
    the `groupShape` arm, which compares the rewired membership of a group against
    the block's declared membership of that group, as the kernel's
    `history.members(g)` comparison does.
* What is still abstracted: `seq`, `content` and `group` are not modelled
  separately, so the model cannot distinguish "the content changed" from "the
  message moved to another sequence position"; both are `m ∈ chg.msgs`.  A rewrite
  therefore has to be described by the verdict a per-source comparison reaches,
  not by the raw bytes.
* Block retirement is `Status.unfolded` / `.consumed p` / `.decomposed into`.
  Because the decomposed status records the part ids, the kernel's two-ended edge
  ("the retired block names the parts that replaced it, and that name must not
  outlive them") is modelled by the `decomposed` arm.
* "Missing dependency" (`!contains_key`) coincides with "dropped" for every
  block the model allocates: `Bounded` states that no block exists at or beyond
  `S.next`, and every dependency of an allocated block is an allocated block.
  The model therefore treats "dropped or missing" as "dropped".
-/

namespace Acp

/-- The rewrite a reconciliation compares against: what changed, what is still
there, and how the history is grouped now.  `block_invalidated` reads all three. -/
structure Chg where
  /-- Messages whose identity (`content`, `seq` or `group`) the rewrite changed. -/
  msgs : List Msg := []
  /-- The full message membership of the rewired history, in declaration order. -/
  live : List Msg := []
  /-- The rewired grouping (`ViewItem.group`). -/
  groupOf : Msg → Option Nat := fun _ => none

/-- The rewrite used by calibration: these messages changed; membership and
grouping are exactly the state's own. -/
def Chg.msgsOnly (S : State) (ms : List Msg) : Chg :=
  { msgs := ms, live := S.hist, groupOf := S.groupOf }

/-- A block is invalidated by a rewrite: a source's identity moved or its group
changed, a group's membership changed, or a block it consumes, is consumed by,
copied from, or decomposed into is invalidated.  This is the least closure, i.e.
the fixed point `Kernel::reconcile` computes, written inductively instead of by
iteration. -/
inductive Invalid (S : State) (chg : Chg) : Nat → Prop where
  | sources {b : Nat} {bl : Block} (hb : S.blocks b = some bl) {m : Msg}
      (hm : m ∈ bl.sources)
      (hc : m ∈ chg.msgs ∨ m ∉ chg.live ∨ chg.groupOf m ≠ S.groupOf m) :
      Invalid S chg b
  | groupShape {b : Nat} {bl : Block} (hb : S.blocks b = some bl) (g : Nat) {m : Msg}
      (hm : m ∈ bl.sources) (hg : S.groupOf m = some g)
      (hshape : chg.live.filter (fun x => chg.groupOf x = some g) ≠
        bl.sources.filter (fun x => S.groupOf x = some g)) :
      Invalid S chg b
  | child {b : Nat} {bl : Block} (hb : S.blocks b = some bl) {c : Nat}
      (hm : c ∈ bl.children) (h : Invalid S chg c) : Invalid S chg b
  | copied {b : Nat} {bl : Block} (hb : S.blocks b = some bl) {c : Nat}
      (hcopy : bl.copyOf = some c) (h : Invalid S chg c) : Invalid S chg b
  | consumed {b : Nat} {bl : Block} (hb : S.blocks b = some bl) {p : Nat}
      (hst : bl.status = .consumed p) (h : Invalid S chg p) : Invalid S chg b
  | decomposed {b : Nat} {bl : Block} (hb : S.blocks b = some bl) {into : List Nat}
      (hst : bl.status = .decomposed into) {p : Nat} (hp : p ∈ into)
      (hpart : Invalid S chg p) : Invalid S chg b

/-! ## The relation is the least closure of its local rule -/

/-- `Invalid` holds exactly when one of the six local rules fires.  Together
with the constructors this says the relation is *the* least closed set, not an
arbitrary over-approximation. -/
theorem invalid_iff (S : State) (chg : Chg) (b : Nat) :
    Invalid S chg b ↔ ∃ bl : Block, S.blocks b = some bl ∧
      ((∃ m, m ∈ bl.sources ∧
          (m ∈ chg.msgs ∨ m ∉ chg.live ∨ chg.groupOf m ≠ S.groupOf m)) ∨
       (∃ g m, m ∈ bl.sources ∧ S.groupOf m = some g ∧
          chg.live.filter (fun x => chg.groupOf x = some g) ≠
            bl.sources.filter (fun x => S.groupOf x = some g)) ∨
       (∃ c, c ∈ bl.children ∧ Invalid S chg c) ∨
       (∃ c, bl.copyOf = some c ∧ Invalid S chg c) ∨
       (∃ p, bl.status = Status.consumed p ∧ Invalid S chg p) ∨
       (∃ into, bl.status = Status.decomposed into ∧
          ∃ p, p ∈ into ∧ Invalid S chg p)) := by
  constructor
  · intro h
    induction h with
    | sources hb hm hc => exact ⟨_, hb, Or.inl ⟨_, hm, hc⟩⟩
    | groupShape hb g hm hg hshape =>
      exact ⟨_, hb, Or.inr (Or.inl ⟨g, _, hm, hg, hshape⟩)⟩
    | child hb hm h => exact ⟨_, hb, Or.inr (Or.inr (Or.inl ⟨_, hm, h⟩))⟩
    | copied hb hcopy h =>
      exact ⟨_, hb, Or.inr (Or.inr (Or.inr (Or.inl ⟨_, hcopy, h⟩)))⟩
    | consumed hb hst h =>
      exact ⟨_, hb, Or.inr (Or.inr (Or.inr (Or.inr (Or.inl ⟨_, hst, h⟩))))⟩
    | decomposed hb hst hp h =>
      exact ⟨_, hb, Or.inr (Or.inr (Or.inr (Or.inr (Or.inr ⟨_, hst, _, hp, h⟩))))⟩
  · rintro ⟨bl, hb, h⟩
    rcases h with ⟨m, hm, hc⟩ | ⟨g, m, hm, hg, hshape⟩ | ⟨c, hm, h⟩ | ⟨c, hcopy, h⟩
      | ⟨p, hst, h⟩ | ⟨into, hst, p, hp, h⟩
    · exact Invalid.sources hb hm hc
    · exact Invalid.groupShape hb g hm hg hshape
    · exact Invalid.child hb hm h
    · exact Invalid.copied hb hcopy h
    · exact Invalid.consumed hb hst h
    · exact Invalid.decomposed hb hst hp h

/-- A surviving block's own material is unchanged: nothing it declares was
rewritten, and its membership and grouping are still the declared ones.  The
last two statements are double negations because constructively a negative
verdict cannot produce a positive membership proof. -/
theorem not_invalid_sources {S : State} {chg : Chg} {b : Nat} {bl : Block}
    (hb : S.blocks b = some bl) (h : ¬ Invalid S chg b) :
    ∀ m, m ∈ bl.sources →
      m ∉ chg.msgs ∧ ¬ (m ∉ chg.live) ∧ ¬ (chg.groupOf m ≠ S.groupOf m) := by
  intro m hm
  refine ⟨?_, ?_, ?_⟩
  · intro hc
    exact h (Invalid.sources hb hm (Or.inl hc))
  · intro hc
    exact h (Invalid.sources hb hm (Or.inr (Or.inl hc)))
  · intro hc
    exact h (Invalid.sources hb hm (Or.inr (Or.inr hc)))

/-- A surviving block's children survive. -/
theorem not_invalid_children {S : State} {chg : Chg} {b : Nat} {bl : Block}
    (hb : S.blocks b = some bl) (h : ¬ Invalid S chg b) :
    ∀ c, c ∈ bl.children → ¬ Invalid S chg c := by
  intro c hm hi
  exact h (Invalid.child hb hm hi)

/-- A surviving block's copy source survives: the copy edge is two-ended too. -/
theorem not_invalid_copied {S : State} {chg : Chg} {b : Nat} {bl : Block}
    (hb : S.blocks b = some bl) (h : ¬ Invalid S chg b) :
    ∀ c, bl.copyOf = some c → ¬ Invalid S chg c := by
  intro c hcopy hi
  exact h (Invalid.copied hb hcopy hi)

/-! ## Copies drop with what they copied -/

/-- A copy part — no sources of its own, no children, active, one `copy_of`
edge — is invalidated exactly when the block it copied is. -/
theorem invalid_copy_iff {S : State} {chg : Chg} {b c : Nat} {bl : Block}
    (hb : S.blocks b = some bl) (hsrc : bl.sources = []) (hch : bl.children = [])
    (hcopy : bl.copyOf = some c) (hst : bl.status = .active) :
    Invalid S chg b ↔ Invalid S chg c := by
  constructor
  · intro h
    rw [invalid_iff] at h
    obtain ⟨bl', hb', h'⟩ := h
    rw [hb] at hb'
    obtain rfl : bl = bl' := Option.some.inj hb'
    rcases h' with ⟨m, hm, _⟩ | ⟨g, m, hm, _, _⟩ | ⟨d, hd, _⟩ | ⟨d, hd, h⟩ | ⟨p, hst', _⟩
      | ⟨into, hst', _⟩
    · rw [hsrc] at hm
      exact False.elim (List.not_mem_nil hm)
    · rw [hsrc] at hm
      exact False.elim (List.not_mem_nil hm)
    · rw [hch] at hd
      exact False.elim (List.not_mem_nil hd)
    · have hdc : d = c := by
        have : some d = some c := by rw [← hd]; exact hcopy
        exact Option.some.inj this
      rwa [hdc] at h
    · rw [hst] at hst'
      cases hst'
    · rw [hst] at hst'
      cases hst'
  · intro h
    exact Invalid.copied hb hcopy h

/-- Second-generation closure: a copy of a copy is invalidated exactly when the
original block is.  This is the two-edge instance of `invalid_copy_chain_iff`;
the general theorems below cover chains of any length rather than relying on
this lemma being iterated by hand. -/
theorem invalid_copy_gen2 {S : State} {chg : Chg} {b1 b2 b3 : Nat} {bl1 bl2 : Block}
    (h1 : S.blocks b1 = some bl1) (h1s : bl1.sources = []) (h1c : bl1.children = [])
    (h1co : bl1.copyOf = some b2) (h1st : bl1.status = .active)
    (h2 : S.blocks b2 = some bl2) (h2s : bl2.sources = []) (h2c : bl2.children = [])
    (h2co : bl2.copyOf = some b3) (h2st : bl2.status = .active) :
    Invalid S chg b1 ↔ Invalid S chg b3 :=
  (invalid_copy_iff h1 h1s h1c h1co h1st).trans
    (invalid_copy_iff h2 h2s h2c h2co h2st)

/-! ## Arbitrary-length `copy_of` chains

The lemmas above fix the number of generations at the point of statement.  What
the property actually needs is a chain of *any* length, so it is stated here as
an inductive reachability predicate and proved once, by induction on the chain
rather than by iterating a two-edge lemma. -/

/-- The `copy_of` chain from `b` to `d`: zero or more copy edges, each read from
the block that owns it (`c` copies `b`, and `b` reaches `d`). -/
inductive CopyChain (S : State) : Nat → Nat → Prop where
  | refl (b : Nat) : CopyChain S b b
  | step {c b d : Nat} {bl : Block} (hb : S.blocks c = some bl)
      (hcopy : bl.copyOf = some b) (h : CopyChain S b d) : CopyChain S c d

/-- A copy chain every link of which is a pure active copy — the shape condition
`invalid_copy_iff` needs, and therefore the condition under which the closure
below is an equivalence instead of one direction. -/
inductive CopyChainP (S : State) : Nat → Nat → Prop where
  | refl (b : Nat) : CopyChainP S b b
  | step {c b d : Nat} {bl : Block} (hb : S.blocks c = some bl) (hsrc : bl.sources = [])
      (hch : bl.children = []) (hcopy : bl.copyOf = some b) (hst : bl.status = .active)
      (h : CopyChainP S b d) : CopyChainP S c d

/-- A pure chain is a chain. -/
theorem copyChainP_chain {S : State} {b d : Nat} (h : CopyChainP S b d) :
    CopyChain S b d := by
  induction h with
  | refl b => exact CopyChain.refl b
  | step hb _ _ hcopy _ _ ih => exact CopyChain.step hb hcopy ih

/-- **Arbitrary-length copy closure, one direction.**  When the block at the foot
of a `copy_of` chain is invalidated, every block above it is invalidated too,
for a chain of any length and for blocks of any shape: `Invalid.copied` fires on
the edge alone, so no purity hypothesis is needed here. -/
theorem invalid_copy_chain {S : State} {chg : Chg} {b d : Nat} (hc : CopyChain S b d) :
    Invalid S chg d → Invalid S chg b := by
  induction hc with
  | refl _ => intro h; exact h
  | step hb hcopy _ ih => intro h; exact Invalid.copied hb hcopy (ih h)

/-- **Arbitrary-length copy closure, both directions.**  Along a chain of pure
active copies, invalidation is inherited in both directions: the whole chain is
invalid exactly when its foot is. -/
theorem invalid_copy_chain_iff {S : State} {chg : Chg} {b d : Nat}
    (hc : CopyChainP S b d) : (Invalid S chg b ↔ Invalid S chg d) := by
  induction hc with
  | refl _ => exact Iff.rfl
  | step hb hsrc hch hcopy hst _ ih =>
    exact (invalid_copy_iff hb hsrc hch hcopy hst).trans ih

/-! ## What reconciliation does to the state -/

/-- The reconciliation *function*: apply a decidable drop set to a state.  The
kernel derives the drop set as the fixed point of `block_invalidated`; here it
is a parameter, so the interesting content is `reconcileWith_spec` below — any
drop set that agrees with the invalidation relation produces a state in which no
surviving block depends on a dropped one. -/
def reconcileWith (S : State) (D : Nat → Bool) : State :=
  { hist := S.hist
    groupOf := S.groupOf
    acc := fun m =>
      { (S.acc m) with
        cover := match (S.acc m).cover with
                 | some c => if D c then none else some c
                 | none => none }
    blocks := fun b => if D b then none else S.blocks b
    next := S.next }

/-- The state a reconciling kernel produces.  Dropped blocks vanish; surviving
blocks keep their identity, their children and their copy edges; retained and
omitted messages are untouched; a surviving coverage never names a dropped
block (the kernel clears such covers, `src/kernel.rs:1246`). -/
structure Reconciled (S S' : State) (chg : Chg) : Prop where
  hist : S'.hist = S.hist
  retain : ∀ m, (S'.acc m).retain = (S.acc m).retain
  drops : ∀ b, Invalid S chg b → S'.blocks b = none
  keeps : ∀ b, ¬ Invalid S chg b → S'.blocks b = S.blocks b
  drop_only : ∀ b, S'.blocks b = none → S.blocks b ≠ none → Invalid S chg b
  covers : ∀ m c, (S'.acc m).cover = some c → ¬ Invalid S chg c

/-- The kernel's accounting rule that `Reconciled` leaves out.  After clearing a cover whose block
dropped or is missing (`src/kernel.rs:1292-1296`) the kernel **deletes** an entry that is
unretained, coverless and unomitted (`:1297-1299`), and `accepted` reads an absent entry as
`{ retain: true, cover: None, omit: None }` (`:1239-1241`).  So in the state a reconcile leaves
behind, no message is simultaneously unretained, coverless and unomitted.  The model's `acc` is
total, so this is the extra rule that keeps it faithful; `reconcileWith` does not enforce it, which
is why it is carried as a separate predicate rather than folded into `Reconciled`. -/
def ReconciledK (S S' : State) (chg : Chg) : Prop :=
  Reconciled S S' chg ∧
  (∀ m : Msg, (S'.acc m).cover = none → (S'.acc m).omitted = false → (S'.acc m).retain = true)

theorem reconciledK_of_reconciled {S S' : State} {chg : Chg} (h : Reconciled S S' chg)
    (hdef : ∀ m : Msg, (S'.acc m).cover = none → (S'.acc m).omitted = false →
      (S'.acc m).retain = true) : ReconciledK S S' chg :=
  ⟨h, hdef⟩

theorem reconciledK_reconciled {S S' : State} {chg : Chg} (h : ReconciledK S S' chg) :
    Reconciled S S' chg := h.1

/-- Under `ReconciledK` a message that ends up coverless and not omitted is visible: that is exactly
what the kernel's default does for an entry it deleted. -/
theorem reconciledK_visible_of_cover_none {S S' : State} {chg : Chg} (h : ReconciledK S S' chg)
    {m : Msg} (hm : m ∈ S'.hist) (hc : (S'.acc m).cover = none) (ho : (S'.acc m).omitted = false) :
    Visible S' m :=
  ⟨hm, h.2 m hc ho⟩

/-- The invariant is not free: a state that leaves a message coverless, unomitted and *unretained*
is exactly what the model's `reconcileWith` produces where the kernel deletes the entry and reads it
back as retained. This lemma states the difference as a refutation, so a calibration example can
name the state instead of arguing prose. -/
theorem not_reconciledK_of_unretained_coverless {S S' : State} {chg : Chg} {m : Msg}
    (hr : (S'.acc m).retain = false) (hc : (S'.acc m).cover = none) (ho : (S'.acc m).omitted = false) :
    ¬ ReconciledK S S' chg :=
  fun hk => Bool.false_ne_true (hr ▸ hk.2 m hc ho)

theorem reconciled_drops {S S' : State} {chg : Chg} {b : Nat} (h : Reconciled S S' chg)
    (hi : Invalid S chg b) : S'.blocks b = none :=
  h.drops b hi

theorem reconciled_keeps {S S' : State} {chg : Chg} {b : Nat} (h : Reconciled S S' chg)
    (hi : ¬ Invalid S chg b) : S'.blocks b = S.blocks b :=
  h.keeps b hi

/-- A block that was allocated drops exactly when it is invalid.  Both directions
are constructive: the forward one uses `drop_only`, the backward one `drops`, so
no classical decidability of the invalidation relation is needed. -/
theorem reconciled_none_iff {S S' : State} {chg : Chg} {b : Nat} (h : Reconciled S S' chg)
    {bl : Block} (hb : S.blocks b = some bl) :
    (S'.blocks b = none ↔ Invalid S chg b) := by
  constructor
  · intro hb'
    exact h.drop_only b hb' (by rw [hb]; simp)
  · intro hi
    exact reconciled_drops h hi

/-- **Reconciliation closure over `copy_of`.**  A copy and the block it copied
either both survive or both drop: reconciliation never keeps a block whose
material no longer exists in the rewritten history. -/
theorem reconciled_copy_closure {S S' : State} {chg : Chg} {b c : Nat} {bl : Block}
    (h : Reconciled S S' chg) (hb : S.blocks b = some bl) (hsrc : bl.sources = [])
    (hch : bl.children = []) (hcopy : bl.copyOf = some c) (hst : bl.status = .active)
    {blc : Block} (hbc : S.blocks c = some blc) :
    (S'.blocks b = none ↔ S'.blocks c = none) := by
  rw [reconciled_none_iff h hb, reconciled_none_iff h hbc]
  exact invalid_copy_iff hb hsrc hch hcopy hst

/-- The same all-or-nothing statement two copy generations deep: whatever
happens to the original block happens to the whole chain. -/
theorem reconciled_copy_chain {S S' : State} {chg : Chg} {b1 b2 b3 : Nat} {bl1 bl2 : Block}
    (h : Reconciled S S' chg)
    (h1 : S.blocks b1 = some bl1) (h1s : bl1.sources = []) (h1c : bl1.children = [])
    (h1co : bl1.copyOf = some b2) (h1st : bl1.status = .active)
    (h2 : S.blocks b2 = some bl2) (h2s : bl2.sources = []) (h2c : bl2.children = [])
    (h2co : bl2.copyOf = some b3) (h2st : bl2.status = .active)
    {bl3 : Block} (h3 : S.blocks b3 = some bl3) :
    (S'.blocks b1 = none ↔ S'.blocks b3 = none) := by
  rw [reconciled_none_iff h h1, reconciled_none_iff h h3]
  exact invalid_copy_gen2 h1 h1s h1c h1co h1st h2 h2s h2c h2co h2st

/-- **Arbitrary-length reconciliation closure over `copy_of`, one direction.**
If the block at the foot of a copy chain drops, every block above it drops —
for a chain of any length, with no shape hypothesis at all.  This is the
statement `reconciled_copy_chain` gives for two generations, generalised. -/
theorem reconciled_copy_drop_chain {S S' : State} {chg : Chg} {b d : Nat} {bl bld : Block}
    (h : Reconciled S S' chg) (hc : CopyChain S b d)
    (hb : S.blocks b = some bl) (hd : S.blocks d = some bld) :
    S'.blocks d = none → S'.blocks b = none := by
  intro hdrop
  have hinv : Invalid S chg d := (reconciled_none_iff h hd).mp hdrop
  exact (reconciled_none_iff h hb).mpr (invalid_copy_chain hc hinv)

/-- **Arbitrary-length reconciliation closure over `copy_of`, both directions.**
Along a chain of pure active copies, reconciliation keeps a block exactly when it
keeps the block at the foot of the chain. -/
theorem reconciled_copy_chain_iff {S S' : State} {chg : Chg} {b d : Nat} {bl bld : Block}
    (h : Reconciled S S' chg) (hc : CopyChainP S b d)
    (hb : S.blocks b = some bl) (hd : S.blocks d = some bld) :
    (S'.blocks b = none ↔ S'.blocks d = none) := by
  rw [reconciled_none_iff h hb, reconciled_none_iff h hd]
  exact invalid_copy_chain_iff hc

/-- **A consumed child never outlives its parent.**  In a reconciled state a
live block whose retirement names a consumed parent has that parent live too.

The kernel's own loop gives the reason: `block_invalidated` drops a block when
`dropped.contains(parent) || !state.blocks.contains_key(parent)`
(`src/kernel.rs:1318-1339`), and `reconcile` iterates until nothing changes
(`src/kernel.rs:1254-1268`), so on the pass after the parent is dropped the child
becomes invalid and is dropped in the same reconciliation.  The second disjunct
is therefore a guard, not a state that reconciliation can produce: only
`state.blocks.retain` inside `reconcile` removes blocks (`src/kernel.rs:1278`),
and a durable state that carried a consumed child with an absent parent would
have been refused at load by `State::validate_provenance` →
`check_retirement_status`, which returns `Defect::ConflictingBlockOps` when the
named parent is missing (`src/kernel.rs:2160-2172`).

The hypothesis `hp` is where that load-time rule lives: this model's `Invalid`
relation can only speak about blocks the pre-state holds, so a parent that was
never there is outside the model rather than dropped by it. -/
theorem reconciled_consumed_parent_live {S S' : State} {chg : Chg} {b : Nat} {bl : Block}
    (h : Reconciled S S' chg) (hb : S'.blocks b = some bl) {p : Nat}
    (hp : S.blocks p ≠ none) (hst : bl.status = .consumed p) :
    ∃ pl : Block, S'.blocks p = some pl := by
  have hni : ¬ Invalid S chg b := by
    intro hi
    exact absurd (h.drops b hi) (by rw [hb]; simp)
  have hsb : S.blocks b = some bl := by
    rw [← h.keeps b hni]
    exact hb
  rcases hpb : S'.blocks p with _ | pl
  · exact absurd (Invalid.consumed hsb hst (h.drop_only p hpb hp)) hni
  · exact ⟨pl, rfl⟩

/-- Reconciliation never invents coverage: a surviving coverage was already in
the pre-rewrite state and names a block that survived. -/
theorem reconciled_cover_valid {S S' : State} {chg : Chg} {m : Msg} {c : Nat}
    (h : Reconciled S S' chg) (hc : (S'.acc m).cover = some c) :
    ¬ Invalid S chg c := h.covers m c hc

/-- Nothing dropped keeps a summary in the projection. -/
theorem reconciled_summary_of_survivor {S S' : State} {chg : Chg} {b : Nat}
    (h : Reconciled S S' chg) (hr : Rendered S' b) : ¬ Invalid S chg b := by
  obtain ⟨m, _, hc⟩ := hr
  exact h.covers m b hc

/-- Verbatim visibility is untouched by reconciliation: only blocks drop. -/
theorem reconciled_visible_iff {S S' : State} {chg : Chg} {m : Msg}
    (h : Reconciled S S' chg) : Visible S' m ↔ Visible S m := by
  unfold Visible
  rw [h.hist, h.retain m]

/-- A commit allocates block `S.next + i` for its `i`-th new block. -/
theorem blocks_new (S : State) (p : Proposal) (i : Nat) (_hi : i < p.newBlocks.length) :
    (commit S p).blocks (S.next + i) =
      (p.newBlocks[i]?).map
        (fun nb => ⟨nb.sources, nb.children, provNew S nb, nb.copyOf, Status.active⟩) := by
  have hle : S.next ≤ S.next + i := Nat.le_add_right _ _
  simp only [commit, blocksAfter, hle, if_true, Nat.add_sub_cancel_left]

/-- **The reconciliation function satisfies its specification.**  Any drop set
that agrees with `Invalid` — in the kernel, the fixed point of
`block_invalidated` — yields the state the kernel actually builds: invalid
blocks and their covers vanish, everything else keeps its block and its
retention. -/
theorem reconcileWith_spec (S : State) (chg : Chg) (D : Nat → Bool)
    (hD : ∀ b, D b = true ↔ Invalid S chg b) :
    Reconciled S (reconcileWith S D) chg := by
  refine ⟨rfl, ?_, ?_, ?_, ?_, ?_⟩
  · intro m
    rfl
  · intro b h
    have hd : D b = true := (hD b).mpr h
    simp [reconcileWith, hd]
  · intro b h
    have hd : ¬(D b = true) := fun hh => h ((hD b).mp hh)
    cases hdb : D b with
    | true => exact absurd hdb hd
    | false => simp [reconcileWith, hdb]
  · intro b hb hne
    have hd : D b = true := by
      cases h : D b with
      | true => rfl
      | false =>
        simp [reconcileWith, h] at hb
        exact absurd hb hne
    exact (hD b).mp hd
  · intro m c hc
    simp only [reconcileWith] at hc
    cases hcov : (S.acc m).cover with
    | none => simp [hcov] at hc
    | some c' =>
      simp only [hcov] at hc
      split at hc
      · simp at hc
      · rename_i hd
        have hcc : c' = c := by simpa using hc
        have hni : ¬ Invalid S chg c' := fun hi => hd ((hD c').mpr hi)
        simpa [hcc] using hni

/-! ## Decomposition parts inherit the member's reconciliation status -/

/-- A commit leaves every block below `S.next` alone when no action targets it. -/
theorem commit_blocks_old (S : State) (p : Proposal) (c : Nat) (hc : c < S.next)
    (ht : target p.actions c = none) : (commit S p).blocks c = S.blocks c := by
  have hle : ¬ S.next ≤ c := Nat.not_le.mpr hc
  simp only [commit, blocksAfter, hle, if_false, ht]
  cases hb : S.blocks c with
  | none => simp [hb]
  | some bl => simp [hb, retireStatus]

/-- The block a decomposition allocates for part `i`. -/
theorem decompose_copy_blocks (S : State) (b : Nat) (parts : List FrontierPart) (i : Nat)
    (hi : i < parts.length) :
    (commit S (decomposeP S b parts)).blocks (S.next + i) =
      some ⟨(parts.get ⟨i, hi⟩).sources, (parts.get ⟨i, hi⟩).children,
            provNew S (newBlockOf (parts.get ⟨i, hi⟩)),
            (parts.get ⟨i, hi⟩).copyOf, Status.active⟩ := by
  have hlen : (decomposeP S b parts).newBlocks.length = parts.length := by
    simp [decomposeP]
  have hi' : i < (decomposeP S b parts).newBlocks.length := by
    rw [hlen]; exact hi
  rw [blocks_new S (decomposeP S b parts) i hi']
  have hmap : (decomposeP S b parts).newBlocks[i]? = some (newBlockOf (parts.get ⟨i, hi⟩)) := by
    show (parts.map newBlockOf)[i]? = _
    exact map_newBlocks_getElem parts i hi
  rw [hmap]
  simp [newBlockOf]

/-- **Copy parts inherit reconciliation status.**  A part that names a frontier
member without declaring sources or children of its own drops exactly when that
member drops; a part that declares sources is additionally exposed to rewrites of
those sources.  The kernel refuses the second shape (`CopyWithSources`), and that
is the shape for which the law fails — the witness is `rc0` in
`AcpFormal/CalibrationReconcile.lean`, whose block 1 copies block 0 and also
declares message 0 as a source: `Invalid rc0 (Chg.msgsOnly rc0 [0]) 1` holds while
`Invalid rc0 (Chg.msgsOnly rc0 [0]) 0` does not. -/
theorem decompose_copy_invalid_iff (S : State) (b : Nat) (parts : List FrontierPart)
    (i : Nat) (hi : i < parts.length) (chg : Chg) {c : Nat}
    (hsrc : (parts.get ⟨i, hi⟩).sources = [])
    (hch : (parts.get ⟨i, hi⟩).children = [])
    (hcopy : (parts.get ⟨i, hi⟩).copyOf = some c) :
    Invalid (commit S (decomposeP S b parts)) chg (S.next + i)
      ↔ Invalid (commit S (decomposeP S b parts)) chg c := by
  have hbl := decompose_copy_blocks S b parts i hi
  refine invalid_copy_iff (chg := chg) (b := S.next + i) (c := c) hbl ?_ ?_ ?_ ?_
  · simpa using hsrc
  · simpa using hch
  · simpa using hcopy
  · rfl

end Acp

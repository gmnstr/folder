import AcpFormal.Decompose

/-!
# Reconciliation over copy edges (`copy_of`)

`Kernel::reconcile` walks a history rewrite and retires every block that no
longer has material to stand for: a block whose own sources changed, and any
block that depends on such a block through a consumption, child or copy edge.
The walk is a fixed point (`block_invalidated`), which for a finite block set is
the least set of blocks closed under those edges.

Retirement is **in place**, not deletion: an invalidated block becomes
`Status.invalidated`, a tombstone that keeps its identity, its provenance and the
epoch it was written in, and that epoch is what makes it unaddressable
afterwards.  So a reconciled state still maps every block that existed to a
block; only the status differs.

This file models exactly that relation and proves the closure laws that
`tests/formal_correspondence.rs` measures.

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
* "Missing dependency" (`!contains_key`) is a loader-only state, not a reachable
  one: invalidation retires a block in place, so nothing the kernel can reach
  removes a block, and the retirement-status check refuses a ledger that names a
  block it does not hold.  `Invalid` therefore has no "missing" arm: it invalidates
  a block only through its own material or through a dependency the state holds.
  For reachable states the two predicates coincide, and for a hand-edited state
  the model says nothing.
* The kernel seeds its invalidated set with the blocks that are already
  tombstones; `Invalid` does not, so the relation describes the first reconcile
  over a state with no tombstones (`NoTombstones`).  A second reconcile over a
  state that already holds tombstones is outside the model.
* The epoch, views and the rendered cache that `reconcile` also rewrites are not
  modelled: this file is about which blocks stop being addressable, not about
  what a caller can address afterwards.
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

/-! ## Copies are invalidated with what they copied -/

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

/-- The tombstone an invalidated block becomes: the same block, with the same
sources, children, copy edge and declared provenance, and only its status
changed.  The status is what stops it from rendering, being copied or being
consumed, so nothing but the status has to move. -/
def tombstone (bl : Block) : Block := { bl with status := .invalidated }

/-- `Tomb S' b`: in `S'`, block `b` exists and is a tombstone. -/
def Tomb (S' : State) (b : Nat) : Prop :=
  ∃ bl : Block, S'.blocks b = some bl ∧ bl.status = .invalidated

/-- A state with no tombstone in it yet.  `reconcile` seeds its invalidated set
with the blocks that are already tombstones, then closes it under the six rules.
`Invalid` has no such seed, so the locality theorems below describe the first
reconcile over a state that holds no tombstone; reconciling a state that already
holds one is outside the model. -/
def NoTombstones (S : State) : Prop := ∀ b bl, S.blocks b = some bl → bl.status ≠ .invalidated

/-- The state a reconciling kernel produces for a given invalidation decision:
`D b` marks the blocks `block_invalidated` reached, and each of them is retired
in place (its cover, if any, is cleared) rather than removed.  Which blocks `D`
should hold is the kernel's fixed point; here it is a parameter, so the
interesting content is `reconcileWith_spec` below — any decision that agrees with
the invalidation relation produces a state in which no surviving block depends on
an invalidated one. -/
def reconcileWith (S : State) (D : Nat → Bool) : State :=
  { hist := S.hist
    groupOf := S.groupOf
    acc := fun m =>
      { (S.acc m) with
        cover := match (S.acc m).cover with
                 | some c => if D c then none else some c
                 | none => none }
    blocks := fun b => if D b then (S.blocks b).map tombstone else S.blocks b
    next := S.next }

/-- The state a reconciling kernel produces.  Invalidated blocks are retired in
place as tombstones, so every block the pre-state held is still there, with its
identity, its sources, its children and its copy edges intact; surviving blocks
keep their status.  Retained and omitted messages are untouched; a surviving
coverage never names an invalidated block (the kernel clears such covers). -/
structure Reconciled (S S' : State) (chg : Chg) : Prop where
  hist : S'.hist = S.hist
  retain : ∀ m, (S'.acc m).retain = (S.acc m).retain
  tombs : ∀ b bl, S.blocks b = some bl → Invalid S chg b → S'.blocks b = some (tombstone bl)
  keeps : ∀ b, ¬ Invalid S chg b → S'.blocks b = S.blocks b
  tomb_only : ∀ b bl, S'.blocks b = some bl → bl.status = .invalidated →
    S.blocks b = some bl ∨ Invalid S chg b
  covers : ∀ m c, (S'.acc m).cover = some c → ¬ Invalid S chg c

/-- The kernel's accounting rule that `Reconciled` leaves out.  After clearing a cover whose block
is invalidated or missing the kernel **deletes** an entry that is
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

theorem reconciled_tombs {S S' : State} {chg : Chg} {b : Nat} {bl : Block}
    (h : Reconciled S S' chg) (hb : S.blocks b = some bl) (hi : Invalid S chg b) :
    S'.blocks b = some (tombstone bl) :=
  h.tombs b bl hb hi

theorem reconciled_keeps {S S' : State} {chg : Chg} {b : Nat} (h : Reconciled S S' chg)
    (hi : ¬ Invalid S chg b) : S'.blocks b = S.blocks b :=
  h.keeps b hi

/-- A block that was allocated and is not already a tombstone is a tombstone after
reconciliation exactly when the rewrite invalidated it.  Both directions are
constructive: the forward one uses `tomb_only`, the backward one `tombs`, so no
classical decidability of the invalidation relation is needed.  The hypothesis
`hlive` is what the pre-existing-tombstone case needs: a state may already hold
tombstones from an earlier reconcile, and those stay tombstones without the
rewrite having invalidated them again. -/
theorem reconciled_tomb_iff {S S' : State} {chg : Chg} {b : Nat} (h : Reconciled S S' chg)
    {bl : Block} (hb : S.blocks b = some bl) (hlive : bl.status ≠ .invalidated) :
    (Tomb S' b ↔ Invalid S chg b) := by
  constructor
  · rintro ⟨bl', hb', hs'⟩
    rcases h.tomb_only b bl' hb' hs' with hsame | hinv
    · have hbl : bl = bl' := by
        rw [hb] at hsame
        exact Option.some.inj hsame
      exact absurd (by rw [hbl]; exact hs') hlive
    · exact hinv
  · intro hi
    exact ⟨tombstone bl, h.tombs b bl hb hi, rfl⟩

/-- A block that is still active is not a tombstone. -/
theorem active_not_invalidated {bl : Block} (h : bl.status = .active) :
    bl.status ≠ .invalidated := by
  rw [h]
  intro hh
  cases hh

/-- **Reconciliation closure over `copy_of`.**  A copy and the block it copied are
both tombstones or both live: reconciliation never keeps a block whose material no
longer exists in the rewritten history. -/
theorem reconciled_copy_closure {S S' : State} {chg : Chg} {b c : Nat} {bl : Block}
    (h : Reconciled S S' chg) (hb : S.blocks b = some bl) (hsrc : bl.sources = [])
    (hch : bl.children = []) (hcopy : bl.copyOf = some c) (hst : bl.status = .active)
    {blc : Block} (hbc : S.blocks c = some blc) (hclive : blc.status ≠ .invalidated) :
    (Tomb S' b ↔ Tomb S' c) := by
  rw [reconciled_tomb_iff h hb (active_not_invalidated hst), reconciled_tomb_iff h hbc hclive]
  exact invalid_copy_iff hb hsrc hch hcopy hst

/-- The same all-or-nothing statement two copy generations deep: whatever happens
to the original block happens to the whole chain. -/
theorem reconciled_copy_chain {S S' : State} {chg : Chg} {b1 b2 b3 : Nat} {bl1 bl2 : Block}
    (h : Reconciled S S' chg)
    (h1 : S.blocks b1 = some bl1) (h1s : bl1.sources = []) (h1c : bl1.children = [])
    (h1co : bl1.copyOf = some b2) (h1st : bl1.status = .active)
    (h2 : S.blocks b2 = some bl2) (h2s : bl2.sources = []) (h2c : bl2.children = [])
    (h2co : bl2.copyOf = some b3) (h2st : bl2.status = .active)
    {bl3 : Block} (h3 : S.blocks b3 = some bl3) (h3live : bl3.status ≠ .invalidated) :
    (Tomb S' b1 ↔ Tomb S' b3) := by
  rw [reconciled_tomb_iff h h1 (active_not_invalidated h1st), reconciled_tomb_iff h h3 h3live]
  exact invalid_copy_gen2 h1 h1s h1c h1co h1st h2 h2s h2c h2co h2st

/-- **Arbitrary-length reconciliation closure over `copy_of`, one direction.**  If
the block at the foot of a copy chain is a tombstone, every block above it is one
too — for a chain of any length, with no shape hypothesis at all.  This is the
statement `reconciled_copy_chain` gives for two generations, generalised. -/
theorem reconciled_copy_tomb_chain {S S' : State} {chg : Chg} {b d : Nat} {bl bld : Block}
    (h : Reconciled S S' chg) (hc : CopyChain S b d)
    (hb : S.blocks b = some bl) (hd : S.blocks d = some bld)
    (hblive : bl.status ≠ .invalidated) (hdblive : bld.status ≠ .invalidated) :
    Tomb S' d → Tomb S' b := by
  intro hd'
  have hinv : Invalid S chg d := (reconciled_tomb_iff h hd hdblive).mp hd'
  exact (reconciled_tomb_iff h hb hblive).mpr (invalid_copy_chain hc hinv)

/-- **Arbitrary-length reconciliation closure over `copy_of`, both directions.**
Along a chain of pure active copies, reconciliation keeps a block exactly when it
keeps the block at the foot of the chain. -/
theorem reconciled_copy_chain_iff {S S' : State} {chg : Chg} {b d : Nat} {bl bld : Block}
    (h : Reconciled S S' chg) (hc : CopyChainP S b d)
    (hb : S.blocks b = some bl) (hd : S.blocks d = some bld)
    (hblive : bl.status ≠ .invalidated) (hdblive : bld.status ≠ .invalidated) :
    (Tomb S' b ↔ Tomb S' d) := by
  rw [reconciled_tomb_iff h hd hdblive, reconciled_tomb_iff h hb hblive]
  exact invalid_copy_chain_iff hc

/-- **A live consumed child has a valid parent.**  A block whose retirement names a
consumed parent is invalid whenever that parent is, so a *live* child proves the
parent valid — the tombstone is reachable from the child's own block record, and
the kernel's fixed point makes the two facts coincide.

This is the general form of what used to be stated as "the parent still exists":
with retirement in place, a parent that was invalidated still exists as a
tombstone, so existence alone no longer says anything.  The load-time guard that a
consumed child may not name a parent the state never held
(`State::validate_provenance` → `check_retirement_status`) is outside this model:
`Invalid` can only speak about blocks the pre-state holds. -/
theorem reconciled_consumed_parent_valid {S : State} {chg : Chg} {b : Nat} {bl : Block}
    (hb : S.blocks b = some bl) (h : ¬ Invalid S chg b) {p : Nat}
    (hst : bl.status = .consumed p) : ¬ Invalid S chg p :=
  fun hp => h (Invalid.consumed hb hst hp)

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

/-- Verbatim visibility is untouched by reconciliation: no tombstone renders, and
retention is carried over unchanged. -/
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

/-- **The reconciliation function satisfies its specification.**  Any tombstone
set that agrees with `Invalid` — in the kernel, the fixed point of
`block_invalidated` — yields the state the kernel actually builds: invalid
blocks are retired in place and lose their covers, everything else keeps its
block and its retention. -/
theorem reconcileWith_spec (S : State) (chg : Chg) (D : Nat → Bool)
    (hD : ∀ b, D b = true ↔ Invalid S chg b) :
    Reconciled S (reconcileWith S D) chg := by
  refine ⟨rfl, ?_, ?_, ?_, ?_, ?_⟩
  · intro m
    rfl
  · intro b bl hb h
    have hd : D b = true := (hD b).mpr h
    simp [reconcileWith, hd, hb]
  · intro b h
    have hd : ¬(D b = true) := fun hh => h ((hD b).mp hh)
    cases hdb : D b with
    | true => exact absurd hdb hd
    | false => simp [reconcileWith, hdb]
  · intro b bl hb hs
    cases hdb : D b with
    | true => exact Or.inr ((hD b).mp hdb)
    | false =>
      simp only [reconcileWith, hdb, if_false] at hb
      exact Or.inl hb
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

/-! ## Locality: a block is invalid exactly when its own material or its
dependencies are -/

/-- The two *own-material* arms of `invalid_iff`: the block's declared sources
changed identity, left the history, or their group changed shape.  No block
appears here — these are the reasons a block can be invalidated without any
dependency being invalidated. -/
def OwnChanged (S : State) (chg : Chg) (bl : Block) : Prop :=
  (∃ m, m ∈ bl.sources ∧
      (m ∈ chg.msgs ∨ m ∉ chg.live ∨ chg.groupOf m ≠ S.groupOf m)) ∨
    (∃ g m, m ∈ bl.sources ∧ S.groupOf m = some g ∧
      chg.live.filter (fun x => chg.groupOf x = some g) ≠
        bl.sources.filter (fun x => S.groupOf x = some g))

/-- `Depends S b c`: block `b` structurally names block `c` — the four edges the
kernel's `block_invalidated` follows.  The edge is directed: a retired block names
its consumer or its parts, so the retired block depends on them; the consumer does
not depend on the block it consumed.  A block's own retirement status therefore
never makes it invalid by itself, only the fate of the block it names does. -/
inductive Depends (S : State) : Nat → Nat → Prop where
  | child {b c : Nat} {bl : Block} (hb : S.blocks b = some bl) (hm : c ∈ bl.children) :
      Depends S b c
  | copied {b c : Nat} {bl : Block} (hb : S.blocks b = some bl) (h : bl.copyOf = some c) :
      Depends S b c
  | consumed {b p : Nat} {bl : Block} (hb : S.blocks b = some bl)
      (h : bl.status = .consumed p) : Depends S b p
  | decomposed {b p : Nat} {bl : Block} (hb : S.blocks b = some bl) {into : List Nat}
      (h : bl.status = .decomposed into) (hp : p ∈ into) : Depends S b p

/-- `DepsExist S`: every edge `Depends S b c` names a block the state holds.
This is **not** a consequence of allocation: `commit` accepts a proposal whose
`children`, `copyOf` target or part ids name blocks the state does not hold, as
long as the proposal stays inside the bounds its lemmas assume.  It is a
hypothesis about the states this file talks about, and it is the shape the kernel
accepts — `check_children`, `CopyOutsideFrontier` and the part-child rules all
refuse a proposal whose edges name a block that does not exist. -/
def DepsExist (S : State) : Prop := ∀ b c, Depends S b c → ∃ bl : Block, S.blocks c = some bl

/-- Invalidation travels down a dependency edge: if what a block names is
invalidated, the block is.  So validity travels up. -/
theorem invalid_of_depends {S : State} {chg : Chg} {b c : Nat}
    (hd : Depends S b c) (h : Invalid S chg c) : Invalid S chg b := by
  cases hd with
  | child hb hm => exact Invalid.child hb hm h
  | copied hb hc => exact Invalid.copied hb hc h
  | consumed hb hs => exact Invalid.consumed hb hs h
  | decomposed hb hs hp => exact Invalid.decomposed hb hs hp h

/-- **The locality law, one step.**  A block is invalid exactly when its own
material changed or one of the blocks it names is invalid.  Everything else in the
state is irrelevant: a rewrite of a block this one does not reach leaves it valid,
and no amount of unrelated churn can invalidate it. -/
theorem invalid_iff_own_or_dep {S : State} {chg : Chg} {b : Nat} {bl : Block}
    (hb : S.blocks b = some bl) :
    Invalid S chg b ↔ OwnChanged S chg bl ∨ ∃ c, Depends S b c ∧ Invalid S chg c := by
  constructor
  · intro h
    obtain ⟨bl', hb', hor⟩ := (invalid_iff S chg b).mp h
    have hbl : bl' = bl := by
      rw [hb] at hb'
      exact (Option.some.inj hb').symm
    subst hbl
    rcases hor with ⟨m, hm, hc⟩ | ⟨g, m, hm, hg, hshape⟩ | ⟨c, hm, hc⟩
      | ⟨c, hcopy, hc⟩ | ⟨p, hs, hp⟩ | ⟨into, hs, p, hp, hinv⟩
    · exact Or.inl (Or.inl ⟨m, hm, hc⟩)
    · exact Or.inl (Or.inr ⟨g, m, hm, hg, hshape⟩)
    · exact Or.inr ⟨c, Depends.child hb hm, hc⟩
    · exact Or.inr ⟨c, Depends.copied hb hcopy, hc⟩
    · exact Or.inr ⟨p, Depends.consumed hb hs, hp⟩
    · exact Or.inr ⟨p, Depends.decomposed hb hs hp, hinv⟩
  · rintro ((⟨m, hm, hc⟩ | ⟨g, m, hm, hg, hshape⟩) | ⟨c, hd, hc⟩)
    · exact Invalid.sources hb hm hc
    · exact Invalid.groupShape hb g hm hg hshape
    · exact invalid_of_depends hd hc

/-- The transitive closure of `Depends`: everything a block's validity depends on. -/
inductive Reaches (S : State) : Nat → Nat → Prop where
  | refl (b : Nat) : Reaches S b b
  | step {b c d : Nat} (h : Depends S b c) (h' : Reaches S c d) : Reaches S b d

/-- **The locality law, transitively.**  Invalidating anything in a block's
dependency cone invalidates the block. -/
theorem invalid_of_reaches {S : State} {chg : Chg} {b d : Nat} (hr : Reaches S b d) :
    Invalid S chg d → Invalid S chg b := by
  induction hr with
  | refl _ => exact id
  | step hd _ ih => exact fun hinv => invalid_of_depends hd (ih hinv)

/-- Contrapositive form: a valid block's whole dependency cone is valid.  Both
`Tomb` and validity are therefore *local* — they are decided by the block's own
material and by the cone it names, never by the rest of the state. -/
theorem reaches_valid {S : State} {chg : Chg} {b d : Nat} (h : ¬ Invalid S chg b)
    (hr : Reaches S b d) : ¬ Invalid S chg d :=
  fun hinv => h (invalid_of_reaches hr hinv)

/-- A block whose own material is unchanged and whose whole dependency cone is
valid is itself valid: the converse of `invalid_iff_own_or_dep`, stated so it can
be applied without unfolding the disjunction. -/
theorem valid_of_own_and_deps {S : State} {chg : Chg} {b : Nat} {bl : Block}
    (hb : S.blocks b = some bl) (hown : ¬ OwnChanged S chg bl)
    (hdeps : ∀ c, Depends S b c → ¬ Invalid S chg c) : ¬ Invalid S chg b :=
  fun h => by
    rcases (invalid_iff_own_or_dep hb).mp h with hc | ⟨c, hd, hinv⟩
    · exact hown hc
    · exact hdeps c hd hinv

/-- A block with no declared sources has no own material to change, whatever its
retirement status: it is only ever invalidated through its dependency cone. -/
theorem own_unchanged_of_no_sources {S : State} {chg : Chg} {bl : Block}
    (hnil : bl.sources = []) : ¬ OwnChanged S chg bl := by
  rintro (⟨m, hm, _⟩ | ⟨g, m, hm, _, _⟩)
  · rw [hnil] at hm
    exact absurd hm (by simp)
  · rw [hnil] at hm
    exact absurd hm (by simp)

/-- **The transitive statement.**  Every block in `b`'s dependency cone — `b`
itself and everything reachable from it — has unchanged own material.  This is the
"provenance unchanged" side of the locality claim; `Depends` is the model's own
finite closure over the four edges, so no separate finiteness hypothesis is
needed: the cone is whatever `Reaches` derives, and the proofs below induct on
that derivation. -/
def ConeUnchanged (S : State) (chg : Chg) (b : Nat) : Prop :=
  ∀ d, Reaches S b d → ∀ bl : Block, S.blocks d = some bl → ¬ OwnChanged S chg bl

/-- Extending the reach by one dependency keeps the cone unchanged. -/
theorem cone_unchanged_step {S : State} {chg : Chg} {b c : Nat}
    (hc : ConeUnchanged S chg b) (hd : Depends S b c) : ConeUnchanged S chg c :=
  fun d hr bl hbl => hc d (Reaches.step hd hr) bl hbl

/-- A block is valid, so every block in its cone has unchanged own material.  No
hypothesis beyond the block's validity: a changed source anywhere in the cone is
itself an `OwnChanged` invalidation, and invalidity travels back up the edge. -/
theorem cone_unchanged_of_not_invalid {S : State} {chg : Chg} {b : Nat}
    (h : ¬ Invalid S chg b) : ConeUnchanged S chg b :=
  fun _ hr _ hbl hown =>
    h (invalid_of_reaches hr ((invalid_iff_own_or_dep hbl).mpr (Or.inl hown)))

/-- **The transitive locality law.**  A block is valid exactly when every block in
its cone has unchanged own material.  The proof of this direction inducts on the
`Invalid` derivation — which is why nothing extra has to be assumed about the
state: the closure is finite by construction, and each step either fires on the
block's own material (contradicting the cone hypothesis at that block) or hands
the cone hypothesis to the sub-derivation. -/
theorem not_invalid_of_cone_unchanged {S : State} {chg : Chg} {b : Nat}
    (hc : ConeUnchanged S chg b) : ¬ Invalid S chg b := by
  suffices H : ∀ d : Nat, Invalid S chg d → ConeUnchanged S chg d → False from
    fun h => H b h hc
  intro d h
  induction h with
  | sources hb hm hchg =>
      intro hc
      exact hc _ (Reaches.refl _) _ hb (Or.inl ⟨_, hm, hchg⟩)
  | groupShape hb g hm hg hshape =>
      intro hc
      exact hc _ (Reaches.refl _) _ hb (Or.inr ⟨g, _, hm, hg, hshape⟩)
  | child hb hm h ih =>
      intro hc
      exact ih (cone_unchanged_step hc (Depends.child hb hm))
  | copied hb hcopy h ih =>
      intro hc
      exact ih (cone_unchanged_step hc (Depends.copied hb hcopy))
  | consumed hb hs h ih =>
      intro hc
      exact ih (cone_unchanged_step hc (Depends.consumed hb hs))
  | decomposed hb hs hp h ih =>
      intro hc
      exact ih (cone_unchanged_step hc (Depends.decomposed hb hs hp))

/-- Both directions together: validity *is* "the transitive cone is unchanged". -/
theorem cone_unchanged_iff_not_invalid {S : State} {chg : Chg} {b : Nat} :
    ConeUnchanged S chg b ↔ ¬ Invalid S chg b :=
  ⟨not_invalid_of_cone_unchanged, cone_unchanged_of_not_invalid⟩

/-- **Locality, stated over the reconciled state.**  For any block that was live
before the rewrite, the block survives reconciliation (no tombstone in `S'`)
exactly when its transitive provenance is unchanged.  Hypotheses: `Reconciled`
(the one-step specification of the kernel's fixed point) and pre-state liveness —
a block that was already a tombstone keeps its status whatever the rewrite says,
which is why that case is excluded rather than asserted. -/
theorem survives_iff_cone_unchanged {S S' : State} {chg : Chg} {b : Nat} {bl : Block}
    (h : Reconciled S S' chg) (hb : S.blocks b = some bl) (hlive : bl.status ≠ .invalidated) :
    ¬ Tomb S' b ↔ ConeUnchanged S chg b :=
  ⟨fun hnt => cone_unchanged_of_not_invalid
      (fun hi => hnt ((reconciled_tomb_iff h hb hlive).mpr hi)),
   fun hc hi => not_invalid_of_cone_unchanged hc ((reconciled_tomb_iff h hb hlive).mp hi)⟩

/-! ## The general locality law: the kernel's fixed point is seeded

`Invalid` is the closure of the six local rules **without** the seed the kernel
starts from: `Kernel::reconcile` begins with the blocks that are already
tombstones, so a state that has been reconciled once is not covered by
`NoTombstones`.  The relation below is the seeded closure, and the clean cone is
the hypothesis the law needs: it asks nothing about the whole state, only about
the blocks this block's validity reaches. -/

/-- **The kernel's invalidated set, seeded and closed.**  `rule` is one of the
six local rules firing; `seeded` is the block already being a tombstone, which is
where `Kernel::reconcile` starts its fixed point; `missing` is a dependency name
the state does not hold, which the kernel also treats as invalidating
(`!contains_key`); `dep` is the closure over the four dependency edges.  `Invalid`
is this relation restricted to states that hold no tombstone and no dangling
name. -/
inductive InvalidSeeded (S : State) (chg : Chg) : Nat → Prop where
  | rule {b : Nat} (h : Invalid S chg b) : InvalidSeeded S chg b
  | seeded {b : Nat} {bl : Block} (hb : S.blocks b = some bl)
      (h : bl.status = .invalidated) : InvalidSeeded S chg b
  | missing {b c : Nat} (hd : Depends S b c) (h : S.blocks c = none) :
      InvalidSeeded S chg b
  | dep {b c : Nat} (hd : Depends S b c) (h : InvalidSeeded S chg c) :
      InvalidSeeded S chg b

/-- **A clean cone.**  Every edge leaving the cone resolves to a block the state
holds, and every block in the cone has unchanged own material and is not already
a tombstone.  This is the hypothesis of the general law: it constrains the blocks
`b` depends on, not the state. -/
def ConeClean (S : State) (chg : Chg) (b : Nat) : Prop :=
  (∀ b' : Nat, Reaches S b b' → ∀ c : Nat, Depends S b' c → S.blocks c ≠ none) ∧
  (∀ d : Nat, Reaches S b d → ∀ bl : Block, S.blocks d = some bl →
    bl.status ≠ .invalidated ∧ ¬ OwnChanged S chg bl)

/-- A clean cone stays clean one edge further out. -/
theorem cone_clean_step {S : State} {chg : Chg} {b c : Nat}
    (hc : ConeClean S chg b) (hd : Depends S b c) : ConeClean S chg c :=
  ⟨fun b' hr c' hd' => hc.1 b' (Reaches.step hd hr) c' hd',
   fun d hr bl hbl => hc.2 d (Reaches.step hd hr) bl hbl⟩

/-- Seeded invalidity travels up a dependency path. -/
theorem invalidSeeded_of_reaches {S : State} {chg : Chg} {b d : Nat}
    (hr : Reaches S b d) (h : InvalidSeeded S chg d) : InvalidSeeded S chg b := by
  induction hr with
  | refl _ => exact h
  | step hd _ ih => exact InvalidSeeded.dep hd (ih h)

/-- A block that survives the seeded closure has a clean cone. -/
theorem cone_clean_of_not_invalidSeeded {S : State} {chg : Chg} {b : Nat}
    (h : ¬ InvalidSeeded S chg b) : ConeClean S chg b := by
  constructor
  · intro b' hr c hd hnone
    exact h (invalidSeeded_of_reaches hr (InvalidSeeded.missing hd hnone))
  · intro d hr bl hbl
    constructor
    · intro hs
      exact h (invalidSeeded_of_reaches hr (InvalidSeeded.seeded hbl hs))
    · intro hown
      exact h (invalidSeeded_of_reaches hr
        (InvalidSeeded.rule ((invalid_iff_own_or_dep hbl).mpr (Or.inl hown))))

/-- A clean cone excludes every way into the seeded closure. -/
theorem not_invalidSeeded_of_cone_clean {S : State} {chg : Chg} {b : Nat}
    (hc : ConeClean S chg b) : ¬ InvalidSeeded S chg b := by
  suffices H : ∀ e : Nat, InvalidSeeded S chg e → ConeClean S chg e → False from
    fun h => H b h hc
  intro e h
  induction h with
  | rule hl =>
      intro hc
      exact (not_invalid_of_cone_unchanged
        (fun d hr bl hbl hown => (hc.2 d hr bl hbl).2 hown)) hl
  | seeded hb hs =>
      intro hc
      exact (hc.2 _ (Reaches.refl _) _ hb).1 hs
  | missing hd hnone =>
      intro hc
      exact (hc.1 _ (Reaches.refl _) _ hd) hnone
  | dep hd _ ih =>
      intro hc
      exact ih (cone_clean_step hc hd)

/-- **The general locality law**, stated over the kernel's own seeded fixed
point: a block is invalidated exactly when its cone is not clean.  No hypothesis
about tombstones elsewhere in the state, and no first-reconcile restriction. -/
theorem cone_clean_iff_not_invalidSeeded {S : State} {chg : Chg} {b : Nat} :
    ConeClean S chg b ↔ ¬ InvalidSeeded S chg b :=
  ⟨not_invalidSeeded_of_cone_clean, cone_clean_of_not_invalidSeeded⟩

/-- On a state that holds no tombstone and no dangling name the seed and the
missing-dependency rule never fire, so the general law is the plain one: this is
why `NoTombstones` together with `DepsExist` makes the two relations agree. -/
theorem invalidSeeded_iff_invalid_of_no_tombstones {S : State} {chg : Chg} {b : Nat}
    (hnt : NoTombstones S) (hde : DepsExist S) :
    InvalidSeeded S chg b ↔ Invalid S chg b := by
  constructor
  · intro h
    induction h with
    | rule hl => exact hl
    | seeded hb hs => exact absurd hs (hnt _ _ hb)
    | missing hd hnone =>
        have hex := hde _ _ hd
        rw [hnone] at hex
        simp at hex
    | dep hd _ ih => exact invalid_of_depends hd ih
  · exact InvalidSeeded.rule

/-- …and the clean cone is the unchanged cone there. -/
theorem cone_clean_iff_cone_unchanged_of_no_tombstones {S : State} {chg : Chg} {b : Nat}
    (hnt : NoTombstones S) (hde : DepsExist S) :
    ConeClean S chg b ↔ ConeUnchanged S chg b := by
  constructor
  · intro hc d hr bl hbl
    exact (hc.2 d hr bl hbl).2
  · intro hc
    constructor
    · intro b' hr c hd hnone
      have hex := hde _ _ hd
      rw [hnone] at hex
      simp at hex
    · intro d hr bl hbl
      exact ⟨fun hs => hnt _ _ hbl hs, hc d hr bl hbl⟩

/-- **What a seeded reconcile produces.**  Every block the seeded closure marks is
a tombstone afterwards; every block it does not mark is untouched.  `reconcileWith`
produces such a state for any decidable set that agrees with `InvalidSeeded`. -/
structure ReconciledSeeded (S S' : State) (chg : Chg) : Prop where
  hist : S'.hist = S.hist
  retain : ∀ m, (S'.acc m).retain = (S.acc m).retain
  tombs : ∀ b bl, S.blocks b = some bl → InvalidSeeded S chg b →
    ∃ bl' : Block, S'.blocks b = some bl' ∧ bl'.status = .invalidated
  keeps : ∀ b, ¬ InvalidSeeded S chg b → S'.blocks b = S.blocks b
  tomb_only : ∀ b bl', S'.blocks b = some bl' → bl'.status = .invalidated →
    InvalidSeeded S chg b

theorem reconciledSeeded_of_reconcileWith (S : State) (chg : Chg) (D : Nat → Bool)
    (hD : ∀ b, D b = true ↔ InvalidSeeded S chg b) :
    ReconciledSeeded S (reconcileWith S D) chg where
  hist := rfl
  retain := fun _ => rfl
  tombs := by
    intro b bl hb hi
    have hd : D b = true := (hD b).mpr hi
    exact ⟨tombstone bl, by simp [reconcileWith, hd, hb], rfl⟩
  keeps := by
    intro b hi
    have hd : D b ≠ true := fun hh => hi ((hD b).mp hh)
    cases hdb : D b with
    | true => exact absurd hdb hd
    | false => simp [reconcileWith, hdb]
  tomb_only := by
    intro b bl' hb' hs'
    cases hdb : D b with
    | true => exact (hD b).mp hdb
    | false =>
      exact InvalidSeeded.seeded (by simpa [reconcileWith, hdb] using hb') hs'

/-- A tombstone in the reconciled state is exactly a block the seeded closure
marks. -/
theorem reconciledSeeded_tomb_iff {S S' : State} {chg : Chg} {b : Nat} {bl : Block}
    (h : ReconciledSeeded S S' chg) (hb : S.blocks b = some bl) :
    Tomb S' b ↔ InvalidSeeded S chg b := by
  constructor
  · rintro ⟨bl', hb', hs'⟩
    exact h.tomb_only b bl' hb' hs'
  · intro hi
    exact h.tombs b bl hb hi

/-- **The locality law over a seeded reconcile**, with no first-reconcile
restriction: the block survives exactly when the blocks it reaches are clean. -/
theorem survives_iff_cone_clean {S S' : State} {chg : Chg} {b : Nat} {bl : Block}
    (h : ReconciledSeeded S S' chg) (hb : S.blocks b = some bl) :
    ¬ Tomb S' b ↔ ConeClean S chg b := by
  rw [reconciledSeeded_tomb_iff h hb, cone_clean_iff_not_invalidSeeded]

/-- The `Invalid`-level corollary: on a state that holds no tombstone and no
dangling name, survival of a seeded reconcile is the unchanged cone.  Both
hypotheses are about the states this law is claimed for, not about every state
`commit` accepts. -/
theorem survives_iff_cone_unchanged_closed {S S' : State} {chg : Chg} {b : Nat} {bl : Block}
    (h : ReconciledSeeded S S' chg) (hnt : NoTombstones S) (hde : DepsExist S)
    (hb : S.blocks b = some bl) : ¬ Tomb S' b ↔ ConeUnchanged S chg b := by
  rw [survives_iff_cone_clean h hb,
    cone_clean_iff_cone_unchanged_of_no_tombstones hnt hde]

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
member without declaring sources or children of its own is invalidated exactly when that
member is; a part that declares sources is additionally exposed to rewrites of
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

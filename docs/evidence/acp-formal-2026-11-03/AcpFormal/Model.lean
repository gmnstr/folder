/-!
# Descriptive model of the folder-core kernel

**Calibration target:** the snapshot hashed in `REPORT.md` §*Executed Rust correspondence*
(`src/kernel.rs` sha256 `f7d83d71e8a413667fb9549f79a9a36b8760fb779576c0341807a5f1f1cf4006`, the
tree reviewed as commit `410f339`). The earlier pin
`a9814799ee5c302bf6725aade7b5577eec46e96b` (`feat/kernel-reversible-lifecycle`) is the **v1
historical baseline** — it has no `copy_of` and no frontier decomposition, so it cannot be the
target of anything below.

This file models what the kernel *does*, not what the contract says it should do.
Each definition names the Rust function it abstracts.

Modelled:
* accounting entries (`Accounted`) and disposition shapes (`Disposition`);
* block lifecycle status and immutable provenance;
* the accounting step of `accept` (`account_entry`, `remap_cover`, `retired_targets`);
* block status transitions and insertion (`apply_action`, `insert_blocks`);
* the model-visible projection (`render` / `RenderWalk::push` / `render_plan`).

Deliberately not modelled (so no theorem here says anything about them):
* views, `MsgRef`/`BlockRef`, epochs, revisions, store/incarnation fences;
* `prepare`/`accept` validation beyond the two coverage predicates in
  `AcpFormal.Calibration` — the transition `commit` below is the *effect* of an
  accepted proposal, applied to any proposal;
* history appends, rewrites and `reconcile`; restore and refold (they change no
  accounting and no provenance);
* summary text, tiers, durability and recovery.

Simplification: a block stores its transitive provenance `prov` at creation. This is
sound for the kernel because `sources` and `children` never change after insertion
(refold keeps both; see `apply_action`), so `P(b)` is fixed for the block's lifetime.
-/

namespace Acp

abbrev Msg := Nat
-- block ids are plain `Nat` (an abbrev hides them from `omega`)

/-- `Accounted` (kernel.rs). -/
structure Acc where
  retain : Bool
  cover  : Option Nat
  omitted : Bool
  deriving DecidableEq, Repr

inductive Status where
  | active
  | unfolded
  /-- `Retirement::Consumed`: retired because a new block consumed this one. -/
  | consumed (parent : Nat)
  /-- `Retirement::Decomposed { into }`: retired by a caller-directed decomposition; the
  retired block names the parts that replaced it. The kernel treats this as the same
  two-ended edge as consumption — the retired block is invalidated when any part is. -/
  | decomposed (into : List Nat)
  /-- `Retirement::Invalidated`: a rewrite invalidated this block and the kernel
  retired it in place instead of deleting it. The tombstone keeps the block's
  identity and provenance, so names that point at it stay resolvable, and it can
  never be rendered, copied or consumed again. -/
  | invalidated
  deriving DecidableEq, Repr

structure Block where
  sources  : List Msg
  children : List Nat
  /-- transitive provenance `P(b) = sources ∪ ⋃ P(children)`, fixed at creation -/
  prov     : List Msg
  /-- durable copy edge (kernel v2 `copy_of`): the member block this block was copied from;
  recovery, exclusion and reconciliation traverse it in addition to `children` -/
  copyOf   : Option Nat := none
  status   : Status
  deriving DecidableEq, Repr

structure State where
  /-- bound history in order-token order; no appends are modelled -/
  hist   : List Msg
  /-- the group each message belongs to (`ViewItem.group`); used by the reconciliation
  group-shape rule, which compares a block's declared group membership against the
  rewired history's membership for the same group -/
  groupOf : Msg → Option Nat
  acc    : Msg → Acc
  blocks : Nat → Option Block
  /-- `next_block` -/
  next   : Nat

/-- `Disposition`: `carry`, or an explicit statement whose cover is an index into the
proposal's *new* blocks (the Rust constructors take `block: usize`). -/
inductive Disp where
  | carry
  | set (retain : Bool) (cover : Option Nat) (omitted : Bool)
  deriving DecidableEq, Repr

namespace Disp
def retain : Disp := .set true none false
def cover (i : Nat) : Disp := .set false (some i) false
def pinned (i : Nat) : Disp := .set true (some i) false
def omitted : Disp := .set false none true
end Disp

structure NewBlock where
  sources  : List Msg
  children : List Nat
  /-- kernel v2 `copy_of`: this fresh block copies the provenance of the named member block
  verbatim instead of re-consuming that member's children -/
  copyOf   : Option Nat := none
  deriving DecidableEq, Repr

/-- One part of a v2 frontier decomposition: a fresh block. `copyOf = some c` copies
`P(c)` verbatim; a part is never built by re-consuming `c`'s children, so nested
provenance is inherited through the copy edge and never re-derivable a second time.

`children` names blocks the part **consumes** (`BlockAction::Retire`). Their provenance
joins the new block's `P`, and their current coverage is carried to the new block by the
ordinary carry rule: a message that carried with its cover pointing at a consumed child is
claimed by the consuming part (`claim`'s `consumed` path in `src/kernel.rs:1855-1910`). A
part may therefore be claimed with an empty `C(b) ∩ P(part)`. -/
structure FrontierPart where
  sources : List Msg := []
  copyOf  : Option Nat := none
  children : List Nat := []
  deriving DecidableEq, Repr

instance : Inhabited FrontierPart := ⟨{}⟩

/-- The block actions that move coverage: unfold, retirement of a consumed child, and the
retirement performed by a caller-directed decomposition (`BlockAction::Unfold`,
`BlockAction::Retire`, `BlockAction::Decompose`). -/
inductive Action where
  | unfold (b : Nat)
  | consume (b : Nat) (parent : Nat)
  /-- `BlockAction::Decompose`: `b` is retired and replaced by `n` fresh parts. The kernel
  records `Retirement::Decomposed { into }`; with `n = 0` it records `Unfold` instead. -/
  | split (b : Nat) (n : Nat)
  deriving DecidableEq, Repr

structure Proposal where
  newBlocks : List NewBlock
  actions   : List Action
  disp      : Msg → Disp

/-- `retired_targets`: `some none` = unfolded, `some (some i)` = consumed by new block `i`. -/
def target : List Action → Nat → Option (Option Nat)
  | [], _ => none
  | .unfold c :: as, b => if c = b then some none else target as b
  | .consume c i :: as, b => if c = b then some (some i) else target as b
  | .split c _ :: as, b => if c = b then some none else target as b

/-- How many parts the decomposition of `b` created, if the proposal decomposes `b`. -/
def partsOf : List Action → Nat → Option Nat
  | [], _ => none
  | .split c n :: as, b => if c = b then some n else partsOf as b
  | _ :: as, b => partsOf as b

/-- `remap_cover`. -/
def remap (next : Nat) (acts : List Action) (e : Acc) : Acc :=
  match e.cover with
  | none => e
  | some c =>
    match target acts c with
    | none => e
    | some none => { e with cover := none, retain := if !e.retain && !e.omitted then true else e.retain }
    | some (some i) => { e with cover := some (next + i) }

def State.prov (S : State) (b : Nat) : List Msg :=
  match S.blocks b with
  | some bl => bl.prov
  | none => []

/-- Transitive provenance of a new block: declared sources, the provenance of its `copy_of`
member (if any) inherited verbatim, and the provenance of consumed children. A copy adds no
edge into the member's children: `P(copy) = P(member) ∪ sources`. -/
def provNew (S : State) (nb : NewBlock) : List Msg :=
  nb.sources ++ (match nb.copyOf with | some c => S.prov c | none => []) ++
    nb.children.flatMap S.prov

/-- Provenance a frontier part would carry: its declared sources, the member's `P` when it
copies, and the `P` of the children it consumes — the same three terms as `provNew`. -/
def partProv (S : State) (pt : FrontierPart) : List Msg :=
  pt.sources ++ (match pt.copyOf with | some c => S.prov c | none => []) ++
    pt.children.flatMap S.prov

/-- `account_entry`: explicit entries are taken as stated, carried ones keep the accepted
entry, and both pass through `remap_cover`. -/
def entry (S : State) (p : Proposal) (m : Msg) : Acc :=
  match p.disp m with
  | .carry => remap S.next p.actions (S.acc m)
  | .set r c o => remap S.next p.actions ⟨r, c.map (S.next + ·), o⟩

/-- `BlockAction::Unfold` / `BlockAction::Retire` / `BlockAction::Decompose` applied to a
block's status. An empty decomposition is recorded as an unfold, matching the kernel's plan
branch, which pushes `BlockAction::Unfold` when `parts` is empty. -/
def retireStatus (next : Nat) (parts : Option Nat) : Option (Option Nat) → Status → Status
  | none, s => s
  | some none, _ =>
    match parts with
    | some n => if n = 0 then .unfolded else .decomposed ((List.range n).map (next + ·))
    | none => .unfolded
  | some (some i), _ => .consumed (next + i)

/-- `apply_actions` then `insert_blocks`. -/
def blocksAfter (S : State) (p : Proposal) (b : Nat) : Option Block :=
  if S.next ≤ b then
    (p.newBlocks[b - S.next]?).map fun nb =>
      ⟨nb.sources, nb.children, provNew S nb, nb.copyOf, .active⟩
  else
    (S.blocks b).map fun bl =>
      { bl with status := retireStatus S.next (partsOf p.actions b) (target p.actions b) bl.status }

/-- The effect of an accepted proposal on accounting and blocks (`publish`). -/
def commit (S : State) (p : Proposal) : State :=
  { hist := S.hist, groupOf := S.groupOf, acc := entry S p, blocks := blocksAfter S p,
    next := S.next + p.newBlocks.length }

/-! ## Projection -/

inductive Item where
  | msg (m : Msg)
  | sum (b : Nat)
  deriving DecidableEq, Repr

def covers (S : State) (b : Nat) (m : Msg) : Bool := (S.acc m).cover == some b

/-- `render_plan`: a block renders at its earliest covered bound message. -/
def anchor (S : State) (b : Nat) : Option Msg := S.hist.find? (covers S b)

/-- `RenderWalk::push`: a retained message renders verbatim; a covered message emits
its block's summary if it is the block's anchor. Both can happen for one message. -/
def msgPart (S : State) (m : Msg) : List Item :=
  if (S.acc m).retain then [.msg m] else []

def sumPart (S : State) (m : Msg) : List Item :=
  match (S.acc m).cover with
  | some b => if anchor S b = some m then [.sum b] else []
  | none => []

def renderOne (S : State) (m : Msg) : List Item := msgPart S m ++ sumPart S m

def render (S : State) : List Item := S.hist.flatMap (renderOne S)

/-- Verbatim visibility `V(S)`. -/
def Visible (S : State) (m : Msg) : Prop := m ∈ S.hist ∧ (S.acc m).retain = true

/-- A block's summary is in the projection (`C_S(b) ≠ ∅` over bound messages). -/
def Rendered (S : State) (b : Nat) : Prop := ∃ m ∈ S.hist, (S.acc m).cover = some b

end Acp

/-!
# Descriptive model of the ACP-Rust kernel (`feat/kernel-reversible-lifecycle` @ `a981479`)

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
  | consumed (parent : Nat)
  deriving DecidableEq, Repr

structure Block where
  sources  : List Msg
  children : List Nat
  /-- transitive provenance `P(b) = sources ∪ ⋃ P(children)`, fixed at creation -/
  prov     : List Msg
  status   : Status
  deriving DecidableEq, Repr

structure State where
  /-- bound history in order-token order; no appends are modelled -/
  hist   : List Msg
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
  deriving DecidableEq, Repr

/-- The two block actions that move coverage: unfold, and retirement of a consumed
child (`BlockAction::Unfold`, `BlockAction::Retire`). -/
inductive Action where
  | unfold (b : Nat)
  | consume (b : Nat) (parent : Nat)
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

def provNew (S : State) (nb : NewBlock) : List Msg :=
  nb.sources ++ nb.children.flatMap S.prov

/-- `account_entry`: explicit entries are taken as stated, carried ones keep the accepted
entry, and both pass through `remap_cover`. -/
def entry (S : State) (p : Proposal) (m : Msg) : Acc :=
  match p.disp m with
  | .carry => remap S.next p.actions (S.acc m)
  | .set r c o => remap S.next p.actions ⟨r, c.map (S.next + ·), o⟩

def retireStatus (next : Nat) : Option (Option Nat) → Status → Status
  | none, s => s
  | some none, _ => .unfolded
  | some (some i), _ => .consumed (next + i)

/-- `apply_actions` then `insert_blocks`. -/
def blocksAfter (S : State) (p : Proposal) (b : Nat) : Option Block :=
  if S.next ≤ b then
    (p.newBlocks[b - S.next]?).map fun nb => ⟨nb.sources, nb.children, provNew S nb, .active⟩
  else
    (S.blocks b).map fun bl => { bl with status := retireStatus S.next (target p.actions b) bl.status }

/-- The effect of an accepted proposal on accounting and blocks (`publish`). -/
def commit (S : State) (p : Proposal) : State :=
  { hist := S.hist, acc := entry S p, blocks := blocksAfter S p, next := S.next + p.newBlocks.length }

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

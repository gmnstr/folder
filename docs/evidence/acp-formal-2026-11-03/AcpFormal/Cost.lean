/-
  Cost of a commit, as the model can actually count it.

  This file answers a narrow question and refuses a wider one. The narrow question is: what does a
  commit *allocate* and *write*, in counts that follow from the definitions of `commit`,
  `decomposeP` and `decomposeAllP`? The wider question — how long it takes — is not answered here
  and cannot be answered from this model: there is no clock, no summary string, no tier lattice and
  no store in `Model.lean`, so any number claiming to be time would be a guess dressed as a
  theorem. The counts below are therefore called `Work`, not "time", and every theorem about them
  is a statement about the transition function, not about a running kernel.

  Correspondence: the kernel side of this is probe D7
  (`cost_is_one_commit_and_one_block_per_part` in `rust-probes/probes_decompose.rs`), which measures
  exactly these three things on a committed decomposition — the ids issued, that they are dense,
  and that no block exists which the parts did not declare — and explicitly does not measure
  wall-clock time.
-/
import AcpFormal.Decompose
import AcpFormal.Family
import AcpFormal.Calibration

namespace Acp

/-- Abstract cost of one commit: how many block ids it issues, how many block-status writes its
action list performs, and how many message covers the decomposition rewrites. -/
structure Work where
  /-- Fresh block ids issued by this commit. -/
  ids : Nat
  /-- Block-status writes: every action addresses exactly one existing block. -/
  statusWrites : Nat
  /-- Messages the decomposition's redistribution hands to a part (see `coverRewrites`). -/
  coverRewrites : Nat
  deriving Repr, DecidableEq

/-- Fresh block ids a proposal issues. -/
def idsIssued (p : Proposal) : Nat := p.newBlocks.length

/-- Block-status writes a proposal performs: one per action. -/
def statusWrites (p : Proposal) : Nat := p.actions.length

/-- Messages the decomposition **redistributes**: the messages the replaced block covers that some
part claims by provenance, i.e. exactly the messages the `redistribute` map of `prepare`
(`src/kernel.rs:1482`) assigns. Each of them gets a new cover.

This is *not* the total number of cover rewrites a commit performs, and the count is therefore a
lower bound rather than an exact figure. A message that is **carried** and whose current cover is
a block the same plan consumes also gets a new cover — in the kernel through
`Fate::Parent(by)` (`src/kernel.rs:1213-1247`), in the model through `remap` on
`target … (.consume c i) = some (some i)` (`AcpFormal/Model.lean:130-134, 143-150`) — yet
`owner` is `none` for such a message, so it is not counted here. That family only exists when a
part consumes a child (`AcpFormal/Family.lean`); for a childless plan the two counts agree. The
total, all three families counted once per message, is `coverMoves` below, and
`coverRewrites_le_coverMoves` proves this def is a lower bound on it. -/
def coverRewrites (S : State) (b : Nat) (parts : List FrontierPart) : Nat :=
  (S.hist.filter (fun m => (owner S b parts m).isSome)).length

/-- The cost of committing `p` as a decomposition of `b`. -/
def work (S : State) (b : Nat) (parts : List FrontierPart) (p : Proposal) : Work :=
  { ids := idsIssued p, statusWrites := statusWrites p, coverRewrites := coverRewrites S b parts }

/-! ### Allocation: one id per part, independent of coverage size -/

theorem idsIssued_decomposeP (S : State) (b : Nat) (parts : List FrontierPart) :
    idsIssued (decomposeP S b parts) = parts.length := by
  simp [idsIssued, decomposeP]

theorem idsIssued_decomposeAllP (S : State) (b : Nat) (parts : List FrontierPart) :
    idsIssued (decomposeAllP S b parts) = parts.length := by
  simp [idsIssued, decomposeAllP]

/-- A copy part and a fold part cost the same id. The model cannot spend a second id on a part, and
cannot spend fewer than one: `newBlocks` is `parts.map newBlockOf`. -/
theorem idsIssued_decomposeP_eq_of_length {S : State} {b : Nat} {parts parts' : List FrontierPart}
    (h : parts.length = parts'.length) :
    idsIssued (decomposeP S b parts) = idsIssued (decomposeP S b parts') := by
  rw [idsIssued_decomposeP, idsIssued_decomposeP, h]

/-- Allocation does not depend on the history: the same plan over two different states issues the
same number of ids. Nothing in the model allocates per message. -/
theorem decomposeP_alloc_independent (S S' : State) (b : Nat) (parts : List FrontierPart) :
    idsIssued (decomposeP S b parts) = idsIssued (decomposeP S' b parts) := rfl

/-- An unfold issues no ids. -/
theorem idsIssued_unfoldP (b : Nat) : idsIssued (unfoldP b) = 0 := rfl

/-- A decomposition with no parts issues no ids, matching the kernel's plan branch, which records an
ordinary retirement for an empty part list. -/
theorem idsIssued_decomposeP_nil (S : State) (b : Nat) :
    idsIssued (decomposeP S b []) = 0 := by
  simp [idsIssued_decomposeP]

/-! ### Status writes: one for the replaced block plus one per consumed child -/

theorem statusWrites_decomposeP (S : State) (b : Nat) (parts : List FrontierPart) :
    statusWrites (decomposeP S b parts) = 1 := rfl

theorem statusWrites_unfoldP (b : Nat) : statusWrites (unfoldP b) = 1 := rfl

theorem statusWrites_decomposeAllP (S : State) (b : Nat) (parts : List FrontierPart) :
    statusWrites (decomposeAllP S b parts) = (consumeActs parts).length + 1 := by
  simp [statusWrites, decomposeAllP, decomposeActs, Nat.add_comm]

/-- Consuming children costs one status write per child — no more than the number of children any
part declares, and nothing per message. -/
theorem consumeActsFrom_length (parts : List FrontierPart) :
    ∀ i : Nat, (consumeActsFrom i parts).length = (parts.flatMap (fun pt => pt.children)).length := by
  induction parts with
  | nil => intro i; simp [consumeActsFrom]
  | cons pt rest ih =>
    intro i
    simp only [consumeActsFrom, List.flatMap_cons, List.length_append, List.length_map]
    rw [ih (i + 1)]

theorem consumeActs_length (parts : List FrontierPart) :
    (consumeActs parts).length = (parts.flatMap (fun pt => pt.children)).length :=
  consumeActsFrom_length parts 0

theorem consumeActs_length_le (parts : List FrontierPart) :
    (consumeActs parts).length ≤ (parts.flatMap (fun pt => pt.children)).length :=
  Nat.le_of_eq (consumeActs_length parts)

/-! ### Cover rewrites are bounded by the history -/

theorem coverRewrites_le_hist (S : State) (b : Nat) (parts : List FrontierPart) :
    coverRewrites S b parts ≤ S.hist.length := by
  simp only [coverRewrites]
  exact List.length_filter_le _ _

/-- A list filtered by the constant-`false` predicate has no elements. Proved by structural
recursion so that `coverRewrites_nil` below does not pull in `Classical.choice` through the
classical `List.filter` simp lemmas. -/
theorem filter_false_length (l : List Msg) : (l.filter (fun _ => false)).length = 0 := by
  induction l with
  | nil => rfl
  | cons h t ih => simp [List.filter, ih]

/-- No part claims any message, so nothing is redistributed and no cover is rewritten. -/
theorem coverRewrites_nil (S : State) (b : Nat) : coverRewrites S b [] = 0 := by
  have h : ∀ m, (owner S b [] m).isSome = false := by
    intro m
    simp [owner, ownerFrom]
  unfold coverRewrites
  rw [List.filter_congr (fun m _ => h m)]
  exact filter_false_length S.hist

/-! ### The three numbers together -/

theorem work_decomposeP (S : State) (b : Nat) (parts : List FrontierPart) :
    work S b parts (decomposeP S b parts)
      = { ids := parts.length, statusWrites := 1, coverRewrites := coverRewrites S b parts } := by
  simp [work, idsIssued_decomposeP, statusWrites_decomposeP]

theorem work_decomposeAllP (S : State) (b : Nat) (parts : List FrontierPart) :
    work S b parts (decomposeAllP S b parts)
      = { ids := parts.length
          statusWrites := (consumeActs parts).length + 1
          coverRewrites := coverRewrites S b parts } := by
  simp [work, idsIssued_decomposeAllP, statusWrites_decomposeAllP]

/-- A single-part decomposition: one id, one status write for the replaced block, one per consumed
child, and the same cover rewrites whether the part copies or folds. -/
theorem work_single_part (S : State) (b : Nat) (pt : FrontierPart) :
    work S b [pt] (decomposeAllP S b [pt])
      = { ids := 1, statusWrites := pt.children.length + 1
          coverRewrites := coverRewrites S b [pt] } := by
  rw [work_decomposeAllP]
  simp [consumeActs_length]

/-! ### Covers actually rewritten: all three families

`coverRewrites` counts one family of cover writes — the messages the redistribution assigns to a
part. A decomposition commit rebinds covers from two further families, so that count is a lower
bound rather than the total (finding F5):

1. **redistribution** — the message is covered by the replaced block and some part takes it over
   (`plan.redistribute` built in `prepare`, `src/kernel.rs:1482`);
2. **withdrawal** — the message is covered by the replaced block and no part takes it over, so the
   split has no target for it and `remap` withdraws the cover (`Fate::Split` without a
   `redistribute` entry, `src/kernel.rs:1213-1247`);
3. **consumed parent** — the message is carried and its current cover is a block this commit
   consumes, so its cover moves to the consuming part's block (`Fate::Parent(by)`, same range; in
   the model `remap` on `target … (.consume c i) = some (some i)`, `AcpFormal/Model.lean:130-134,
   143-150`).

`movedCover` is the union of the three, computed from the same `owner` and `target` functions the
commit itself uses, and `coverMoves` counts it once per history message: the three families are
decided by a single `match` per message, so no message can be counted twice, and the count is
therefore bounded by `S.hist.length`. -/

/-- A filtered list is never longer than the list it came from. -/
theorem length_filter_le (p : Msg → Bool) : ∀ l : List Msg, (l.filter p).length ≤ l.length
  | [] => Nat.zero_le 0
  | x :: xs => by
      have ih : (xs.filter p).length ≤ xs.length := length_filter_le p xs
      by_cases hx : p x = true
      · have hl : (x :: xs).filter p = x :: xs.filter p := by simp [List.filter, hx]
        rw [hl]
        exact Nat.succ_le_succ ih
      · have hl : (x :: xs).filter p = xs.filter p := by simp [List.filter, hx]
        rw [hl]
        exact Nat.le_succ_of_le ih

/-- If `f` implies `g` pointwise then filtering by `f` keeps no more entries than filtering by
`g`. -/
theorem length_filter_le_of_imp (f g : Msg → Bool) (h : ∀ m, f m = true → g m = true) :
    ∀ l : List Msg, (l.filter f).length ≤ (l.filter g).length
  | [] => Nat.zero_le 0
  | x :: xs => by
      have ih : (xs.filter f).length ≤ (xs.filter g).length := length_filter_le_of_imp f g h xs
      by_cases hfx : f x = true
      · have hgx : g x = true := h x hfx
        have hl : (x :: xs).filter f = x :: xs.filter f := by simp [List.filter, hfx]
        have hr : (x :: xs).filter g = x :: xs.filter g := by simp [List.filter, hgx]
        rw [hl, hr]
        exact Nat.succ_le_succ ih
      · have hl : (x :: xs).filter f = xs.filter f := by simp [List.filter, hfx]
        rw [hl]
        by_cases hgx : g x = true
        · have hr : (x :: xs).filter g = x :: xs.filter g := by simp [List.filter, hgx]
          rw [hr]
          exact Nat.le_succ_of_le ih
        · have hr : (x :: xs).filter g = xs.filter g := by simp [List.filter, hgx]
          rw [hr]
          exact ih

/-- Does the commit that decomposes `b` into `parts` rewrite the cover of `m`? True for each of
the three families above. -/
def movedCover (S : State) (b : Nat) (parts : List FrontierPart) (m : Msg) : Bool :=
  match owner S b parts m with
  | some _ => true
  | none =>
    match (S.acc m).cover with
    | none => false
    | some c =>
      match target (decomposeActs b parts) c with
      | none => false
      | some _ => true

/-- Coverage rewrites performed by a decomposition commit, counted once per message: the
redistribution assignments, the covers the split withdraws, and the covers that move to a part
because they sat on a block the commit consumes. -/
def coverMoves (S : State) (b : Nat) (parts : List FrontierPart) : Nat :=
  (S.hist.filter (fun m => movedCover S b parts m)).length

/-- A redistributed message is counted. -/
theorem movedCover_of_owner {S : State} {b : Nat} {parts : List FrontierPart} {m : Msg} {i : Nat}
    (h : owner S b parts m = some i) : movedCover S b parts m = true := by
  simp [movedCover, h]

/-- A message whose cover the commit rebinds is counted: `target` answers `none` only when the
action list does not retire that block, and `remap` leaves the entry alone in exactly that case. -/
theorem movedCover_of_target {S : State} {b : Nat} {parts : List FrontierPart} {m : Msg} {c : Nat}
    {v : Option Nat} (ho : owner S b parts m = none) (hc : (S.acc m).cover = some c)
    (ht : target (decomposeActs b parts) c = some v) : movedCover S b parts m = true := by
  simp [movedCover, ho, hc, ht]

/-- No double counting: one entry per history message. -/
theorem coverMoves_le_hist (S : State) (b : Nat) (parts : List FrontierPart) :
    coverMoves S b parts ≤ S.hist.length :=
  length_filter_le (fun m => movedCover S b parts m) S.hist

/-- The redistribution-only count is a lower bound on the total. -/
theorem coverRewrites_le_coverMoves (S : State) (b : Nat) (parts : List FrontierPart) :
    coverRewrites S b parts ≤ coverMoves S b parts := by
  unfold coverRewrites coverMoves
  refine length_filter_le_of_imp (fun m => (owner S b parts m).isSome)
    (fun m => movedCover S b parts m) ?_ S.hist
  intro m hm
  cases ho : owner S b parts m with
  | none => simp [ho] at hm
  | some i => exact movedCover_of_owner ho

/-! ### A worked plan where the two counts differ

Block `0` covers `{0, 1}` and block `1` covers `{2, 3}`. Decomposing block `1` into a single part
that consumes block `0` moves every message: `{0, 1}` follow their consumed block to the part
(`Fate::Parent`), `{2, 3}` lose their cover (`Fate::Split` with no redistribution entry), and the
redistribution assigns nothing. -/

/-- Two live blocks, one over `{0, 1}` and one over `{2, 3}`. -/
def cmBase : State :=
  commit (init [0, 1, 2, 3])
    ⟨[⟨[0, 1], [], none⟩, ⟨[2, 3], [], none⟩], [],
      dispOf [(0, Disp.cover 0), (1, Disp.cover 0), (2, Disp.cover 1), (3, Disp.cover 1)]⟩

/-- Four messages move. -/
theorem cmBase_moves : coverMoves cmBase 1 [⟨[], none, [0]⟩] = 4 := by decide

/-- The redistribution-only count sees none of them. -/
theorem cmBase_redistribution : coverRewrites cmBase 1 [⟨[], none, [0]⟩] = 0 := by decide

end Acp

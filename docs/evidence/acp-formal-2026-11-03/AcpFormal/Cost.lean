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

namespace Acp

/-- Abstract cost of one commit: how many block ids it issues, how many block-status writes its
action list performs, and how many message covers the decomposition rewrites. -/
structure Work where
  /-- Fresh block ids issued by this commit. -/
  ids : Nat
  /-- Block-status writes: every action addresses exactly one existing block. -/
  statusWrites : Nat
  /-- Messages whose cover is rewritten by the decomposition's redistribution. -/
  coverRewrites : Nat
  deriving Repr, DecidableEq

/-- Fresh block ids a proposal issues. -/
def idsIssued (p : Proposal) : Nat := p.newBlocks.length

/-- Block-status writes a proposal performs: one per action. -/
def statusWrites (p : Proposal) : Nat := p.actions.length

/-- Messages the decomposition redistributes: those the replaced block covers and some part claims
by provenance. Every message counted here gets a new cover; no other message is touched. -/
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

end Acp

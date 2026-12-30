# Kernel v2 — reversible lifecycle, rendered binding, modular policy

Status: **binding**. It extends
`docs/contract.md` (C1–C6 unchanged) and supersedes the "deliberately not
implemented" list in the earlier vertical-slice note. Where behaviour described
elsewhere disagrees with this document, this document wins and the alternative
behaviour is recorded as a rejection with its reason.

Evidence is cited against this tree.

## 0. What was missing

The slice kernel can fold a span, account for it, and render it. It cannot:

| Gap | Evidence |
|---|---|
| restore anything | no `Op` other than the two fold forms |
| fold a summary | `check_overlap` reads direct covers only (`check_overlap` in `src/kernel/fold.rs`), and a range cannot name a block (`RangePoint` absent) |
| keep an earlier block across a later commit | `accept` replaces `accounting` wholesale (`Kernel::accept` in `src/kernel.rs`); a host must restate every disposition and a restated `retain` silently drops the earlier block's covers |
| bind a proposal to what the model saw | `issue_view` in `src/kernel.rs` presents history messages only; summaries have no reference |
| retire a block | blocks are immutable and permanent (`Block` / `BlockStatus` in `src/kernel.rs`) |
| identity-fence a recovery | no store/incarnation in code; `docs/recovery-contract-spec.md` is normative but unimplemented |
| decide *when* to fold | `tier` is carried, never chosen |

Every gap in this table was closed by the decisions and rounds recorded below; the table
is kept as the problem statement, not as a statement about the current tree.

## 1. Decisions

### D1 — The rendered projection is a first-class immutable view

`Kernel::issue_render_view(history)` returns a `RenderView`: an ordered list of
slots, each a `RenderSlot::Message` (a `MsgRef`-carrying message slot) or a
`RenderSlot::Summary` (a `BlockRef`-carrying summary slot with the covered ids and
its anchor). Slot labels are presentation (`m00001`), never identity: the same
rule the kernel already applies to history views (`View::slot_label` / `View::msg_ref` in `src/kernel.rs`).

Why: the model reasons about what it was shown. Today the only addressable thing
is a history message, so a summary "the model saw" cannot be named, and a range
that starts after a summary silently means something different than the model
intended. A numeric alternative — span arithmetic over `mNNNNN` numbers — is
rejected: numbers are per-projection, so arithmetic on them is exactly the
stale-reference class the epoch/view model exists to prevent
(`View::slot_label` / `View::ref_for` in `src/kernel.rs`).

Consequence: range endpoints become `RangePoint::Msg(MsgRef) |
RangePoint::Block(BlockRef)`, and every block-scoped op carries a `BlockRef`.

### D2 — Block identity is allocated once and survives every transition

A block is `(epoch, BlockId)`. `BlockId` is allocated at acceptance from
`next_block` and never reused (`Kernel::allocate` in `src/kernel.rs`). A block has a status and
a restoration flag:

```
Active ──Restore──▶ Active+restored ──Refold──▶ Active (summary replaced, restored cleared)
  │                      │
  │                      └──Unfold──▶ Retired{Unfolded}
  └──consumed as a child──▶ Retired{Consumed(parent)}
```

* `Restore`: the flag flips, the block stays active and covers the same
  messages, no reference moves. The kernel records that the host
  surfaced this block's content; it does not change the projection.
  *Kernel guarantee:* the flag is the only precondition a later refold needs.
  *Host guarantee (adapter):* the restore response carries the retrieved material
  (`retrieval::block(.., Depth::Full)`) for exactly that block, so the flag is
  never set for text nobody was shown. Full depth, not one tier: a parent that
  consumed a child still stands for the child's messages, and a line naming the
  child's summary is not the material the child stands for — exposing the summary
  would let a refold rewrite the parent over text the host never displayed.
* `Refold` is a refold-in-place: same identity, same sources,
  same children, same tier unless re-declared, summary replaced, `restored`
  cleared, `refolds` incremented. Eligibility requires that the block be
  restored. Historically this was also stated as requiring that every active
  ancestor be restored, and that clause is vacuous
  rather than omitted: a fold consumes its children, so a block with an active
  parent is retired and `validate_block_ref` rejects it with
  `RefError::RetiredBlock` before eligibility is ever asked. The kernel therefore
  checks `restored` on the named block only, and a retired child cannot be
  refolded back into a live parent's provenance.
* A `BlockRef` pins the summary the capability was minted over:
  `BlockRef.summary_version` carries the block's `refolds` count at issue time and
  `validate_block_ref` rejects a reference whose version has moved
  (`RefError::SummarySuperseded`). Post-refold instructions name the text they
  actually read instead of reusing authority over a summary the model never saw.
  The generation is a `u32` and the limit is a refusal
  (`Defect::RefoldLimit`), not a wrap: a wrapped generation would re-validate
  every reference that named a summary the block has since replaced.
* Re-declaring `tier` on a refold may not go below the block's own rung
  (`Defect::TierRegression`) nor below a child's (`Defect::TierBelowChild`, the
  same rule a new fold gets). Strict ascent over children is the *policy's* job —
  `tiers::for_children` documents itself as sitting strictly above every child and
  `tiers::deeper` never lowers a rung — while the kernel checks only non-descent,
  as K5 states.
* `Unfold` retires a block. With all dispositions carried, its current covers
  are withdrawn;
  covered messages not already retained become retained. It is not a general
  inverse of fold: prior omissions are not restored, consumed child summaries
  are not reinstated, and later explicit dispositions are not rolled back. Explicit
  dispositions in the unfold proposal can also change the result. Provenance is
  kept, so the ids stay burned and an audit can still see what was folded. The
  unfold theorems in `docs/evidence/acp-formal-2026-11-03/REPORT.md` concern an
  abstract model, not a proof of Rust acceptance.
* Retired blocks are never deleted, never covered, never re-consumed, never
  rendered.

Why a status instead of deleting the block: identity across retirement is the
whole point of D2. Deleting would let `BlockId(3)` describe two different spans
across time.

### D3 — Coverage is per message, preserved across commits, and explicit

`accounting: BTreeMap<MsgId, Accounted>` stays the single authority for what
stands where. Two new rules make sequential commits compositional:

1. `Disposition::carry(msg)` keeps the currently accepted disposition. It is the
   only way to say "leave this alone", and it is what makes a later proposal able
   to add a fold without restating — and therefore without silently dropping —
   every earlier cover. A carried message with no prior entry is `retain`
   (a freshly appended message).
2. An explicit `retain`/`cover`/`omit` still overwrites. That is a host saying
   "show these verbatim", which is a legitimate answer to an invalidated
   rewrite, and it is how a block is deliberately dropped from the projection.

Invariants (checked at acceptance *and* at load, like every other projection
predicate, `State::check_accounting_state` in `src/kernel.rs`):

* one message has at most one cover (structural: one map entry);
* a retired block has none, and an active block may have none — a coverless
  active block is inert, never rendered (K2 below), because an explicit `retain`
  withdraws coverage while every message keeps its own disposition; a commit may
  not *create* a coverless block (`Defect::UncoveredBlock`);
* a cover names an active block of this epoch that transitively represents the
  message (`check_cover` in `src/kernel.rs`, sharing one cached source set per block).

### D4 — Nested folds are declared, not inferred

A range or source list may consume active blocks, but only explicitly: the op's
`children` is the complete set of blocks the new summary replaces.

* A block whose span lies inside a range and is not named is
  `RangeError::UnnamedBlockInSpan` — silently swallowing it by widening the
  span to treat covered ids as consumed is the "one summary quietly replaced by
  another" failure the slice exists to prevent.
* A named child whose span is not inside the range is
  `RangeError::BlockOutsideSpan`.
* A block may be consumed by at most one parent, ever (identity, not membership).

Why explicit: provenance is declared, not derived, in this kernel
(`docs/contract.md` C3), and a parent's summary is only meaningful if the caller
said which summaries it stands on.

### D5 — Proposal atomicity is unchanged, and now covers block actions

`prepare` stays pure; `accept` in `src/kernel.rs` revalidates and mutates only
after every check passes. The candidate becomes
`{blocks, actions}`: block creation, restoration, refolding, unfolding and
retirement are all part of the same all-or-nothing transaction, and `PlanDrift`
compares the whole plan.

Residual, deliberate: an op may not target a block created by another op in the
same proposal. One-shot nested folds are therefore two commits. Allowing it would
mean acceptance validating a graph that does not exist yet; the workaround (two
commits) is honest and the second commit is cheap.

### D6 — Recovery identity: store, incarnation, rollback position

Implemented per `docs/recovery-contract-spec.md`:

* `StoreId(u128)` — the host namespace. A reference minted under one store never
  validates under another (`RecoverError::ForeignStore`).
* `Incarnation(u128)` — opaque per-host-lifetime identity, supplied by the host,
  never derived, never incremented. Recovery rejects the identity it just
  recovered (`RecoverError::IdentityReuse`) instead of quietly minting a new one,
  because "a fresh identity" derived from remembered state is what the spec shows
  to be unsound (`docs/recovery-contract-spec.md` §2; see `tests/conformance.rs`).
* `RollbackSeq(u64)` — the durable commit position, with a floor the host
  supplies from outside the log. `RecoverError::RollbackDetected` when the
  durable state sits below the floor.

`MsgRef` and `BlockRef` carry `(store, incarnation)`. Validation order is
store → incarnation → epoch → view → content/order (`docs/recovery-contract-spec.md`
A3). Recovery adopts the recovered state verbatim (A1), writes nothing (A5), and
re-identifies the kernel only after the checks pass; the identity is persisted by
the next commit, which is why the floor can only ever lag, never lead.

### D7 — The kernel is authoritative; policy is a pure function that proposes

Modules, all downstream of the kernel:

| Module | Owns | Never does |
|---|---|---|
| `src/kernel.rs` + `src/kernel/` | identity, provenance, acceptance, rendering, projection invariants | choose a span, estimate a token, summarise |
| `src/policy.rs` | *when* and *what* to fold, pinning, recent-tail protection | mutate state, allocate ids |
| `src/budget.rs` | token estimation and growth thresholds | decide compression |
| `src/tiers.rs` | tier assignment for a new block | require a tier |
| `src/retrieval.rs` | read-only expansion of a block from history | mutate, cache into state |
| `src/rollout.rs` | host transcript → `History` | invent messages |

The interface is a plain function or a small struct with data in and data out.
No trait objects, no registry, no plugin loading: the kernel must stay verifiable
by reading it, and a policy that changes behaviour is a value, not a binary.

### D8 — Budget, nudge and tier are policy, and the host states them

The kernel ships no default for the growth gate: `budget::nudge_due_with` takes the
host's threshold; a flat, window-independent 50 000 tokens is a useful host-side
value a host may adopt. The default token estimation is `CharsPerToken`:
`(text.chars().count() as u64).div_ceil(CHARS_PER_TOKEN)` with
`CHARS_PER_TOKEN = 4` — four characters per token, rounded up, so a non-empty
text never costs zero (`src/budget.rs`). An explicit `Estimator` value lets a
host swap the rule; nothing in the kernel's correctness path depends on it.

### D9 — Summary trust is unchanged

Summaries are host/model-authored data (`docs/contract.md` §2). The kernel checks
structure — non-blank, not the source text, not the source text of the block it
refolds — and nothing else. `refolds` is recorded so an audit can see how many
times a summary was replaced, not to certify any of them.

### D10 — Rendered slot labels are not references

`mNNNNN` and the render view's slot order are display. A `MsgRef`/`BlockRef`
carries epoch, view, identity, order token and content (and store/incarnation);
a string never resolves (`View::slot_label` / `View::msg_ref` in `src/kernel.rs`, kept).

### D11 — A decomposition is caller-directed, atomic, and redistributes the intersection

`Op::Decompose { block: BlockRef, parts: Vec<FrontierPart> }` replaces one block
with its caller-named parts in a single transaction. A `FrontierPart` is either a
fold (`sources`, `children`, `summary`, `tier`) or a copy (`copy_of`, `summary`,
`tier`), never both.

A decomposition is not a new projection primitive: each fold part resolves under
exactly the ordinary fold rules, and each copy part under the rules of
declared provenance. What is new is only (a) the atomicity, (b) the provenance
edge, and (c) the redistribution below.

* **Copy parts are provenance, not consumption.** `copy_of` names one block, which
  must lie in the decomposed block's frontier closure — the transitive union of
  `children` and `copied` edges reachable from the target
  (`Defect::CopyOutsideFrontier`). The named block may be *retired*: a
  `Retired(Consumed(parent))` member is the ordinary case, because that is what a
  frontier looks like after a rollup. Copying neither re-consumes it, nor removes
  the parent's claim, nor revives it; it records `Block.copied` and inherits the
  block's provenance. A part may not copy the target itself (`Defect::SelfCopy`)
  or declare sources or children of its own (`Defect::CopyWithSources`), and the
  same block may not be copied twice in one decomposition
  (`Defect::DuplicateCopy`). Because a copy takes no coverage of its own, the same
  block may be copied again by a later generation.
* **The replaced block retires as `Retirement::Decomposed { into }`**, listing the
  parts in proposal order. A part may itself be consumed, split again or unfolded
  later: `into` is the historical record of one commit, not a live obligation, and
  recovery requires only that the named parts still exist.
* **Redistribution is computed, not supplied.** For every part the kernel
  intersects *the messages the replaced block currently covers*
  (`accounting[m].cover == Some(target)`) with *the part's declared coverage*
  (its own sources plus the transitive provenance of its children and copies).
  These intersections must be pairwise disjoint (`Defect::FrontierOverlap`), which
  is a stronger demand than disjointness of the provenances themselves: two parts
  may each stand for the same retained message, but no message may be handed to
  two parts. The intersection is applied before dispositions, so a message the
  replaced block covered needs no disposition to keep a cover.
* **Dispositions may narrow, never mint.** Over the redistributed default an
  explicit disposition may agree, change retention (cover + `retain`), or withdraw
  the cover (`retain` alone). Naming a part for a message the replaced block did
  not currently cover is `Defect::FrontierCoverInvented`: a caller who wants such a
  message represented makes a fold, not a coverage claim. This is why the kernel,
  not the caller, reconstructs the coverage — otherwise every decomposition would
  have to restate what the replaced block already said.
* **All-or-nothing.** No part is created if any part is refused, and the target is
  not retired. A refused decomposition allocates no identity (`next_block` does not
  advance), exactly like a refused fold.
* **An empty frontier is an unfold.** `parts: []` resolves to
  `BlockAction::Unfold(target)` — the action `Op::Unfold` produces — so acceptance,
  accounting, rendering and recovery cannot distinguish the two. That is the
  honest reading of "decompose into nothing": it means what unfolding means, and
  the accounting treats it identically, including the withdrawal of covers.
* **Provenance closure includes copies.** `Block.copied` participates in
  `transitive_sources` (so `CoverNotInBlock`, `TierBelowChild`, retrieval,
  discovery provenance and reconciliation all see copied material), in
  `check_acyclic`, and in `check_block_shape`. A copy is therefore invalidated when
  what it copied is invalidated (§8), and a strict exclusion inside a copied
  block's provenance stops that block rendering, exactly as for a folded
  provenance.

### D12 — Provenance order and earliest cover are not render positions; summaries lead

`Kernel::render` lays summaries out in **one leading zone**: every covered
active block emits its summary once, in ascending `BlockId` (commit) order,
ahead of all unfolded verbatim messages in ascending order-token order
(`src/kernel/fold.rs`, `render`). No summary stands where its covered rows
stood, and no render position is derived from either token below.

`Rendered::Summary` carries two order tokens that used to be one:

* `at` — the order token of the earliest message the block *currently covers*
  (its earliest-cover marker). It is provenance metadata about current
  coverage, **not** a render position — but it is the token an emitted
  discovery hit quotes.
* `first_seq` — the smallest order token in the block's transitive provenance
  (`Kernel::block_anchor`). It does not move when coverage moves.

They coincide for an untouched block and diverge as soon as the first provenance
message is retained, omitted, or covered by another block — and they diverge
permanently after one cover is withdrawn. `render_plan` checks uniqueness on
`at` only: two blocks may not claim the same earliest-covered token
(`ProjectionError::DuplicateBlockPosition`), while any number of blocks may
share a provenance anchor and all of them render, in `BlockId` order in the
leading zone. Anchor uniqueness is gone from `render_plan` and from recovery;
in accepted state the duplicate-`at` refusal is unreachable by construction
(one cover per message), so it guards hand-assembled `State`s rather than
ordinary commits.

The removal is not a loosening of K6: it is the correction of a category error.
A block's provenance order answers "what does this summary stand for", and `at`
answers "what is the earliest message it currently covers"; neither answers
"where does it render" — the leading zone and `BlockId` order do.
`BlockRef.anchor` compares the provenance token (`first_seq`).

An accepted block that currently covers nothing renders no summary, so there is
no emitted token to report. `search` refuses it with
`Error::NotDisclosed { block }` and `inspect` answers `Disclosure::Hidden` with
no hit and no depths (`src/discovery.rs`). Its `Target::Block.anchor` then
carries the block's provenance token — `kernel.block_anchor(block)` — because
the alternative would be to invent a position the projection never printed.
That is a fallback token, not a claim that the block stands there, and nothing
compares it as one: `recheck` returns
`DisclosedDifferently(Disclosure::Hidden)` before it reaches the anchor
comparison, so the fallback cannot go stale by itself. Emitted hits always
quote `at`; only the hidden case quotes provenance.

## 2. Lifecycle rules, stated as rejections

Each rule is a named error; none is repaired implicitly.

| Attempt | Result |
|---|---|
| refold a block that is not restored | `RefError::NotRestored` |
| refold/unfold/consume a retired block | `RefError::RetiredBlock` |
| restore an already-restored block | `RefError::AlreadyRestored` |
| refold with a summary equal to the block's transitive source text | `RangeError::SummaryIsSourceText` |
| unfold a block whose parent consumes it in the same proposal | `Defect::ConflictingBlockOps` |
| refold a block to a lower tier | `Defect::TierRegression` |
| fold a block below the tier of a child it consumes | `Defect::TierBelowChild` |
| accept or load a state whose block sits below a child's tier | `Defect::TierBelowChild` |
| refold a block whose summary generation is exhausted (`u32::MAX`) | `Defect::RefoldLimit` |
| load a state whose current lifetime is absent from its lifetime ledger | `Defect::LifetimeUnrecorded` |
| recover under a lifetime the store has already written under | `RecoverError::IdentityReuse` |
| consume a block twice | `Defect::DuplicateChild` |
| fold a span containing an unnamed active block | `RangeError::UnnamedBlockInSpan` |
| fold a span with a named child outside it | `RangeError::BlockOutsideSpan` |
| fold a span overlapping a committed cover not consumed by this op | `RangeError::OverlapsCommitted` |
| cover a retired block | `ProjectionError::CoverOnRetiredBlock` |
| block reference with the wrong store | `RefError::WrongStore` |
| block reference with the wrong incarnation | `RefError::WrongIncarnation` |
| block reference whose anchor moved | `RefError::AnchorMoved` |
| block reference minted before a refold replaced the summary it named | `RefError::SummarySuperseded` |
| decompose a block the same proposal also restores, refolds or unfolds | `Defect::ConflictingBlockOps` |
| decompose into two parts whose current-coverage intersections overlap | `Defect::FrontierOverlap` |
| name a copy part outside the decomposed block's frontier | `Defect::CopyOutsideFrontier` |
| copy the block being decomposed | `Defect::SelfCopy` |
| copy one block twice in one decomposition | `Defect::DuplicateCopy` |
| give a copy part its own sources or children | `Defect::CopyWithSources` |
| cover a message the replaced block did not cover with a decomposition part | `Defect::FrontierCoverInvented` |

## 3. Invariants (accepted state always satisfies)

Invariant labels in this section carry the `K` prefix (`K1`–`K11`): `K5`, `K8`
and `K11` here mean tier monotonicity, the lifetime ledger and the
summary-generation bound. They are distinct from the `R`-prefixed invariants of
`docs/recovery-contract-spec.md` and the `C`-prefixed invariants of
`docs/contract.md`. Cite the prefix with the number, never the number alone.

Which party owes which promise:

| Owner | Promise | Enforced or checked by |
|---|---|---|
| kernel | accepted state satisfies K1–K4 and K6–K11, plus its half of K5 (non-descent) | `accept`, `validate_provenance`, `from_state`, `validate_ref`/`validate_block_ref` |
| policy (`tiers`) | a parent is named strictly above every child — and at the top of the `u8` scale it refuses to name one at all (`for_children_checked` ⇒ `None`) | `tiers::for_children_checked`; the saturating `for_children` cannot keep this promise at `u8::MAX` and says so |
| host/adapter | a restore response carries the retrieved material (full depth) before the flag is recorded; an identical lifecycle body is answered from the record, not carried out twice; every recovery is minted a fresh lifetime (spec E1) | `demo/codex-live/project/src/main.rs` `expose`/`lifecycle`; `checks/lifecycle.ts`; the mint itself is host code the kernel cannot check (see K8, §5.14) |

The omission fence is not one of these promises. The kernel validates what a plan
states and keeps no memory of an earlier omission, so a plan that covers a message a
previous restate omitted is accepted (see the characterisation test in
`tests/policy.rs`); the advisory selector is the enforcement point, and it must refuse
to name an omitted message. §5 item 12 states the same layering from the other side:
the host is a trusted assembler.

* **K1** One cover per message; covers name active blocks of the current epoch.
* **K2** Every retired block has 0 covers. An active block that nothing covers is
  inert, not corrupt: an explicit `retain` withdraws coverage while every message
  keeps its own disposition, so the block is never rendered and never loses
  content. A commit may not *create* a coverless block (`Defect::UncoveredBlock`).
* **K3** No block is consumed twice; the block graph is acyclic and every
  dependency resolves (`validate_provenance`, unchanged). Recovery re-checks what
  the durable record still entails — block-local shape (a copy edge stands alone,
  declared sources are in history order, tier does not descend), one consumer per
  block, a child that is never live, dependency closure, retirement ownership and
  acyclicity — and it does not replay acceptance.
  Three acceptance-time facts are not re-derived, because a legitimate record need
  not carry them: a child was live when it was consumed, a copy lay in its target's
  frontier when the part was allocated, and a group was complete in the history
  that accepted the fold. Those are attested by the recorded structure instead —
  `check_retirement_status` for consumption, the copy edge plus invalidation for
  frontier membership, and reconcile's group-shape rule, which invalidates the
  block a rewrite moved rather than leaving it to be re-proved at load.
* **K4** A block's `sources` are its declared direct message provenance; its
  transitive provenance includes those sources and the transitive provenance of
  its children. `check_cover` requires every covered message to belong to that
  provenance, not conversely: an explicit-source fold can declare a source
  without covering it. Provenance is not the set of messages currently replaced.
  The model in `docs/evidence/acp-formal-2026-11-03/REPORT.md` is abstract; its
  properties do not prove Rust acceptance.
* **K5** `tier` is monotone along consumption, split by owner: the *policy*
  (`tiers::for_children`, `tiers::deeper`) assigns a parent a tier strictly above
  every child's, and the *kernel* enforces non-descent only — a fold or refold may
  not put a block below a child's tier (`Defect::TierBelowChild`), a refold may
  not lower a block's own tier (`Defect::TierRegression`), and both are re-checked
  on load by `validate_provenance`. Equal tiers are legal: they are a naming
  choice the kernel does not arbitrate, because `tier` is advisory (§5 item 7).
  The policy cannot always keep its half:
  a `u8` has a top, so `tiers::for_children_checked` reports `None` there instead
  of naming a parent that only ties its child, and `for_children` — which keeps
  the total signature — saturates at `u8::MAX` and documents that tie.
* **K6** Rendering is a pure, fallible function of accepted state plus history.
  On successful projection a retained bound message appears verbatim, including
  when it is also covered; an omitted message does not appear verbatim. Each
  covered block emits one summary in the single leading zone — ascending
  `BlockId`/commit order, ahead of all unfolded verbatim messages — while its
  `at` token names its earliest covered message and its `first_seq` reports its
  transitive provenance anchor (D12). Thus a pinned
  cover can appear both verbatim and in a summary, and an omitted message can
  appear nowhere. Ordinary omission suppresses verbatim output only: a rendered
  host-authored summary may still have that message in its declared provenance
  and may be influenced by it. Strict structural exclusion is a separate,
  permanent identity obligation, requested by `Op::Exclude` with a valid message
  reference; ordinary `omit` does not create it. The same accepted transaction
  must suppress verbatim output and stop rendering every block whose declared
  transitive provenance contains that identity. The caller must supply the necessary
  omission and block actions in the same proposal; the kernel checks the resulting
  state rather than constructing those actions. An unsafe candidate is rejected
  without changing state. Subsequent acceptance, rendering and recovery reject
  states that violate an obligation. Reconciliation retains the obligation even
  if the identity leaves the history. This is a structural projection guarantee,
  not deletion of stored content, a restriction on other APIs, or a proof of the
  semantic content of arbitrary host-authored summaries. See
  `docs/evidence/acp-formal-2026-11-03/REPORT.md` for the abstract model and its
  limits; its theorems are not proofs of Rust acceptance.
* **K7** Acceptance is all-or-nothing across blocks, actions and accounting.
* **K8** Recovery adopts, never derives; identity is written, not remembered.
  "Never reuse" is a ledger, not a comparison: `State.spent` records every
  lifetime the store has written under, recovery refuses any member of it
  (`RecoverError::IdentityReuse`), and `validate_provenance` refuses a state whose
  current lifetime is not in the ledger (`Defect::LifetimeUnrecorded`). Comparing
  only the current field would re-admit a lifetime abandoned one recovery ago.
  The ledger's reach is exactly the journal's: a lifetime that commits is
  recorded and refused for as long as that record survives — a host that truncates
  the log back past the commit forgets the lifetime with it, and the rollback
  floor is the separate defence against that, when the host supplies one
  (`RecoveryPoint::fencing_only` sets `rollback_floor: None`, so it detects
  nothing) — while a lifetime adopted and never committed is invisible to the next
  recovery, because recovery may not write (spec A5) and the kernel has nothing
  else to remember by. That last case is the host's promise, not the kernel's —
  mint a fresh identity per recovery — and
  `tests/findings.rs::an_adopted_lifetime_is_only_fenced_once_it_is_written`
  pins both halves of the boundary. The ledger proves membership against a `State`
  the caller supplies; it does not survive a caller that forges one (§5.12).
* **K9** Every reference carries store, incarnation, epoch, view, identity, order
  and content; none is reconstructed from a display string.
* **K10** No message id, block id or view id is reused within a session.
* **K11** A summary generation is a bounded counter: a refold at `u32::MAX` is
  refused (`Defect::RefoldLimit`) rather than wrapped, because a wrap would
  re-validate references naming a summary the block has already replaced.

## 4. Module map

```
src/lib.rs            ids (u64 and u128 families)
src/history.rs        authoritative history, epochs, rewrites, groups
src/kernel.rs         views, refs, blocks, ops, prepare/accept, projection checks
src/kernel/fold.rs    range resolution, nested-fold rules, render, render views
src/journal.rs        in-memory payload/commit log, durability gate, recovery
src/store/            file-backed log (`store::Journal`): crc, codec, frame, file, floor, host
src/identity.rs       StoreId/Incarnation/RollbackSeq, RecoveryPoint, RecoverError
src/policy.rs         pinning, recent tail, fold candidates -> ProposalDef
src/selection.rs      advisory span selection and rollups, bound to a view
src/economic.rs       economic range planning by token mass (advisory)
src/reestablish.rs    re-establishing a detached fold against appended history
src/settings.rs       typed host settings (the crate defines no defaults)
src/budget.rs         estimator, growth, nudge threshold
src/tiers.rs          tier assignment
src/retrieval.rs      read-only block expansion
src/discovery.rs      read-only description of what the projection discloses
src/rollout.rs        transcript -> history
src/bin/fold-demo.rs      host adapter demo over the above
src/bin/lifecycle-demo.rs restore/refold/unfold lifecycle demo
```

`identity.rs` keeps the recovery surface out of `kernel.rs`, which stays about
the state machine; `journal.rs` uses it. `journal.rs` is the in-memory reference
model and nothing else — the `Journal` a deployment reads from is
`store::Journal` under `src/store/`, which speaks the same protocol over real
files and is the durable authority (`docs/durable-store.md` §1).

## 5. Residual limitations (recorded, not hidden)

1. **Durability is now file-backed, with named limits.** `src/store/` writes the
   typed log to a real file: versioned preamble, CRC-framed payload/commit
   records, a canonical byte codec for `State`, `sync_data` between payload and
   commit, an optional atomically replaced rollback floor, and checkpoint
   replacement (`Journal::compact`, `docs/durable-store.md` §4.1). It does not
   provide authentication (CRC-32 is integrity), automatic or scheduled
   compaction, segment rotation, distributed/multi-host locking, or any proof about
   device flush behaviour or torn sectors; `src/store/file.rs` takes an advisory
   `flock` on `<journal>.lock` (`StoreError::WriterBusy`) to exclude a second local
   writer, assuming one host/mount and one writer.
   Ordering claims that rest on call order rather than measurement are listed in
   `docs/durable-store.md` §6.3.
2. **One-shot nested folds** are two commits (D5 residual).
3. **`render` is O(history)** and allocates every string; the render view is a
   snapshot, not a cache.
4. **No summariser.** Policy selects; the host writes text.
5. **Retrieval does not re-enter the projection.** Expanding a block returns
   text for the host to surface; it does not create a new view or mark anything.
6. **Multi-writer fencing is out of scope** (`docs/recovery-contract-spec.md`
   §12). The commit-revision gate is single-writer.
7. **Tier is advisory.** The kernel rejects a block that sits below a child in
   tier (at fold, at refold re-declaration, and on load — `Defect::TierBelowChild`)
   and a refold that lowers a block's own rung (`Defect::TierRegression`), but
   nothing derives behaviour from `tier`. Strict ascent above every child is the
   policy's promise (`tiers::for_children`, `tiers::deeper`), not a kernel
   guarantee: a host that assigns equal tiers is not corrected, because equality is
   a naming choice.
8. **`render` is not read back as a cache.** A `RenderView` *is* stored when the
   host asks for one (`issue_render_view`) and is immutable, but it is a lease, not
   a cache: the kernel re-renders from history on every call, never reuses an
   earlier projection because "nothing changed", and keeps at most
   `MAX_RETAINED_VIEWS` presentations in total (§9).
9. **One journal diagnostic is coarse** (`mismatch` in `src/journal.rs`, producing
   `RecoverError::PayloadMismatch`): a payload followed by a non-commit record
   can report `expected == found` when
   the declared revision matches what the position should hold. Fail-closed
   behaviour is unaffected; `src/store/codec.rs` has landed, and this coarse
   diagnostic remains unchanged as a low-priority cleanup item.
10. **The lifetime ledger grows with every recovery.** `State.spent` records every
    incarnation the store has written under, because "never reuse" is only
    provable against a record. Nothing prunes it: a store that restarts a million
    times carries a million `u128`s, all of them evidence. Pruning would need an
    argument that a retired lifetime can never be presented again — exactly the
    argument the ledger exists to replace.
11. **The adapter's lifecycle replay cache holds one request.** A retry of the
    immediately preceding lifecycle body is answered from the record; an older
    lifecycle body re-sent after another lifecycle has committed is planned again
    and refused by the kernel. That is the same one-step guarantee `turn` offers,
    and a client that needs more must keep its own request identity.
12. **The host is a trusted assembler.** `Host` exposes `kernel`, `history` and
    `log`, and `State`'s fields are public too, so a caller can clone a state, put
    a lifetime that is already in `spent` back into `incarnation`, and hand it to
    `Kernel::from_state` — which adopts a state verbatim and does no identity
    fencing. `Kernel::state()` hands out the clone this starts from.
    `Kernel::with_identity`, `Kernel::new`, `Host::bootstrap` and
    `Host::bootstrap_with` likewise start a kernel under any lifetime the caller
    names (the last accepts a lifetime with no evidence), and `Log`'s mutators,
    together with its public `records` field and the public fields of `Record`, let
    a holder rewrite, append or truncate the durable record without going through a
    mutator at all. The ledger therefore proves membership against
    a `State` the caller supplies, not against a sealed object: it closes accidental
    reuse, not forgery. A host that commits through `host.kernel.accept` writes no
    durable record, and one that rebuilds a kernel straight from a log skips the
    fence that makes a dead lifetime's capabilities dead. `Host::accept`,
    `Host::reconcile` and `Host::recover` are the supported paths; the fields stay
    public because tests and demos assemble hosts directly, and closing that surface
    is a host-API change rather than a kernel guarantee. Pinned by
    `tests/findings.rs::the_trusted_assembler_route_exists`,
    which asserts the route exists so no future change can claim it closed without
    removing it.
13. **The adapter's fold request never nests.** `fold_from_request` issues
    `Op::FoldRange` with no children, so the full-depth exposure of a parent that
    consumed a child is implemented and unit-tested (`retrieval::block`,
    `Depth::Full`) but not reachable through the adapter's wire surface. The
    restore path exercises full depth only on childless blocks.
14. **A lifetime adopted but never committed leaves no record.** Recovery may not
    write (spec A5), so `adopt`'s insert into `State.spent` is in memory until the
    next commit. Recover with lifetime *L*, issue capabilities, crash before any
    commit, recover with *L* again: the journal never held *L*, so the second
    adoption is accepted and *L*'s capabilities validate again. The kernel cannot
    close this without writing during recovery, which the spec forbids and which
    would make recovery depend on a write. The obligation is the host's — mint a
    fresh identity per recovery (spec E1) — and §3's owner table now says so. A
    host that derives identities from, say, the commit revision would violate K8
    here (and R1 in `docs/recovery-contract-spec.md`) while passing every other
    test.

## 6. As built (stage 2–3 record)

Everything above is implemented except the limitations in §5. The discriminating
tests, by claim:

| Claim | Test |
|---|---|
| sequential independent folds keep earlier coverage | `tests/lifecycle.rs::carry_preserves_earlier_coverage_across_independent_folds` |
| an explicit retain withdraws coverage without losing content | `tests/lifecycle.rs::an_explicit_retain_withdraws_coverage_but_never_content` |
| block identity survives restore and refold | `tests/lifecycle.rs::refold_replaces_the_summary_in_place_and_supersedes_the_old_capability` |
| a refold supersedes a capability minted over the old summary | `tests/findings.rs::a_refold_supersedes_the_capabilities_that_named_the_old_summary` |
| a restart fences every capability of the dead lifetime | `tests/findings.rs::a_restart_refuses_a_capability_issued_by_the_dead_lifetime` |
| a restart cannot reuse the recovered lifetime | `tests/findings.rs::a_restart_that_reuses_the_recovered_lifetime_is_refused` |
| the tier policy never lowers a rung and always clears its children | `tests/findings.rs::the_tier_policy_never_lowers_a_block_and_always_clears_its_children` |
| a parent folded below a child's tier is rejected | `tests/findings.rs::a_parent_folded_below_a_childs_tier_is_rejected` |
| a durable state that descends in tier is refused at load | `tests/findings.rs::a_durable_state_that_descends_in_tier_is_refused_at_recovery` |
| a lifetime abandoned one recovery ago is not handed back | `tests/findings.rs::a_lifetime_from_an_earlier_recovery_is_not_handed_back` |
| a lifetime is fenced once it is written, and only then | `tests/findings.rs::an_adopted_lifetime_is_only_fenced_once_it_is_written` |
| the summary generation refuses instead of wrapping | `tests/findings.rs::a_block_at_the_refold_limit_is_refused_rather_than_wrapped` |
| a recovered durable view stays loadable while its refs fail | `tests/lifecycle.rs::recovery_adopts_the_store_and_a_fresh_incarnation` |
| a retired id is never reused | `tests/lifecycle.rs::a_fold_cannot_reuse_a_retired_block_id` |
| nested fold redirects covers to the parent | `tests/lifecycle.rs::a_nested_fold_retires_the_child_and_redirects_its_covers` |
| a rollup needs no new material | `tests/lifecycle.rs::a_rollup_may_consume_blocks_without_new_material` |
| a range that hides a block must declare it | `tests/lifecycle.rs::a_range_that_spans_a_block_must_declare_it` |
| restore/refold survive a crash | `tests/lifecycle.rs::a_durable_lifecycle_survives_a_crash_between_restore_and_refold` |
| restored source material stays retrievable through the host's history interface | `tests/lifecycle.rs::a_restored_block_still_returns_every_message_it_stands_for`, `tests/lifecycle.rs::restoration_gates_the_refold_licence_and_not_the_material` |
| a capability does not outlive its incarnation | `tests/lifecycle.rs::a_second_crash_does_not_revive_a_capability_from_the_first` |
| one block cannot be consumed and acted on in one plan | `tests/lifecycle.rs::consuming_and_acting_on_one_block_in_one_proposal_is_rejected` |
| a damaged log does not invent a revision it never held | `tests/conformance.rs::damage_before_the_first_committed_pair_does_not_invent_a_revision` |
| a nested summary still renders when its material is unbounded | `src/retrieval.rs::tests::a_child_without_a_binding_position_still_renders` (`cargo test --lib a_child_without_a_binding_position_still_renders`) |
| validation allocations scale with tested block width | `tests/projection_cost.rs::validating_a_wide_block_costs_work_proportional_to_its_width`, `tests/projection_cost.rs::validating_a_wide_block_stays_within_a_small_multiple_of_its_width` |
| summary-render allocations scale with tested block width | `tests/projection_cost.rs::rendering_a_wide_block_costs_work_proportional_to_its_width`, `tests/projection_cost.rs::rendering_a_wide_block_stays_within_a_small_multiple_of_its_width` |
| a damaged tail cannot make recovery allocate the length it declares | `tests/tail_memory.rs::a_damaged_tail_cannot_make_recovery_allocate_its_declared_length` |
| recovery refuses reuse, foreign stores and rollback | `tests/lifecycle.rs::recovery_refuses_the_incarnation_that_issued_the_capabilities`, `…another_store`, `…behind_the_floor_it_already_observed` |
| what the model saw stays citable | `tests/lifecycle.rs::a_render_view_freezes_what_the_model_saw_and_stays_citable` |
| unfolding stands every message again | `tests/lifecycle.rs::unfolding_stands_every_message_again_in_the_next_render_view` |

This table is the stage 2–3 record and stops where that stage did: the
decomposition claims of D11–D12 have their own table in §7.4, and the counts quoted
below are the stage 2–3 suite, not the current one.

The two cost claims are allocation counts, not timings: a timing assertion on a
shared machine is a flake, and the defect they pin (`check_accounting_state` and
`render` walking the material instead of the block) is structural
(`tests/projection_cost.rs` module doc).

What `docs/contract.md` §8 (Resolved design cross-references) records is pinned
here: restoration now has a lifecycle and an invariant, and reference
lifetime is decided by the `BlockRef`/`MsgRef` scope tuple plus the
incarnation fence. That section cross-references persistence to
`store::DurableHost` and the recovery contract (`R1`–`R13`), and summary trust
to D9; it no longer lists open design items.

Suite: the library's unit tests plus the integration suites in `tests/`, with one
`compile_fail` doctest guarding
`identity::adopt`. Counts are not recorded here — they drift with every change, so
read them from the run. Historical mutation evidence
for revision `837bca2` records no surviving mutant (`mutants.sh`); the tables in `docs/verification.md` name each disabled guard
and the tests that catch it.
`tests/findings.rs` holds reproductions for the findings recorded during
development; each one fails on the pre-repair revision and passes here.
`cargo run --bin lifecycle-demo` prints the lifecycle end to end
(`src/bin/lifecycle-demo.rs`); the host adapter carries the same transitions
over the line protocol (`demo/codex-live/project/src/main.rs`, `{"type":"lifecycle"}`).

## 7. Frontier decomposition (stage 4 record)

This section records what D11 and D12 became in the tree, which tests pin them,
and the two arguments that are easy to state wrongly.

### 7.1 Surface

| item | shape |
| --- | --- |
| `kernel::FrontierPart` | `{ sources: Vec<MsgRef>, children: Vec<BlockId>, copy_of: Option<BlockId>, summary: String, tier: u8 }` |
| `kernel::Op::Decompose` | `{ block: BlockRef, parts: Vec<FrontierPart> }` |
| `kernel::Retirement::Decomposed` | `{ into: Vec<BlockId> }` (so `Retirement` and `BlockStatus` are `Clone`, not `Copy`) |
| `kernel::Block::copied` | `Vec<BlockId>` — declared provenance edges, written by every commit |
| `kernel::BlockAction::Decompose` | `{ block: BlockId, into: Vec<usize> }` — indices into the plan's block vector |
| `kernel::Plan::redistribute` | `BTreeMap<MsgId, usize>` — message → part index, computed in `resolve` |
| `kernel::Rendered::Summary::at` | earliest covered message (earliest-cover marker, not a render position — summaries render in the leading zone, D12); `first_seq` stays the provenance anchor |

`copy_of` sits on the part rather than on the fold ops so that no existing
`Op` literal changes shape. A copy is only meaningful inside a decomposition
anyway: a standalone fold that only copies a block would produce a block with
no coverage of its own, which K2 already refuses as
`Defect::UncoveredBlock`.

### 7.2 Reuse of the fold rule

Parts re-attribute material the replaced block currently covers, so the overlap
test had to learn about supersession. `Kernel::check_overlap` now takes
`supersedes: Option<BlockId>` and skips a covering block when it is a declared
child *or* the superseded target; the standalone fold ops pass `None`, a
folding part passes `Some(target)`. Consumed children need no exception: their
coverage was already remapped to the target when they were consumed, so a part
that folds a child's span meets only the target's cover.

### 7.3 Two arguments, stated correctly

**Redistribution is not disposition-driven.** "One cover per message" alone does
not make the intersections disjoint — it only makes the *result* disjoint once
dispositions are applied. The kernel therefore validates pairwise disjointness of
the full intersections *before* any disposition is read, and applies them as
defaults. A disposition that withdraws a message cannot hide an overlap, because
the overlap is refused before withdrawal is considered.

**The invalidation graph cannot cycle.** Consumption edges point from a child to a
parent created later in the same commit; `copied` edges point to blocks that
already existed when the part was resolved; `Decomposed { into }` edges point to
parts created in the same commit. Nothing points backwards into the future of a
chain, and `check_acyclic` walks `children ∪ copied`. Recovery's invalidation is a
monotone least fixpoint over those edges, so it terminates and can only invalidate
the copies, parts and parents of an invalidated block — never an unrelated one.
`reconciliation_drops_copies_with_what_they_copied` loads such a state through
`Kernel::from_state` and reconciles it, and
`a_chain_of_copies_drops_with_the_material_at_its_root` builds a two-edge copy
chain — each hop copies the block the previous hop produced, so the tail reaches
the root's material only through the middle — and shows that rewriting the root
invalidates both copies, both rollups that the parts replaced, and nothing else.

### 7.4 Tests

`tests/frontier.rs` covers the decisions directly: redistribution with
no disposition at all, retired-child copies, frontier containment, overlapping
intersections, withdrawal, refusal to invent or move coverage, empty-frontier
equivalence with `Op::Unfold` (status, accounting, projection, revisions),
shared-anchor rendering in the leading zone (distinct earliest-cover tokens),
second-generation copies, a chain of
copies dropping with the material at its root, a copy read back as the material it
names at both depths and through a behind-summary search, exclusion
closure over copy edges, allocation-free refusal, encoder and recovery round
trips, previous-payload decoding, both reconciliation closures, carried
dispositions, a part covered by a block it consumes rather than by the replaced
block's own material, and multiple exclusions in one proposal. Invariants that changed
shape keep their guard in the suites that owned them: conformance and slice both
now assert that shared anchors *render* in the leading zone while a forged
duplicate earliest-cover (`at`) token is still refused, and discovery asserts
that a hit's anchor moves with `at`.

### 7.5 Store format

`Retirement::Decomposed`, `Block.copied` and `Op::Decompose` are new payload
content, so payload frames carry one more kind (`KIND_PAYLOAD_V2 = 3`) while the
envelope format stays 1.0 (`docs/durable-store.md` §2.2). Old frames keep their
kind and decode exactly as before, through `decode_state_v1`, with `copied`
defaulting to empty; new appends use kind 3; no store is rewritten in place.

### 7.6 Limits

* Parts are new blocks with new identities; the target's `BlockRef` is invalid
  after the commit, and `Retirement::Decomposed` carries the part ids precisely so
  a reader can follow the split without guessing.
* `into` is a record, not a constraint: a part may later be consumed, split again
  or unfolded. Only a missing part (a corrupted block table) is a defect.
* Nothing here makes decomposition hierarchical in the *projection* sense —
  rendering still emits one summary per covered block in the leading zone, so a
  part's summary renders as its own leading-zone entry and never nested inside
  its siblings.

### 7.7 Parts that receive no coverage

D11 redistributes the intersection of the replaced block's current covers with each
part's provenance. That intersection can be empty for a given part, and D11 says
nothing about that case. What the kernel actually does:

* `Kernel::redistribute` hands a message to a part only when the message is both
  currently covered by the replaced block and inside that part's provenance. A part
  that shares no material with the replaced block's current covers therefore gets no
  default for any message.
* An explicit `Disposition::cover` cannot supply the missing coverage either: a
  cover naming a part for a message the replaced block did not currently cover is
  `Defect::FrontierCoverInvented` — the rule D11 states as "dispositions may
  withdraw, but not invent frontier coverage".
* A part that receives no default can still be covered, by consuming a block.
  `resolve_part` delegates a non-copy part to `resolve_fold`, so a part is an
  ordinary fold: it may name its own sources and consume any active block, and
  `claim`'s carry arm maps a message whose accepted cover names a consumed block to
  the part that consumed it. The material a part acquires that way comes from the
  block it consumed; it need not be material the replaced block ever covered, and
  the intersection with the replaced block's covers may be empty while the part is
  fully covered.
* With no default, no consumed block and no admissible disposition, the part's index
  is never claimed, so `check_accounting` refuses the proposal with
  `Defect::UncoveredBlock { index }`.

That refusal is not a frontier rule. It is the block-creation rule of D3 ("a commit
may not *create* a coverless block", restated as an invariant in §3) applied to
parts, and it fires before any ids are allocated. So a part that ends up with
neither a redistributed default nor coverage from a child it consumes in the same
proposal is a coverless block, and the decomposition is refused as a whole,
atomically, exactly as an ordinary fold would be for a block nothing covers.

The D11 redistribution rule above does not settle this case: it constrains *how* the
replaced block's coverage moves — intersections, disjointness, no invention — and
is silent on whether a part that receives none of it must be accepted. The bar
therefore comes from an existing kernel invariant (D3, K2), not from D11, and
should be read that way rather than as a frontier decision D11 endorsed. A caller
that wants coverage-free parts is asking to relax D3, which is a separate decision
and outside this record.

Two neighbouring cases are different and keep their own rules: `parts.is_empty()`
(the empty frontier) is accounting-equivalent to `Op::Unfold`, and
`Retirement::Decomposed { into }` is a record of what the parts were, not a live
claim on coverage.

The refusal is pinned from both sides. In this crate,
`tests/frontier.rs` `a_part_that_takes_nothing_over_is_refused` submits a single
part whose only source is a message the replaced block never covered: the plan is
refused with `Fault::Defect(Defect::UncoveredBlock { index })` for that part's
index, no block or id is allocated and the replaced block stays active, while the
same plan shape with a non-empty intersection commits. On the formal side,
`tests/formal_correspondence.rs`
`empty_intersection_is_refused_and_nonempty_is_accepted` measures the same pair
against the Lean statement `Acp.no_decomposes_of_uncovered`, and
`part_claimed_by_neither_redistribution_nor_a_consumed_child_is_refused` isolates
the unclaimed part behind withdrawn dispositions (external formal probe D17 in
`tests/formal_correspondence.rs`), the legal twin being external formal probe
D16 `child_consuming_part_may_take_nothing_from_redistribution`.

## 8. Invalidation retires, it does not delete (step 2 record)

Reconciliation used to remove invalid blocks from `state.blocks`. Every name that
pointed at a removed block then had to be dropped as well — a `children` entry, a
`copied` edge, a part in a `Decomposed { into }` record, and finally the block that
held that name — so a rewrite that touched one producer could cascade through
blocks whose own provenance had never changed. Deleting also made "this block was
invalidated" indistinguishable from "this block never existed", which is precisely
the difference a caller needs in order to tell over-invalidation from ordinary
retirement.

`Retirement::Invalidated` closes that. A block whose provenance a rewrite
invalidates is **retired in place**: it keeps its id, its sources, its children,
its copies and the epoch it was written in, and only its status changes.

* **What invalidates.** A block is invalidated when its own provenance changed — a
  source that moved, left the history or changed group, or a group whose rewired
  membership no longer matches the block's declared sources — or when a block it
  `children`s, `copied`s, `consumes` or was replaced by (`Decomposed { into }`) is
  itself invalidated. The relation is the same six-arm closure the formal model
  states as `Acp.Invalid` (`docs/evidence/acp-formal-2026-11-03/AcpFormal/Reconcile.lean`),
  and it is computed as a least fixpoint, so a block is invalidated only through a
  chain that actually reaches changed material.
* **Invalidity is durable.** A tombstone is never revived and never re-examined. It
  is seeded into the fixpoint, so a later pass still closes over copy and
  consumption edges that outlive the rewrite that originally caused them.
* **`invalidated` means newly invalidated.** `Reconciliation::Reconciled.invalidated`
  reports the blocks *this pass* retired, not the tombstones earlier passes made;
  `kept` lists every surviving block and excludes tombstones, which are still in
  the table but are no longer part of the live projection. A second reconciliation
  of an unrelated rewrite therefore reports `invalidated: []` — a change from the
  earlier semantics, where the field named every block removed in that pass. Both
  facts are pinned by `tests/frontier.rs`
  `a_second_reconciliation_reports_nothing_newly_invalidated`.
* **A tombstone keeps its epoch, and that is the guard.** It is written in the epoch
  it was accepted in and reconciliation does not re-stamp it, so every reference
  into the new epoch fails with `RefError::WrongEpoch`, `RefError::RetiredBlock` or
  `ProjectionError::CoverOnRetiredBlock`, and `resolve_part` refuses a copy that
  reaches for it with `Defect::ForeignDependency`. Nothing renders it, nothing
  covers it, nothing copies or consumes it — without a separate "invalid" check on
  each route.
* **No surviving block stands on an invalidated one.** Recovery accepts an
  ordinary retired dependency — a child this block consumed, split or unfolded, or
  the parent that consumed it, which never implied invalidity — but refuses *any*
  block that is not itself a tombstone when it names an invalidated block among its
  `children`, its `copied` target, the parent it was consumed by or a part that
  replaced it, with `Defect::DependsOnInvalidated { block, dependency }`. The rule
  is checked for retired blocks as well as live ones: an intermediate still vouches
  for the block that consumed it. That is the one load rule
  deletion used to enforce by absence, and it is what keeps "a surviving block's
  dependencies survive" from the formal locality statements
  (`Acp.not_invalid_copied`, `Acp.reconciled_consumed_parent_live`) true of the
  state a host loads.
* **Locality is over the surviving state.** A block survives exactly when it is not
  invalidated: `b_prime_survives_a_rewrite_that_invalidates_its_producer` builds a
  block whose own sources are untouched and whose producer is invalidated, and shows
  it stays live while both the producer and the rollup that consumed it become
  tombstones.
* **A copy reuses the summary of the block it copies.** A copy stands for that block
  and nothing else, so `Op::Decompose` with `copy_of` requires the part's summary to
  equal the copied block's summary; a different text is refused with
  `Defect::CopySummaryDiffers` rather than silently ignored. Reads follow the copy
  edge transparently: `retrieval::block(copy, Depth::OneTierUp)` returns exactly what
  a read of the copied block returns at the same depth — the same lines, the same
  covers, the same nesting and the same `tier` — because the edge is followed at the
  same depth instead of being flattened to one summary line, and the reported tier is
  the tier of the material the copy names. A copied block is normally retired into the
  rollup the decomposition replaced, and `retrieval::block` refuses retired names, so
  that material has no other readable name in the same epoch: the copy is the readable
  name for it. The copy part may sit at a higher tier than the block it copies — the
  kernel refuses only a lower one — and that wrapper tier is not what a read reports
  (`tests/frontier.rs` `a_copy_is_readable_as_the_material_it_names`,
  `a_copy_must_reuse_the_summary_of_the_block_it_copies`,
  `a_copy_of_a_copy_reads_the_same_material_and_tier`).

### 8.1 Store format

`Retirement` gained a fourth tag: `0 = Unfolded`, `1 = Consumed`, `2 = Decomposed`,
`3 = Invalidated`. Nothing else in the payload changed, so the per-frame kind
(`KIND_PAYLOAD_V2`) is unchanged and older frames decode exactly as before; a store
written by an earlier build simply never contains a tombstone because it could not
produce one.

### 8.2 Tests

`tests/frontier.rs` covers the shape directly: B′ surviving an invalidated producer,
a live block naming a retired intermediate, recovery refusing a live block, a
retired block and a retired copy that each name a tombstone, recovery accepting a
retired intermediate whose consumer survives (the control), a copy of an
invalidated block being invalidated while the
unaffected chain stays live (control and cascade in one case), a copy refusing a
summary of its own, a second pass reporting nothing newly invalidated, and the two
consumption shapes of K3 — a block consumed by two parents, and a retired parent
naming a live child.
`tests/exclusion_state_machine.rs` now samples `Op::Decompose` alongside folds,
ranges, block actions and rewrites, and carries a copy edge in its provenance walk,
so the exclusion invariant is enforced through decomposed states too.

## 9. Presentation views are a bounded lease (step 5 record)

A view is the only thing a caller can cite, so it has to outlive the projection that
produced it — but it is not durable evidence, and it is stored in the accepted state.
Before this step nothing ever removed one: each `issue_view` or `issue_render_view`
inserted an entry, `reconcile` cleared both maps, and that was the only release. A host
that issues a projection per proposal therefore grows the payload by one view per
proposal, and each view carries the whole history's items, content included, so the
growth is views × history rather than history. The state is also journaled, so the same
factor multiplies the journal.

The cap is `kernel::MAX_RETAINED_VIEWS = 8`, counted across named views and rendered
views together. `Kernel::retain_recent_views` runs at the end of both issue paths, sorts
the retained ids and drops the oldest until at most eight remain. Eight is a budget, not a
cache size: a host needs the projection it is currently showing and the base view its
next proposal cites, and a handful of those in flight for concurrent work; a log of every
projection it ever displayed is exactly the durable cost this step removes.

What eviction costs is a capability, and that cost is explicit rather than silent. A
message reference carries the view it was issued from, and validation resolves that
view's items: a reference citing an evicted view is refused with
`RefError::UnknownView(view)`, and the caller issues a fresh view. Nothing re-resolves the
slot against a newer projection, so a position can never drift under a re-used id — the
refusal is the one a caller already handles for any view it does not hold. Block
references are unaffected: a `BlockRef` carries a store, incarnation, epoch, block id,
anchor and summary version, and no view id at all, so no cap can invalidate one.

A prepared candidate is not a lease on the views it was shown. `Kernel::prepare`
records the base view and every `(view, message)` pair the candidate cited — fold
sources, both `FoldRange` endpoints, decomposition part sources and exclusions — in a
`Presented` witness that lives inside `Prepared`. The witness has no public
constructor: a caller may hold a candidate and hand it back, but only `prepare` can
write into it, so it cannot vouch for a reference the kernel never checked. `accept`
still refuses a candidate when the epoch, history revision or kernel revision moved, and
those fences are exactly what makes the witness sound: issuing a view changes neither,
so between prepare and accept the only thing that can have happened is our own eviction.
A candidate whose base view or cited projection was evicted in that interval therefore
commits, and a candidate holding no witness — one whose reference was never checked, or
one whose view the caller never had — is still refused with `RefError::UnknownView`.

`Selection` reports the same disappearance as movement rather than quietly replanning:
`Selection::staleness` answers `SelectionStaleness::ViewDropped(view)` when the kernel
no longer holds the projection the span was read from, whatever the cause — eviction, a
reconcile, or a view the host never had.

What eviction does not change:

- Ids are burned, not reused. `next_view` is part of the encoded state and
  `Kernel::from_state` also lifts it above both retained maps, so a recovery can never
  hand out an id that an evicted view used to hold.
- Every retained view keeps the epoch it was written in, and `reconcile` still clears
  both maps at once, so a cap never spans a rewrite: either every view is pre-rewrite or
  none is.
- The store format is unchanged. The payload already carried both maps; this step only
  bounds their size, so a journal or state written before it decodes unchanged. A state
  that arrives holding more than the cap — a legacy payload, or a forged one — is
  trimmed to the newest eight by `Kernel::from_state` before it is accepted, so it stays
  readable instead of being refused.
- Eviction is deterministic — oldest ids first, rendered and named counted together — so
  recovering the same bytes yields the same retained set and the same equality checks.

The lease is enforced in two places, and they are deliberately different. Recovery
*trims*: `Kernel::from_state` accepts an oversized state and keeps the newest
`MAX_RETAINED_VIEWS`, so a payload written before this rule stays readable. The write
gate *refuses*: `DurableHost::durably_record` and `Host::durably_record` run
`journal::check_candidate`, which answers `DurabilityError::OversizedPresentation {
retained, cap }` for a candidate over the lease. That asymmetry is the point — the
write side controls what this build makes durable and has no reason to widen the lease,
while the read side must not brick a store it can still understand. `check_candidate`
also refuses a state whose `views` or `rendered` map files a presentation under a
`ViewId` its own `id` field does not carry (`Defect::PresentationKeyMismatch`): a
presentation is addressed by its filing key, so such a pair would answer a reference
with another view's material.

Tests: `src/kernel.rs` keeps the boundary (exactly the cap, one more, both issue paths,
newest always retained), a reference into an evicted view refused with `UnknownView`, the
bounded table surviving `encode_state`/`decode_state` and `Kernel::from_state`, and an
oversized recovered state trimmed to the newest leases. `tests/frontier.rs` shows a
prepared fold surviving the eviction of its base view, a prepared fold citing an evicted
projection, a prepared decomposition whose part sources cite an evicted named view, the
mirror case where the cited view is older than the base and only it is evicted, and a
candidate citing a view that was already gone being refused with `UnknownView`.
`tests/policy.rs` shows an evicted projection reported as `ViewDropped` rather than
fresh.

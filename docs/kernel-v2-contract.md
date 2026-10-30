# Kernel v2 — reversible lifecycle, rendered binding, modular policy

Status: **binding for this branch** (`feat/kernel-reversible-lifecycle`). It extends
`docs/contract.md` (C1–C6 unchanged) and supersedes the "deliberately not
implemented" list in `docs/compression-slice.md`. Where this document and the
TypeScript reference disagree, this document wins and the reference behaviour is
recorded as a rejection with its reason.

Evidence is cited as `path:line` against this tree and against
`billion-context` at `44067a5b` (`kernel/src/...`).

## 0. What was missing

The slice kernel can fold a span, account for it, and render it. It cannot:

| Gap | Evidence |
|---|---|
| restore anything | no `Op` other than `Fold`/`FoldRange` (`src/kernel.rs:137-144`) |
| fold a summary | `check_overlap` reads direct covers only (`src/kernel/fold.rs:125-132`), and a range cannot name a block (`RangePoint` absent) |
| keep an earlier block across a later commit | `accept` replaces `accounting` wholesale (`src/kernel.rs:696`); a host must restate every disposition and a restated `retain` silently drops the earlier block's covers (`docs/compression-slice.md:162-173`) |
| bind a proposal to what the model saw | `issue_view` presents history messages only (`src/kernel.rs:545-579`); summaries have no reference |
| retire a block | blocks are immutable and permanent (`src/kernel.rs:93-100`) |
| identity-fence a recovery | no store/incarnation in code; `docs/recovery-contract-spec.md` is normative but unimplemented |
| decide *when* to fold | `tier` is carried, never chosen (`docs/compression-slice.md:125-126`) |

## 1. Decisions

### D1 — The rendered projection is a first-class immutable view

`Kernel::issue_render_view(history)` returns a `RenderView`: an ordered list of
slots, each a `RenderSlot::Message` (a `MsgRef`-carrying message slot) or a
`RenderSlot::Summary` (a `BlockRef`-carrying summary slot with the covered ids and
its anchor). Slot labels are presentation (`m00001`), never identity: the same
rule the kernel already applies to history views (`src/kernel.rs:64-73`).

Why: the model reasons about what it was shown. Today the only addressable thing
is a history message, so a summary "the model saw" cannot be named, and a range
that starts after a summary silently means something different than the model
intended. The reference solves this with `resolveBlockSpan` over `mNNNNN`
numbers (`kernel/src/refold.ts:22-44`, `kernel/src/block-map.ts`) — numeric
span arithmetic on refs. We reject that: numbers are per-projection, so
arithmetic on them is exactly the stale-reference class the epoch/view model
exists to prevent (`src/kernel.rs:64-86`).

Consequence: range endpoints become `RangePoint::Msg(MsgRef) |
RangePoint::Block(BlockRef)`, and every block-scoped op carries a `BlockRef`.

### D2 — Block identity is allocated once and survives every transition

A block is `(epoch, BlockId)`. `BlockId` is allocated at acceptance from
`next_block` and never reused (`src/kernel.rs:676-688`). A block has a status and
a restoration flag:

```
Active ──Restore──▶ Active+restored ──Refold──▶ Active (summary replaced, restored cleared)
  │                      │
  │                      └──Unfold──▶ Retired{Unfolded}
  └──consumed as a child──▶ Retired{Consumed(parent)}
```

* `Restore` is the reference's `markBlockRestoredInline`
  (`kernel/src/decompress.ts:252-270`): the flag flips, the block stays active and
  covers the same messages, no reference moves. The kernel records that the host
  surfaced this block's content; it does not change the projection.
* `Refold` is the reference's refold-in-place (contract `E10`): same identity,
  same sources, same children, same tier unless re-declared, summary replaced,
  `restored` cleared, `refolds` incremented. Eligibility mirrors
  `kernel/src/refold.ts:51-94` — the block must be restored, and so must every
  active ancestor, because a summary inside an unrecovered summary is not
  something the model can rewrite.
* `Unfold` is the inverse of fold and is new (the reference has
  `deactivateBlock`, `kernel/src/decompress.ts:62-100`, but no proposal-level
  operation): the block retires, its covers are withdrawn and the messages render
  verbatim again. Provenance is kept, so the ids stay burned and an audit can
  still see what was folded.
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
predicate, `src/kernel.rs:417-435`):

* one message has at most one cover (structural: one map entry);
* an active block has at least one cover, a retired block has none;
* a cover names an active block of this epoch that transitively represents the
  message (existing `check_cover`, `src/kernel.rs:456-470`).

### D4 — Nested folds are declared, not inferred

A range or source list may consume active blocks, but only explicitly: the op's
`children` is the complete set of blocks the new summary replaces.

* A block whose span lies inside a range and is not named is
  `RangeError::UnnamedBlockInSpan` — the reference silently swallows it
  (`resolveBlockSpan` widens; `kernel/src/compress.ts` treats covered ids as
  consumed), which is the "one summary quietly replaced by another" failure the
  slice exists to prevent.
* A named child whose span is not inside the range is
  `RangeError::BlockOutsideSpan`.
* A block may be consumed by at most one parent, ever (identity, not membership).

Why explicit: provenance is declared, not derived, in this kernel
(`docs/contract.md` C3), and a parent's summary is only meaningful if the caller
said which summaries it stands on.

### D5 — Proposal atomicity is unchanged, and now covers block actions

`prepare` stays pure; `accept` revalidates and mutates only after every check
passes (`src/kernel.rs:619-706`). The candidate becomes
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
  to be unsound (`docs/recovery-contract-spec.md` §2, `tests/conformance.rs`
  on PR #1).
* `RollbackSeq(u64)` — the durable commit position, with a floor the host
  supplies from outside the log. `RecoverError::RollbackDetected` when the
  durable state sits below the floor.

`MsgRef` and `BlockRef` carry `(store, incarnation)`. Validation order is
store → incarnation → epoch → view → content/order (`docs/recovery-contract-spec.md`
A3). Recovery adopts the recovered state verbatim (A1), writes nothing (A5), and
re-identifies the kernel only after the checks pass; the identity is persisted by
the next commit, which is why the floor can only ever lag, never lead (§7).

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

### D8 — Budget, nudge and tier are policy, and pinned to measured values

`budget::NUDGE_GROWTH_TOKENS = 50_000` (flat, window-independent) is the
reference's measured contract (`billion-context/AGENTS.md`, KDD 8: growth floor
== cap == 50 000; percentage gates were removed after #379/#380). It is a
constant here, not a re-derivation. Token estimation is `chars / 4` with an
explicit `Estimator` value so a host can swap it; nothing in the kernel's
correctness path depends on it.

### D9 — Summary trust is unchanged

Summaries are host/model-authored data (`docs/contract.md` §2). The kernel checks
structure — non-blank, not the source text, not the source text of the block it
refolds — and nothing else. `refolds` is recorded so an audit can see how many
times a summary was replaced, not to certify any of them.

### D10 — Rendered slot labels are not references

`mNNNNN` and the render view's slot order are display. A `MsgRef`/`BlockRef`
carries epoch, view, identity, order token and content (and store/incarnation);
a string never resolves (`src/kernel.rs:64-73`, kept).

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
| consume a block twice | `Defect::DuplicateChild` |
| fold a span containing an unnamed active block | `RangeError::UnnamedBlockInSpan` |
| fold a span with a named child outside it | `RangeError::BlockOutsideSpan` |
| fold a span overlapping a committed cover not consumed by this op | `RangeError::OverlapsCommitted` |
| cover a retired block | `ProjectionError::CoverOnRetiredBlock` |
| block reference with the wrong store | `RefError::WrongStore` |
| block reference with the wrong incarnation | `RefError::WrongIncarnation` |
| block reference whose anchor moved | `RefError::AnchorMoved` |

## 3. Invariants (accepted state always satisfies)

* **I1** One cover per message; covers name active blocks of the current epoch.
* **I2** Every retired block has 0 covers. An active block that nothing covers is
  inert, not corrupt: an explicit `retain` withdraws coverage while every message
  keeps its own disposition, so the block is never rendered and never loses
  content. A commit may not *create* a coverless block (`Defect::UncoveredBlock`).
* **I3** No block is consumed twice; the block graph is acyclic and every
  dependency resolves (`validate_provenance`, unchanged).
* **I4** A block's `sources` are exactly the messages its summary replaced
  directly; its transitive coverage is `sources ∪ children*`, which is what
  `check_cover` verifies.
* **I5** `tier` is monotone along consumption: a parent's tier is strictly
  greater than every child's tier when the policy assigns one
  (`tiers::next_tier`), and the kernel only checks that a re-declared tier is
  not lower than a child's.
* **I6** Rendering is a pure function of accepted state plus history, and every
  bound message appears at exactly one position (`render` tests).
* **I7** Acceptance is all-or-nothing across blocks, actions and accounting.
* **I8** Recovery adopts, never derives; identity is written, not remembered.
* **I9** Every reference carries store, incarnation, epoch, view, identity, order
  and content; none is reconstructed from a display string.
* **I10** No message id, block id or view id is reused within a session.

## 4. Module map after this phase

```
src/lib.rs            ids (u64 and u128 families)
src/history.rs        authoritative history, epochs, rewrites, groups
src/kernel.rs         views, refs, blocks, ops, prepare/accept, projection checks
src/kernel/fold.rs    range resolution, nested-fold rules, render, render views
src/journal.rs        payload/commit log, durability gate, recovery
src/identity.rs       StoreId/Incarnation/RollbackSeq, RecoveryPoint, RecoverError
src/policy.rs         pinning, recent tail, fold candidates -> ProposalDef
src/budget.rs         estimator, growth, nudge threshold
src/tiers.rs          tier assignment
src/retrieval.rs      read-only block expansion
src/rollout.rs        transcript -> history
src/bin/acp-fold-demo.rs   host adapter over the above
```

`identity.rs` keeps the recovery surface out of `kernel.rs`, which stays about
the state machine; `journal.rs` uses it.

## 5. Residual limitations (recorded, not hidden)

1. **Durability is still an in-memory typed log.** It models ordered append and
   an atomic commit gate, not `fsync`, torn sectors or cross-process fencing. A
   file-backed journal needs a byte codec for `State`; that codec is the next
   real increment and is deliberately not faked here.
2. **One-shot nested folds** are two commits (D5 residual).
3. **`render` is O(history)** and allocates every string; the render view is a
   snapshot, not a cache.
4. **No summariser.** Policy selects; the host writes text.
5. **Retrieval does not re-enter the projection.** Expanding a block returns
   text for the host to surface; it does not create a new view or mark anything
   (the reference's `collectBlockContent` is read-only for the same reason,
   `kernel/src/decompress.ts:158-221`).
6. **Multi-writer fencing is out of scope** (`docs/recovery-contract-spec.md`
   §12). The commit-revision gate is single-writer.
7. **Tier is advisory.** The kernel rejects a parent tier lower than a child's
   only when the policy declares tiers; nothing derives behaviour from it yet.
8. **`render` is not cached in the authoritative state.** A `RenderView` is stored
   when the host asks for one (`issue_render_view`) and is immutable; the kernel
   still renders from history on every call, and it does not reuse a previous
   render view even when nothing changed.
9. **One journal diagnostic is coarse** (`src/journal.rs:225`, see §7.1): a
   payload followed by a non-commit record can report `expected == found` when
   the declared revision matches what the position should hold. Fail-closed
   behaviour is unaffected; the message stays until the byte codec lands.

## 6. As built (stage 2–3 record)

Everything above is implemented on `feat/kernel-reversible-lifecycle` except the
limitations in §5. The discriminating tests, by claim:

| Claim | Test |
|---|---|
| sequential independent folds keep earlier coverage | `tests/lifecycle.rs::carry_preserves_earlier_coverage_across_independent_folds` |
| an explicit retain withdraws coverage without losing content | `tests/lifecycle.rs::an_explicit_retain_withdraws_coverage_but_never_content` |
| block identity survives restore and refold | `tests/lifecycle.rs::refold_replaces_the_summary_in_place_and_keeps_the_identity` |
| a retired id is never reused | `tests/lifecycle.rs::a_fold_cannot_reuse_a_retired_block_id` |
| nested fold redirects covers to the parent | `tests/lifecycle.rs::a_nested_fold_retires_the_child_and_redirects_its_covers` |
| a rollup needs no new material | `tests/lifecycle.rs::a_rollup_may_consume_blocks_without_new_material` |
| a range that hides a block must declare it | `tests/lifecycle.rs::a_range_that_spans_a_block_must_declare_it` |
| restore/refold survive a crash | `tests/lifecycle.rs::a_durable_lifecycle_survives_a_crash_between_restore_and_refold` |
| a capability does not outlive its incarnation | `tests/lifecycle.rs::a_second_crash_does_not_revive_a_capability_from_the_first` |
| one block cannot be consumed and acted on in one plan | `tests/lifecycle.rs::consuming_and_acting_on_one_block_in_one_proposal_is_rejected` |
| a damaged log does not invent a revision it never held | `tests/conformance.rs::damage_before_the_first_committed_pair_does_not_invent_a_revision` |
| a nested summary still renders when its material is unbounded | `src/retrieval.rs::tests::a_child_without_a_binding_position_still_renders` |
| recovery refuses reuse, foreign stores and rollback | `tests/lifecycle.rs::recovery_refuses_the_incarnation_that_issued_the_capabilities`, `…another_store`, `…behind_the_floor_it_already_observed` |
| what the model saw stays citable | `tests/lifecycle.rs::a_render_view_freezes_what_the_model_saw_and_stays_citable` |
| unfolding stands every message again | `tests/lifecycle.rs::unfolding_stands_every_message_again_in_the_next_render_view` |

What this resolved from `docs/contract.md` §8 (unresolved design decisions):
restoration (item 4) now has a lifecycle and an invariant, and reference
lifetime (item 7) is decided by the `BlockRef`/`MsgRef` scope tuple plus the
incarnation fence. Still open there: pinning default (item 1), tool structure
(item 2), rewrite continuity (3 — partially: `carry` covers the projection, not
the capability), budget acceptance (5, now host policy in `budget`), persistence
boundary (6), summary trust (8, unchanged by D9).

Suite: 15 lib + 59 conformance + 28 lifecycle + 29 slice = 131 tests; 48/48
mutants killed (`mutants.sh`, evidence in `MUTATION-EVIDENCE.log`).
`cargo run --bin acp-lifecycle-demo` prints the lifecycle end to end
(`src/bin/acp-lifecycle-demo.rs`); the host adapter carries the same transitions
over the line protocol (`demo/codex-live/project/src/main.rs`, `{"type":"lifecycle"}`).

## 7. Review round (first blind review, commit `05ea6d0`)

`judge.first-review` returned `result: FINDINGS`, `ship_decision: null` on a
byte-identical fixture of `05ea6d0` (`system/Meta/reports/acp-rust-v2/fixtures/`).
No correctness defect was found in the reviewed code; the findings were
documentation and diagnostics, and are remediated here:

| finding | severity | remediation |
|---|---|---|
| FR-1 README contradicted the shipped modules and test counts | medium | README rewritten: counts 131, lifecycle/modules/identity sections, layout |
| FR-2 mutation evidence stopped at M36 and covered only the v1 suite | medium | `mutants.sh` now runs four targets, M37–M48 added, `MUTATION-EVIDENCE.log` regenerated |
| FR-3 `PayloadMismatch` reported `expected == found` before the first committed pair | low | `expected`/`found` became `Option<CommitRev>`; `damage_before_the_first_committed_pair_does_not_invent_a_revision` |
| FR-4 retrieval aborted when a nested child had no binding position | low | `retrieval::nested` accepts consumed children; anchor falls back to the tail |

Residual limitation of the review itself: the review profile could not execute
`cargo test` (shell denied), so the suite result in that round is dispatcher-run
evidence, not reviewer-run. The re-verification on this hash is recorded in §6.

### 7.1 Re-verification of the remediation (commit `7bcdb5b`)

A second, targeted review read a byte-identical fixture of `7bcdb5b`
(`fixtures/tree-7bcdb5b`, MANIFEST with per-file sha256) and returned
`DONE-WITH-DEVIATIONS`: **FR-1 RESOLVED, FR-2 RESOLVED, FR-3 RESOLVED, FR-4
RESOLVED, no new defect of the same class.** It reached that from static reading
and cited the deciding lines (README.md:10-12, 28-31, 421-444; journal.rs:191,
217; retrieval.rs:99-112; the tests at conformance.rs:944-956 and
retrieval.rs:192-212). Its own caveat is honest and is carried here: `shell` was
denied again, so the 131-test pass and the 48/48 kill run remain
dispatcher-executed evidence, not reviewer-executed.

One accepted residual (diagnostic, not a recovery hazard): at
`src/journal.rs:225` a payload followed by a non-commit record reports
`expected == found` when the payload declares exactly the revision that position
should hold. Recovery still fails closed, and the interleaving case is covered by
`tests/conformance.rs` (`swap_kind`), but the message is uninformative about
*why* that position is damaged. Fixing it means separating "the revision is
wrong" from "the record after the payload is not its commit"; that is a codec
concern, and it is deferred with the file-backed journal rather than patched with
a message change.

# folder-core API reference

This page describes the public modules of the `folder-core` crate at v0.1.0. The
[README](../README.md) has the short version. The crate root is `src/lib.rs`, and
module paths below are under `src/`. Where a rule is a contract, a fact the code
must keep, the section says so; where it is a test, it names the test.

## Model

Identities, deliberately independent (`src/lib.rs`, `src/kernel.rs`, `src/identity.rs`):

- `Epoch` — one history generation. A rewrite opens a new epoch; an epoch is
  never reused, so a reference from an older generation can never bind.
- `HistoryRev` — advances on append **and** on rewrite. Not a view identity.
- `ViewId` + `View` — a view binds the ordered `ViewItem`s that were actually
  presented (`id`, `seq`, content, group) together with the epoch and history
  revision it was cut from. Display spelling (`m00001`) is compatibility only and
  never resolves to anything (`display_spelling_is_compatibility_only`,
  `unknown_view_is_not_resolvable_by_display_string`).
- `CommitRev` — orders accepted host/kernel bindings, including rewrite
  transitions. Not a message or view count.
- `BlockId` — allocated once per compressed span, never recycled; a retired block
  stays retired (see *Reversible lifecycle*).
- `StoreId` / `Incarnation` / `RollbackSeq` — host namespace, per-recovery
  lifetime, and monotone rollback floor. `Incarnation` is never derived from
  remembered state, which is what makes a restored log unable to revive an
  abandoned capability.

`MsgId`/`Seq` are history-scoped; `Seq` (1-based position) is reassigned by a
rewrite, so a moved message is observably reordered.

## Protocol

```
prepare(history, proposal)  -> Prepared   (mutates nothing)
accept(history, prepared)   -> Committed { commit_rev } | Duplicate { commit_rev } | NoOp
host.accept(prepared)       -> additionally appends payload + commit records
reconcile()                 -> explicit rewrite reconciliation or rejection
```

- `prepare` validates the committed-prefix binding, resolves every reference
  exactly, checks provenance/ordering/group integrity and disposition
  accounting, and returns a candidate. It writes nothing: no block ids, no view
  ids, no revisions (`prepare_mutates_nothing`).
- `accept` requires the captured epoch, history revision and kernel revision to
  still match, then **re-derives** the candidate from the history and refuses
  drift — the host never gets to commit bytes the kernel did not produce
  (`a_candidate_altered_after_validation_is_not_committed`).
- Epoch fencing is checked *before* the idempotency record: a proposal whose token
  was committed in an older epoch is rejected (`EpochMismatch`), never answered
  with its old receipt. The historical receipt remains readable through
  `Kernel::receipt`, which is observational and authorises nothing
  (`a_committed_proposal_from_an_older_epoch_is_rejected_not_receipted`).
- Repeating an acceptance of an identical proposal in the *same* epoch returns its
  receipt (`Duplicate`) and moves no revision; reusing the token for a different
  candidate is a typed rejection (`TokenReused`).
- A no-op proposal returns `NoOp` without advancing anything.
- Acceptance advances `kernel_rev` and `commit_rev` exactly once and records the
  **accepted projection** (`State::accounting`) — the disposition of every bound
  message as of the current commit. `Kernel::projection()` rebuilds the current
  projection from committed state (`Ok(None)` before the first commit), so no
  reader has to guess which past proposal still describes today's view
  (`accepted_projection_is_explicit_and_survives_recovery`). A rewrite that
  invalidates coverage leaves an explicit gap and `projection()` returns
  `Err(Unaccounted)` instead of presenting a stale claim
  (`a_rewrite_that_invalidates_coverage_leaves_an_explicit_gap`).

### View issuance

A view is published only over a selection that resolves completely and is
strictly ascending; an unknown identity or an out-of-order entry rejects the
whole request with a typed error, allocates no view id and presents nothing
(`a_view_selection_with_an_unknown_identity_is_rejected_atomically`,
`a_view_selection_out_of_history_order_is_rejected_atomically`).

### Append safety

The binding is the exact committed history prefix (`Vec<Message>`), so an append
that leaves every bound message identical (id, seq, content, group) keeps the
binding valid *and* keeps issued references resolvable. A prepared candidate
nevertheless becomes stale: it was validated against a history revision that no
longer exists, and must be re-prepared and re-validated
(`an_unrelated_append_invalidates_the_prepared_candidate_but_not_the_reference`).

`History::restore(epoch, rev, next_id, items)` rebuilds a history from facts a host recorded. `next_id` is
the first identity never given out, so the identities of dropped messages stay spent. It refuses facts that
no appends and rewrites lead to (`HistoryError::Unrestorable`), and its cost follows the items. It does not
say that a kernel is bound to the result: `Kernel::check_binding` does. The binding holds the next identity
too, so a history that restarts below it is refused (`BindError::IdentityDiverged`).

Group binding is immutable: a published group is complete, so appending a late
member is refused at the API (`append_grouped` → `GroupError::GroupExtended`)
and detected structurally if a host bypasses it
(`a_published_group_cannot_be_extended_by_appending`). A late tool result is
therefore a rewrite, not an append.

### Rewrite

`rewrite` reassigns order tokens, opens a new epoch, and invalidates old
references and pending proposals. `reconcile` keeps a block only when its exact
ordered source list still matches in identity, order token, content **and** group
membership, and when its child blocks survived; otherwise it is invalidated and
the caller must re-project — by folding the corrected span again, or by
restating every surviving message as retained with no block at all, which
commits because the accounting it produces differs from the accepted one.
Consumption is an edge with two ends: a parent is invalidated when a child it
consumed is, and a retired child is invalidated when the block that consumed it
is, because a retired block names its consumer and that name cannot outlive the
block. Dropping the parent alone would leave a retired child pointing at a block
that no longer exists — the shape recovery refuses.
Inserting unrelated content between two retained sources, reordering, changing
content under an unchanged id, or changing grouping each invalidate the block. Rewriting back to earlier bytes resurrects
nothing (`aba_rewrite_back_to_identical_bytes_resurrects_nothing`). A truncated
input window is not evidence of deletion
(`truncated_history_cannot_certify_deletion`).


## Durability model

Two layers, one protocol.

`src/journal.rs` is the in-memory reference model: a `Vec` of

```
Record { seq, torn, kind: Payload { state } | Commit { commit_rev } }
```

with an atomic commit gate. Its medium is an infallible `Vec`, so it assumes
per-record atomicity and cannot fail *between* its two pushes. It is a simulation
of crash behaviour and the normative description of the semantics, not a
durability mechanism.

`src/store/` is the file-backed store: the same protocol over a real file.

* A 36-byte versioned preamble carries the format version, reserved flags and the
  owning `StoreId`, checksummed as a whole. An unknown version is reported as an
  unsupported format, not as corruption; non-zero flags and a foreign `StoreId`
  are refused before any record is interpreted.
* Records are framed as a 16-byte header (magic, body length, kind, zeroed
  reserved bytes) plus body, with CRC-32 over the header and the body, so a torn
  or spliced record cannot be read as a shorter valid one.
* `State` has one canonical encoding: fixed little-endian widths, no varints,
  maps in strictly ascending key order (the decoder refuses out-of-order or
  duplicate keys), explicit option tags. Encoding a decoded state reproduces the
  same bytes.
* Append is payload write → `sync_data` → commit write → `sync_data`, and only
  then does `accept` return. A commit frame can never exist without its payload,
  and the commit is durable before the caller learns it happened.
* An optional rollback floor lives in its own file, replaced by temp file +
  `fsync` + `rename` + directory `fsync`, and it may only move forward, only
  after the commit it names is durable.

`DurableHost` and `Host` produce equal states at every step
(`durable_host_matches_the_in_memory_host_commit_for_commit`), so the durable
store adds framing, synchronisation and a floor without changing what a commit
means.

Recovery in either layer replays payload/commit pairs and requires, for every
pair, that the payload's own `commit_rev` equals the commit record's revision and
that commit revisions are contiguous. A record is tolerated as a torn *tail* only
when nothing frame-shaped follows it; damage anywhere inside a committed prefix
fails closed (`DamagedPrefix`, `PayloadMismatch`), never silently regressing to an
older state. A payload whose commit decision never landed is an uncommitted
candidate: recovery discards it, and the next append truncates it to the last
commit boundary rather than leaving two payloads before one commit.

The commit boundary is all-or-nothing across both layers. Acceptance and
reconciliation mutate a *staged* kernel copy and publish it only after the append
returned `Ok`, so a rejected or failed write leaves the in-memory kernel
byte-identical and the durable position at the previous commit
(`durable_host_matches_the_in_memory_host_commit_for_commit`,
`injected_payload_sync_failure_commits_nothing`). Recovery closes the other half:
a tail payload whose commit decision never landed is discarded, so the two layers
agree again after a restart. Either rule alone would leave a gap; together they
are what "restart yields exactly one complete state" rests on.

**Established on a real filesystem:** truncating a journal at every byte offset
recovers one of the committed states, never a hybrid
(`truncation_at_every_frame_boundary_recovers_one_of_the_committed_states`); a
payload without its commit recovers the previous commit
(`a_payload_without_its_commit_recovers_the_previous_commit`); damage inside the
committed prefix is refused
(`damage_inside_the_committed_prefix_fails_closed`); an unknown record kind with a
valid checksum is refused explicitly
(`an_unknown_frame_kind_with_a_valid_checksum_is_refused_explicitly`); a foreign
store and a foreign payload are refused; recovery performs no write
(`recovery_writes_nothing`); and a process that calls `abort()` after a durable
accept recovers that commit in a fresh process
(`a_process_that_aborts_after_a_durable_accept_leaves_recoverable_state`).

**Simulated only:** every claim about a *failed* write or sync comes from injected
faults (`FaultPoint`), which prove the program's error handling and the order of
its calls, not what the medium does.

**Argued, not measured:** payload-before-commit `sync_data` ordering means a power
loss can only cost the tail; directory `fsync` is taken to have its POSIX
meaning; and a single `write` of a frame is never assumed atomic. Writers take an
advisory `flock` on a sidecar lock file; it covers one host and one mount, and it does
not stop a writer that opens the journal path directly. The test suite here does not
exercise power loss, device removal or a privileged namespace, so none of that is
observed by it. CRC-32 is
integrity, not authentication: a writer who can modify the file can forge a
self-consistent history, which still has to pass `Kernel::from_state` and the
identity checks.

Two mechanisms make the store scale, both under the same protocol rather than
beside it.

* **Streaming recovery** (`src/store/stream.rs`). One pass over the file in file
  order hands each record to a sink; `Journal::read_latest` and
  `DurableHost::recover` keep only the last committed state
  (`LatestSink` + `CommittedChain`), so peak memory is a constant multiple of
  one decoded state (5.52–5.58× measured across 2 to 1002 records) instead of
  the whole file and every payload in it. At 250 commits the read pass alone
  peaks at 5.52× the state and the host that adopts its result adds 0.02×, so the
  multiple is read-pass work, not adoption. The
  materialising reader (`Journal::read`, `RecordsSink`) still exists for tests and
  callers that want the records, and runs through the same framing code, so there
  is one scan implementation and not two
  (`the_streamed_scan_agrees_with_the_log_at_every_truncation` compares them at
  every byte offset of a real journal).
* **Checkpoint replacement** (`Journal::compact`). The journal is rewritten as a
  single committed pair holding the current tip: write `<path>.compact.tmp`,
  `fsync`, read it back and require it to decode to exactly that state at exactly
  that revision, `rename` it over the journal, reopen, then sync the directory.
  Before the rename the journal is untouched; after it both the old inode and the
  new file hold the same committed state, so an interruption anywhere in between
  is state-preserving. Compaction is refused for any state that is not the
  durable tip (`NotTheTip`), which is what makes "compaction cannot drop an
  acknowledged commit" a property of the API rather than of the caller's
  discipline. It is manual: nothing decides *when* to compact. Its own memory
  peak is higher than recovery's — 7.90× the state, measured at 250 commits —
  because it holds the encoded tip, the re-read temporary file and the records it
  verifies.

Neither changes what a commit means: a checkpoint carries the whole `State`,
including the incarnation and the spent-lifetime ledger, so a compaction cannot
revive a recovered-away capability, and it does not move `commit_rev`, so the
floor keeps fencing. What is still open is discussed in `docs/durable-store.md`
§7: compaction is manual, a checkpoint is a snapshot rather than a segment
rotation (there is no replay from an older snapshot), and recovery memory is a
constant multiple of the decoded state (5.52–5.58× measured) rather than a
constant, while the file's length no longer sets it.

[`docs/durable-store.md`](durable-store.md) is the reference for the wire
format, the recovery classification rule, the full evidence boundary and the
residual limitations (manual compaction only, no segment rotation,
no cross-process lock beyond the advisory sidecar lock, no authentication, device flush semantics assumed,
trusted-assembler surface unchanged).


## Compression slice

The first compression vertical slice is in: explicit-range folding with a
caller-supplied summary, complete source accounting at acceptance, and a
model-visible rendering, driven end to end from a Codex rollout transcript.
Full fold rules and residual limitations: [`docs/kernel-v2-contract.md`](kernel-v2-contract.md).

- `Op::FoldRange { range: FoldRange { start, end }, .. }` composes with the
  existing `Op::Fold`; `Fold` keeps its explicit source list and meaning.
- `prepare` rejects a reversed, non-contiguous, already-covered or
  group-splitting range, and a summary that is blank or is the source text
  (`RangeError`, surfaced as `Fault::Range`).
- `accept` refuses a proposal that forgets, duplicates or invents a disposition
  (`Fault::Commit(CommitError)`) *before* mutating state.
- `Kernel::render(&history)` returns the model-visible `Vec<Rendered>`: every
  covered block's summary once, in the single leading summary zone (ascending
  `BlockId` / commit order) ahead of the unfolded verbatim messages, retained
  messages verbatim, omitted messages gone with their reason still on record,
  and messages appended after the commit rendered verbatim. A summary's `at`
  is its earliest-cover provenance marker, not its render position
  ([`docs/kernel-v2-contract.md`](kernel-v2-contract.md) D12).
- `Kernel::render` refuses a history from a later epoch
  (`ProjectionError::StaleEpoch`): a rewrite has to be reconciled first, and an
  invalidating rewrite withdraws the summary instead of printing it.
- `src/rollout.rs` reads a Codex rollout JSONL (`response_item` messages and
  paired tool calls via `call_id`); `src/bin/fold-demo.rs` runs the whole
  loop and prints machine-checkable `OK` / `FAIL` lines:

```
cargo run --offline --bin fold-demo -- \
  --transcript demo/codex-rollout-sample.jsonl \
  --summary demo/summary.txt \
  --append "Thanks - now summarize the tool output briefly."
```

`demo/codex-rollout-sample.jsonl` is a short synthetic fixture in the real
schema, so the demo runs without an out-of-tree transcript.

## Reversible lifecycle

A fold is no longer one-way. [`docs/kernel-v2-contract.md`](kernel-v2-contract.md)
records the decisions (D1–D12), the block lifecycle and the invariants; the code
implements them:

- **Block identity is allocated once** — `(epoch, BlockId)` — and never reused.
  `BlockStatus` moves `Active → Retired(Unfolded | Consumed(parent))`; retired
  blocks keep their provenance and are never rendered, covered or consumed again.
- `Op::Restore` marks a block *restored* (`Block.restored`): eligibility for
  in-place refolding. Restoration does not change what the model sees — expand it
  with `retrieval::block`.
- `Op::Refold` replaces the summary of a restored block **in place**: same id, same
  covers, same anchor, `restored` cleared, `refolds += 1`; the tier may rise, never
  fall (`Defect::TierRegression`).
- `Op::Unfold` retires a block and stands its messages again; the id stays retired
  forever (`a_fold_cannot_reuse_a_retired_block_id`).
- **Nesting is declared, never inferred**: a range that contains an active block
  must name it in `children` (`RangeError::UnnamedBlockInSpan`), and a named child
  must lie inside the range (`BlockOutsideSpan`). A consumed child's covers are
  redirected to the parent.
- `Disposition::carry(msg)` preserves the coverage already accepted for a message,
  so a second, independent fold no longer silently withdraws the first one's
  summary; an explicit `retain`/`cover`/`omit` still overwrites it.
- `Kernel::issue_render_view` freezes what the model saw into a `RenderView` with
  `MsgRef`/`BlockRef` capabilities; those stay citable after later folds, and slot
  labels (`m00001`, `b00001`) are presentation only.


## Modules outside the kernel

The kernel is authoritative over accepted state and calls none of these:

- `src/policy.rs` — `next_fold(history, view, keep_recent) -> Option<FoldCandidate>`:
  the oldest foldable run, never cutting into the recent tail, never spanning a
  message the projection hides, and never splitting a group.
- `src/budget.rs` — `estimate_tokens` (`CharsPerToken` via `div_ceil(4)` — ceil division; no float rounding), `view_tokens`, `over_budget`,
  `nudge_due_with(threshold, ..)`, the growth gate with the threshold passed in by
  the caller. The kernel carries no default threshold.
- `src/tiers.rs` — `SUMMARY`/`ROLLUP`/`ARCHIVE`, `deeper`, `for_children`.
- `src/selection.rs` — `select(kernel, history, render_view, policy)`: one advisory
  span beyond the oldest prefix, with its binding recorded and the kernel's own range
  rules restated rather than bypassed; `Selection::proposal` turns it into a
  `ProposalDef` the kernel still has to accept. Optional — `next_fold` remains the
  prefix default. See [`docs/advisory-selection.md`](advisory-selection.md).
- `src/retrieval.rs` — `block(kernel, history, id, Depth::OneTierUp | Full)`: a
  read that expands a summary without mutating the kernel.

### Host compression settings

`src/settings.rs` is the typed form of a subset of the policies `docs/contract.md` §6
calls host-owned rather than invariants: the growth gate and its floor
(`max(min_growth_floor, ceil(min_growth_ratio × nudge_growth_tokens))`), the per-tier
mass thresholds, the pressure band and the
pressure-benefit floor — plus the existing `SelectionPolicy` a host already threads
into `selection::select`. It is values and pure predicates: no parser, no file, no
dependency, and nothing in the kernel reads it.

It is not a mirror of §6. Opening-message pinning, summary-length limits, nested
compression depth or tier ceilings, refold eligibility and tool-exchange handling stay
with the host or the structural rules — they are not counters a caller hands in. The
§6 recency and minimum-benefit policy areas are represented across `Settings` and
`SelectionPolicy`, and the units matter: `keep_recent` counts recent *render slots*,
not messages or tokens (token-granular recent protection is not modelled), while
`SelectionPolicy::min_release` plus `min_pressure_benefit_tokens` / `_ratio` supplies
the minimum-benefit gates.

This crate defines the input surface, not the values: there is no
`Settings::default()` and no named profile, so an adapter owns its own defaults and
its own config loading, and no unexamined regime can drift into a host's loop. A
caller names every field:

| field | meaning |
| --- | --- |
| `nudge_growth_tokens` | flat growth gate, in estimated tokens |
| `min_growth_floor`, `min_growth_ratio` | floor `max(floor, ceil(ratio × nudge))` |
| `tier_nudge_tokens` | per-rung pending-mass thresholds, keyed by `tiers` constants |
| `max_context_pressure` | usage share at which the pressure band starts |
| `min_pressure_benefit_tokens`, `.ratio` | benefit floor `max(tokens, round(ratio × window))` |
| `selection` | the `SelectionPolicy` handed to `selection::select` |

`budget::nudge_due_with(threshold, ..)` takes its threshold from the caller. A host
that sets `nudge_growth_tokens` and `min_growth_floor` to the same value, with a zero
`min_growth_ratio`, gets the same gate through `Settings::nudge_due`.

Shares are `Ratio` values — a numerator and denominator in lowest terms, compared by
cross-multiplication in `u128` — so a share boundary is decided exactly instead of
through a float. Thresholds are inclusive on both sides (`pending >= threshold` and
`pending / window >= share`), the growth floor rounds up because the growth it gates
is an integer, and the benefit share rounds half up to the nearest token. Cadence
state, an emergency threshold, truncation and prompt text are host state or host
text and are deliberately not modelled.


## Newer modules

These three modules were added after the first prototype. They are advisory: each one
reads kernel state and returns a plan or a verdict. The kernel still validates every
plan through the ordinary `prepare` and `accept` path, so none of them can commit.

### `src/economic.rs`: which range is worth folding

`plan_economic(kernel, history, view, &EconomicPolicy, &walls, estimator)` returns the oldest
group-safe run of eligible messages whose estimated mass reaches
`EconomicPolicy::fold_range_tokens`, or the reason no fold is due.

- `EconomicPolicy` has three fields: `fold_range_tokens` (the threshold and the size a
  plan aims for, compared with `>=`), `fold_keep_tail_tokens` (the newest mass that
  is never folded), and `min_messages` (the fewest messages a range covers, compared
  with `>=`; a run short of it is passed over for the next run). It has no `Default`.
- The result is `EconomicPlan::Due(Box<Selection>)`, which goes to
  `Selection::proposal`, or `EconomicPlan::NotDue(...)`:
  - `NotDue::BelowThreshold { found, needed }`: no run reaches `fold_range_tokens` by
    mass. `found` is the largest run's mass, because a fold cannot span two runs.
    This is the mass refusal only.
  - `NotDue::TooFewMessages { found, needed }`: some run reaches the mass, but no range
    over it holds `min_messages`. `found` is the message count of the largest such run,
    and `needed` is `min_messages`. The mass is not the reason.
  - `NotDue::NothingEligible`: no message is eligible.
- Eligibility, runs and group handling follow the rules in the module comment: a
  message the view does not show verbatim, a message under an accepted cover or
  omission, a message inside an active block, an excluded message, and a message in
  the protected tail are all ineligible, and an ineligible message ends a run.
- `walls` names messages the host cannot let a fold cover, such as a row it cannot address.
  They are ineligible too, so a run the host would refuse does not hide the runs behind it.
- A view from another epoch or revision is refused with the same `SelectionError`
  values `selection::select` returns.
- Tests: `tests/economic.rs`.

### `selection::rollup_when_due`: the gate for merging blocks

`rollup(kernel, history, &RollupPolicy)` proposes one level up: the first group of
adjacent live blocks, at most `RollupPolicy::max_children` of them. `rollup_when_due`
adds a host gate, and joins only blocks of one tier: a group ends where the tier changes.

- `RollupGate` holds `thresholds` (absolute pending mass per tier, in estimated
  tokens) and `tier_mass_share` (a `Ratio` of the view's tokens that the children's
  tier must hold). Both comparisons are inclusive. `leaf_tier` is the tier the host
  stores its first summaries at; that tier is judged by `t1`, the next by `t2`. A tier
  with no threshold is never due.
- The result is `RollupDue::Due(Rollup)` or a refusal that carries its numbers:
  `NoCandidate`, `BelowThreshold { tier, mass, threshold }`,
  `BelowShare { tier, mass, view_tokens, share }`, or `UnnamedTier { tier }`. The
  refusal reported is the first candidate group's, so a host can log why a merge was
  held back.
- A group that is not due does not end the scan; the next group is tried.
- `RollupPolicy::max_children` below two means no rollup at all.
- Tests: `tests/rollup_mass.rs`.

### `src/reestablish.rs`: a fold planned against an older history

A fold is planned at one history revision, a summary is written in the background,
and meanwhile the host may append. The kernel refuses the old proposal with
`StaleHistory`, and that refusal is kept. This module offers an explicit second step
instead:

- `Detached::of_span(kernel, history, &Selection)` and
  `Detached::of_rollup(kernel, history, &Rollup)` capture a `Detached` record when the
  fold is planned. Its `FoldId` names the fold by store, epoch, planned revision, tier,
  exact ordered sources, and the children with their refold counts. It is structural
  data, not a hash. A `Selection` and a `Rollup` each record the store they were cut
  from. Capture refuses a span (returns `None`) from another store, or one whose
  selection is not fresh against the supplied history and kernel, or whose captured
  records differ from the material the plan recorded. `of_rollup` returns
  `Result<Detached, CaptureError>`: `WrongStore` for another store, `ChildrenDiffer`
  when a child's refold count, summary text or covered messages differ, and `Malformed`
  for a rollup whose parallel lists disagree. Appended rows are tolerated only after
  capture, by `reestablish`.
- `Detached::reestablish(kernel, history, ProposalId, base_view, summary)` returns a
  fresh `ProposalDef` on the current view, but only when every fact still holds. It
  refuses with a `ReestablishError` that names the failed rule and message or block:
  `WrongStore`, `EpochChanged`, `AlreadyApplied` (an earlier attempt already committed
  these sources, so a late duplicate must not commit), `UnknownBaseView`, `NotInView`,
  `SourceMissing`, `SourceMoved`, `SourceNotContiguous`, `ContentChanged`,
  `SourceExcluded`, `SourceDispositionChanged`, `GroupExtended`, and the child-block
  checks (`ChildMissing`, `ChildRetired`, `ChildRefolded`, `ChildCoverageMoved`).
  Summary checks (`EmptySummary`, `SummaryIsSourceText`) and `TierExhausted` are
  reported the same way.
- The result still goes through `prepare` and `accept`. A fence that the old proposal
  met is not loosened here.

## Default numbers

The crate does not ship default values for host policy. This is the rule, and the
exceptions are listed because a reader will find them in the code:

- No economic or budget default exists. `EconomicPolicy`, `RollupGate`, `Settings`
  and `TierThresholds` have no `Default`, so a caller must name every figure.
- `SelectionPolicy` and `RollupPolicy` have no `Default`. Their structural counts
  (`keep_recent`, `min_covered`, `min_release`, `max_children`) are written out by the
  caller at every construction site, as the adapter does. Two is the smallest
  `min_covered` that saves anything, and two is the smallest `max_children` a rollup
  can have; `min_release: 0` proposes every span that passes the structural rules.
- `kernel::MAX_RETAINED_VIEWS` is `8`, the number of presentation views the kernel
  keeps before it drops the oldest. It is a bound on kernel state, not a policy
  figure, and it is a constant rather than a parameter.
- `discovery::DEFAULT_LIMIT` is `64`, the number of hits a discovery query returns unless the
caller asks for more.

Adding a new default economic figure to the crate is a change to this section and to
CONTRIBUTING.md, not a silent edit.

## Durability and identity

`src/identity.rs` implements the split from
[`docs/recovery-contract-spec.md`](recovery-contract-spec.md):
`StoreId(u128)` namespaces a host, `Incarnation(u128)` is an opaque per-recovery
lifetime that is never derived from remembered state, and `RollbackSeq(u64)` is an
optional external floor. `Host::bootstrap_with` / `Host::recover` /
`Host::recovery_point` are the fenced surface; recovery checks store, then
incarnation reuse (`IdentityReuse`), then the rollback floor, adopts durable state
verbatim, and **writes nothing** to the log. Durable views survive the restart
([`docs/recovery-contract-spec.md`](recovery-contract-spec.md) §8, R10): they stay loadable
so a host can still read what the model was shown, but every reference inside them
carries the dead incarnation and fails `WrongIncarnation`. `Host::recover` is the only fenced restart entry point — there
is no two-argument variant that keeps the old lifetime, because that hands the host
back the capabilities the crash was supposed to kill. The *unfenced* constructors
are still public and are the trusted-assembler surface recorded in
`docs/kernel-v2-contract.md` §5.12: `Kernel::from_state` over a caller-supplied
`State` (whose fields, like `Host`'s, are public), `Kernel::state()`,
`Kernel::with_identity` / `Kernel::new`, `Host::bootstrap` and
`Host::bootstrap_with`, and `Log`'s mutators together with its public `records`
field and the public fields of `Record`. They close accidental reuse, not forgery.

The ledger of dead lifetimes lives in durable state (`State.spent`), so it can only
fence lifetimes that were *written*. Recovery may not write, so a lifetime adopted
and then lost to a crash before its first commit leaves no record, and the next
recovery cannot refuse it: minting a fresh identity per recovery is the host's
obligation, stated in `docs/kernel-v2-contract.md` §3 and pinned by
`tests/findings.rs::an_adopted_lifetime_is_only_fenced_once_it_is_written`.


## Explicit limits

- Selection/projection *metadata* only. No summaries are generated and no
  token accounting exists, so "compression quality" is out of scope by design.
- Views are source-binding snapshots, not the exact model-visible bytes. If a
  host reformats what it presents, the reformatting must be inside the approved
  binding or trigger revalidation.
- The binding stores the history itself, not a locator: recovery can prove the
  prefix because the prefix is present. A locator design would need separately
  guaranteed immutable backing.
- Group extension by append is unsupported (immutable complete groups). Pending
  tool exchanges are not modelled.
- View ids are session-scoped capabilities, not durable authority: after
  recovery previously issued views are not resolvable, and an ephemeral view
  issuance does not by itself mutate accepted state. A view issued only in memory
  can therefore have its id reused after a crash for a different selection. One
  nuance: an in-memory view is part of the kernel state a later accepted change
  carries into its payload, so a view can become as durable as the next accepted
  commit even though view issuance alone commits nothing.
- Equality is exact structural equality, not a hash. It detects drift and
  accidental corruption; it is not a defence against a malicious writer.
- **Store identity is carried, not derived.** Every message and block reference
  and every render view carries `store: StoreId` and `incarnation: Incarnation`,
  and the scope check (`Kernel::check_scope` in `src/kernel.rs`) refuses a
  foreign one with `RefError::WrongStore`. What remains open is *provenance of the
  identity itself*: `Kernel::new` uses the fixed pair `StoreId(0)`/`Incarnation(0)`, and
  nothing derives a store id from the durable bytes, so two stores bootstrapped
  through the default issue equal references and validate each other's
  (`documented_boundary_cross_store_refs_collide_without_a_store_id`). Isolating
  stores, imports, backups or rollbacks therefore requires a caller-supplied
  identity on both sides — supported through `Kernel::with_identity` and
  `Host::bootstrap_with`, not enforced by the kernel. View fencing over a live
  recovery lifetime is the other half of that gap; both remain open, under the
  recovery identity rules in
  [`docs/recovery-contract-spec.md`](recovery-contract-spec.md).
- `Host::reconcile` records a rewrite transition durably. A reconciliation attempt
  before a rewrite is a *verdict*, not a durability failure: it returns
  `Reconciliation::Rejected(NotARewrite)` with `None` and writes no journal record
  (`a_reconciliation_attempt_without_a_rewrite_is_reported_and_writes_nothing`).
- Recovery validates the committed projection against the same predicate
  acceptance applies: a record whose accounting points at a block the payload no
  longer contains, claims a block that does not (transitively) represent the
  message, or carries a disposition for a message outside the committed binding
  fails closed at load
  (`recovery_rejects_a_committed_projection_that_dangles`,
  `recovery_rejects_coverage_by_a_block_that_does_not_cover_the_message`,
  `recovery_rejects_accounting_for_a_message_outside_the_binding`). Gaps stay
  legal: a rewrite that invalidated coverage still recovers and still reports the
  gap (`recovery_accepts_pinned_coverage_and_a_legal_post_rewrite_gap`).


## Breaking changes in this work

Before v0.1.0 the crate was not published (`folder-core`, `publish = false`), so these
changes were recorded rather than versioned. v0.1.0 is the first public release, and
later changes will be versioned:

- `Host::recover` takes `(RecoveryPoint, History, Log, Incarnation)`; the
  two-argument restart is gone (it kept the dead lifetime).
- `BlockRef` gained `summary_version`, so a capability minted before a refold no
  longer authorises the block.
- New variants: `RefError::{SummarySuperseded}`, `Defect::{TierBelowChild,
  RefoldLimit, LifetimeUnrecorded}`, `RecoverError` unchanged in shape but now
  reachable from a lifetime that was abandoned rather than merely repeated.
- `State` gained `spent`; `tiers` gained `for_children_checked`.
- `identity::adopt` is no longer public: adopting a lifetime is only safe after
  `identity::check` has refused every lifetime the store has spent, and
  `Host::recover` is the fenced route into a recovered kernel (the unfenced
  constructors listed above remain, deliberately). The privacy is guarded by a
  `compile_fail` doctest, which fails if the function is exported again.


## Layout

```
src/lib.rs        opaque identity newtypes, StoreId/Incarnation/RollbackSeq
src/history.rs    authoritative host history: append, grouped append, rewrite
src/kernel.rs     views, references, binding, prepare/accept/reconcile, accounting
src/kernel/fold.rs  explicit-range folding and the model-visible rendering
src/identity.rs   recovery identity: RecoveryPoint, fencing checks, adoption
src/journal.rs    typed log, recovery, Host (durable commit boundary)
src/store/        file-backed store: codec, frames, file, floor, streamed recovery
src/policy.rs     compression policy: which run to fold next (pure)
src/budget.rs     token estimation, budget headroom, nudge growth (pure)
src/tiers.rs      summary/rollup/archive tier arithmetic (pure)
src/selection.rs  advisory span selection and rollup selection, incl. rollup_when_due (pure)
src/economic.rs   advisory range planner by token mass (pure)
src/reestablish.rs  re-establish a detached fold against an appended history (pure)
src/settings.rs   typed host settings: input surface only, no defaults (pure)
src/retrieval.rs  read-only expansion of a summary to one tier up or full
src/discovery.rs  read-only description of what a projection discloses
src/rollout.rs    Codex rollout JSONL reader (JSON values, records, grouping)
src/bin/fold-demo.rs  end-to-end fold/commit/render/continuation driver
src/bin/lifecycle-demo.rs  fold/restore/refold/unfold/rollup transcript
examples/store_scale.rs  file-backed store scale harness (measurement, not a guard)
tests/                 integration suites; each file names what it discriminates
demo/codex-rollout-sample.jsonl  demo/summary.txt
mutants.sh             mutation check (see verification.md)
docs/contract.md
docs/advisory-selection.md
docs/kernel-v2-contract.md  docs/recovery-contract-spec.md
```

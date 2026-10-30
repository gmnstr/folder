# acp-rust — transactional ACP kernel prototype

Smallest executable prototype of the *transactional* half of an ACP (agent
context protocol) kernel correctness contract: identity epochs, durable store
identity, model-view identities fenced per recovery incarnation, commit
revisions, append-safe reference validation, rewrite reconciliation/invalidation,
and a crash-recoverable host/kernel binding.

`std`-only Rust. No dependencies. No compression policy, no wire adapter, no
provider delivery, no filesystem code.

- `docs/contract.md` — the language-independent contract this prototype
  implements (claims C1–C6, the prepare→validate→accept protocol, epochs and
  rewrites, and the discriminating test matrix).
- `REPORT.md` — what survived, what had to change, and what the contract does not
  state but needs.
- `docs/assessment.md` — the shorter engineering assessment: verdict by scenario,
  remaining gaps, and limits.

## Build and test

```
cargo test
```

Observed with `cargo 1.99.1` / `rustc 1.99.1`: `test result: ok. 67 passed; 0
failed` (library 0 tests, one integration binary with 67).

All tests live in ONE integration binary, `tests/conformance.rs`, and need no
files outside this directory, so the compiled binary is self-contained:

```
cargo test --no-run --message-format=json | grep -o '"executable":"[^"]*"'
<that path> --list
<that path> --test-threads=1
```

## Mutation check (do the tests discriminate?)

`./mutants.sh` disables exactly one guard at a time, runs the suite, prints the
catching tests, and restores `src/` from a pristine copy. Observed: **33/33
mutants killed**, no survivor:

| mutant | disabled guard | caught by |
|---|---|---|
| M1 | committed prefix not compared | `identity_alone_does_not_authorise_changed_content` |
| M2 | epoch not fenced in binding check | `rewritten_epoch_rejects_old_references` |
| M3 | group growth on append allowed | `a_published_group_cannot_be_extended_by_appending` |
| M4 | presented view content not compared | `two_views_over_one_history_do_not_alias_even_with_colliding_display_slots` |
| M5 | unaccounted message accepted | `unaccounted_message_is_rejected` |
| M6 | duplicate acceptance not detected | `duplicate_acceptance_…`, `competing_proposals_…`, `retry_after_acknowledgement_loss_…` |
| M7 | stale history accepted | `an_unrelated_append_invalidates_the_prepared_candidate_but_not_the_reference` |
| M8 | candidate not re-derived at accept | `a_candidate_altered_after_validation_is_not_committed` |
| M9 | non-monotone source order allowed | `sources_must_be_declared_in_history_order` |
| M10 | payload/commit revision mismatch accepted | `missing_payload_or_swapped_payloads_are_rejected` |
| M11 | any torn record treated as tail | `torn_or_damaged_interior_record_fails_closed` |
| M12 | materialisation treated as commit | `crash_at_every_record_boundary_…`, `torn_tail_…` |
| M13 | epoch not fenced on accept (receipt wins) | `a_committed_proposal_from_an_older_epoch_is_rejected_not_receipted` |
| M14 | current projection hides gaps | `a_rewrite_that_invalidates_coverage_leaves_an_explicit_gap` |
| M15 | load accepts a dangling coverage entry | `recovery_rejects_a_committed_projection_that_dangles` |
| M16 | retained + omitted accepted | `a_retained_message_cannot_also_be_omitted` |
| M17 | view skips an unknown identity | `a_view_selection_with_an_unknown_identity_is_rejected_atomically` |
| M18 | view keeps an out-of-order entry | `a_view_selection_out_of_history_order_is_rejected_atomically` |
| M19 | rejected reconciliation still journals | `a_reconciliation_attempt_without_a_rewrite_is_reported_and_writes_nothing` |
| M20 | reconcile forgets accepted accounting | `a_rewrite_that_invalidates_coverage_leaves_an_explicit_gap` |
| M21 | accept drops coverage accounting | many (it breaks the accepted-projection invariant) |
| M22 | accept publishes the kernel before the durability gate | `host_accept_rejected_by_the_durability_gate_does_not_advance_the_in_memory_kernel` |
| M23 | reconcile publishes the kernel before the durability gate | `host_reconcile_rejected_by_the_durability_gate_does_not_advance_the_in_memory_kernel` |
| M24 | load skips the coverage predicate | `recovery_rejects_coverage_by_a_block_that_does_not_cover_the_message` |
| M25 | load accepts accounting outside the binding | `recovery_rejects_accounting_for_a_message_outside_the_binding` |
| M26 | recovery skips the history/binding check | `recovery_rejects_a_history_that_contradicts_the_committed_binding`, `recovery_rejects_a_history_that_is_shorter_than_the_committed_binding` |
| M27 | `validate_ref` ignores the store | `cross_store_references_are_rejected_even_with_identical_bytes` |
| M28 | `validate_ref` ignores the incarnation | `references_from_a_previous_incarnation_are_rejected_after_restart`, `recovery_with_a_matching_point_and_floor_…`, `retry_after_acknowledgement_loss_…` |
| M29 | recovery accepts another store's log | `recovery_rejects_a_log_written_by_a_different_store` |
| M30 | recovery ignores the incarnation floor | `recovery_refuses_to_lower_the_incarnation`, `a_stale_recovery_point_voids_the_fence_instead_of_detecting_the_rollback` |
| M31 | recovery keeps the recovered incarnation | five, including `recovery_with_a_matching_point_and_floor_…` |
| M32 | `persist_fence` stages without recording | `restart_without_an_intervening_commit_…`, `capabilities_minted_before_the_fence_was_persisted_…` |
| M33 | `persist_fence` returns the pre-bump point | `restart_without_an_intervening_commit_recovers_after_the_fence_is_persisted` |

Mutants are targeted by exact **source markers**, not line numbers: the harness
aborts loudly if a marker is missing or matches more than one line, and escapes
`&`/`\` in replacements, so a source shift or a sed metacharacter cannot turn a
mutant into a different mutation. The harness edits and restores `src/` in place —
run it in a scratch copy of the crate.

## Model

Six identities, deliberately independent (`src/lib.rs`, `src/kernel.rs`):

- `StoreId` — a host-owned namespace, allocated once at bootstrap and carried by
  every capability. It is not derived from position or content, so two stores
  bootstrapped from identical bytes are still distinguishable. The crate does not
  generate it: `Host::bootstrap(store, history)` takes it, which keeps this
  deterministic and dependency-free, and makes uniqueness a stated host
  obligation rather than a hidden assumption.
- `Incarnation` — one run of one store. `Kernel::new` starts at `Incarnation(1)`
  and every recovery opens the next one, so a capability minted before the crash
  never matches afterwards.
- `Epoch` — one history generation. A rewrite opens a new epoch; an epoch is
  never reused, so a reference from an older generation can never bind.
- `HistoryRev` — advances on append **and** on rewrite. Not a view identity.
- `ViewId` + `View` — a view binds the ordered `ViewItem`s that were actually
  presented (`id`, `seq`, content, group) together with the store, incarnation,
  epoch and history revision it was cut from. A view id alone is not identity:
  ids restart after recovery, so identity is `(incarnation, view id)`. Display
  spelling (`m00001`) is compatibility only and never resolves to anything
  (`display_spelling_is_compatibility_only`,
  `unknown_view_is_not_resolvable_by_display_string`).
- `CommitRev` — orders accepted host/kernel bindings, including rewrite
  transitions. Not a message or view count.

`MsgId`/`Seq` are history-scoped; `Seq` (1-based position) is reassigned by a
rewrite, so a moved message is observably reordered. A reference carries the
store, the incarnation, the epoch, the presenting view and the message identity:

```rust
MsgRef { store, incarnation, epoch, view, id, seq, content }
```

`Kernel::validate_ref` checks them in that order — store, incarnation, then the
existing epoch/view/content/order checks — and reports the first two separately,
as `RefError::ForeignStore { expected, found }` and
`RefError::StaleIncarnation { view, issued, current }`. A host can therefore tell
"another store", "minted before the last restart" and "different epoch" apart
without inspecting the ref's payload.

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
the caller must re-project. Inserting unrelated content between two retained
sources, reordering, changing content under an unchanged id, or changing
grouping each invalidate the block. Rewriting back to earlier bytes resurrects
nothing (`aba_rewrite_back_to_identical_bytes_resurrects_nothing`). A truncated
input window is not evidence of deletion
(`truncated_history_cannot_certify_deletion`).

## Durability model (this is a simulation — read it before trusting anything)

The durable substrate is a typed in-memory log (`src/journal.rs`), not a file:

```
Record { seq, torn, kind: Payload { state } | Commit { commit_rev } }
```

Recovery replays payload/commit pairs and requires, for every pair, that the
payload's own `commit_rev` equals the commit record's revision and that commit
revisions are contiguous. A record is tolerated as a torn *tail* only when it is
the last record or its commit decision is; damage anywhere inside a committed
prefix fails closed (`PayloadMismatch`), never silently regressing to an older
state. A payload whose commit decision never landed is an uncommitted candidate
and is discarded.

Crash injection is by truncation (before payload, payload only, payload+commit,
between records), tearing a record interior, removing a payload or a commit,
swapping payload kinds, and rewriting the tail. Recovery yields exactly one
complete state per boundary — never a hybrid
(`crash_at_every_record_boundary_recovers_exactly_one_complete_state` covers all
eight record boundaries of a log with three accepted commits).

The commit boundary is all-or-nothing across both layers. Acceptance and
reconciliation mutate a *staged* kernel copy and publish it only after the gate
has appended both records, so a rejected gate (a log that does not end at the
kernel's revision, i.e. a commit decision lost by the medium) leaves the
in-memory kernel byte-identical and the log unextended
(`host_accept_rejected_by_the_durability_gate_does_not_advance_the_in_memory_kernel`,
`host_reconcile_rejected_by_the_durability_gate_does_not_advance_the_in_memory_kernel`).
This is what makes "restart yields exactly one complete state" true even when the
process keeps running after a failed write: the publish rule keeps the two layers
equal in memory, and the recovery rule (a tail payload whose commit decision never
landed is an uncommitted candidate and is discarded) keeps them equal across a
medium that loses the second record. Either rule alone would be enough to leave a
gap; together they are what the invariant rests on. Here the medium is an
infallible in-memory `Vec`, so the gate cannot fail *between* its two pushes —
which is a property of this prototype, not of a real disk.

**Recovery fences by identity, not by trust.** `Host::recover(point, history, log)`
takes a `RecoveryPoint { store, incarnation_floor }` and refuses, before adopting
anything:

- `RecoverError::ForeignStore { expected, found }` — the recovered state names a
  different store, which is a wiring error, not a stale capability;
- `RecoverError::IncarnationRegressed { durable, floor }` — the recovered
  incarnation is *below* the persisted floor, i.e. an older log was restored over
  this one. Every counter inside such a log agrees with itself, so the floor is
  the only evidence outside the restored bytes.

`RecoveryPoint::first(store)` is floor `Incarnation(0)`; `Host::recovery_point()`
returns the point describing the running kernel. A recovery that passes both
checks adopts the recovered state, keeps the existing binding check, and enters
`max(recovered, floor).next()` — a *new* incarnation, which is what fences
capabilities minted before the crash even though their view ids are reissued. A
durable view from an older incarnation stays loadable (it is history); a durable
view naming another store is damage and fails closed as
`Fault::Defect(Defect::ForeignViewStore { .. })`
(`recovery_rejects_a_durable_view_cut_in_another_store`).

**The new incarnation has to be recorded, or it is not an identity.** Recovery is
read-only and the bump lives in memory, so two restarts from an unchanged log both
open `Incarnation(2)`, both reissue `ViewId(1)`, and a capability abandoned at the
first restart validates in the second — `(incarnation, view id)` repeats itself.
The mirror-image failure is a host that persists a point the log never saw: the
floor then outruns the durable incarnation and the *next* restart is refused as
`IncarnationRegressed`. The host obligation is therefore ordered:

```
recover(point, history, log) -> persist_fence() -> persist the returned point -> issue capabilities
```

`Host::persist_fence()` records the state it just opened — incarnation included —
through the same payload/commit pair as any accepted proposal, and returns the
point that is *now* durable, so a persist-worthy point cannot be obtained from
anywhere else. A host that accepts work before its next restart needs no fence: a
commit records the whole state too, and `a_commit_after_recovery_also_persists_the_incarnation`
pins that. `recovery_point()` stays an accessor, and its doc comment says which
writes make its value safe to persist.

**What this does not establish:** per-record atomicity is *assumed*, not
achieved. There is no `fsync`, no `rename`, no O_DIRECT, no device cache
behaviour, no torn-sector reasoning, no checksum, no authentication, no DB
isolation and no cross-process fencing. Real durability requires an additional
argument about record framing, `fsync` ordering and device semantics that this
prototype deliberately does not make.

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
  recovery a pre-crash reference no longer validates (`StaleIncarnation`), and an
  ephemeral view issuance does not by itself mutate accepted state. A view issued
  only in memory is lost, and its id is reissued after a crash for a different
  selection — harmless because identity is `(incarnation, view id)`, but it is
  harmless *only while the incarnation is recorded*: the host must call
  `persist_fence()` (or commit) before the next restart, or the second restart
  reopens the same incarnation and the same view id and the abandoned reference
  validates again. The id alone identifies nothing either way. One nuance: an
  in-memory view is part of the kernel state a later accepted change carries into
  its payload, so a view can become as durable as the next accepted commit — and
  `persist_fence()` records the views issued before it, which makes them durable
  but still fenced.
- Equality is exact structural equality, not a hash. It detects drift and
  accidental corruption; it is not a defence against a malicious writer.
- **Two guarantees, two mechanisms.** *Stale-reference fencing* — a capability
  minted in one recovery never validates in another — needs only that the
  incarnation be unique per recovery; the preferred default for the contract is a
  **random host-supplied identity**, which is unique without a durable counter and
  survives any restore. *Rollback detection* — refusing a log older than the host's
  last durable state — is the stronger, **optional** guarantee, and needs a floor
  kept **outside** the backup set and never rolled back. This prototype implements
  the counter variant, so it delivers the first across restarts but not across a
  restore, and it refuses a random floor rather than accepting one; the split is
  stated in
  [`docs/store-identity-and-view-fencing.md`](docs/store-identity-and-view-fencing.md) §7.
- **Store identity is host-supplied, not host-enforced.** `StoreId` is a namespace
  the host allocates and persists; the kernel rejects a capability from another
  store (`RefError::ForeignStore`) and a log from another store
  (`RecoverError::ForeignStore`), but two hosts that both claim `StoreId(1)` are
  indistinguishable. Ids are namespacing, not authentication.
- **The incarnation floor lives outside the log, by necessity.** A value stored
  inside the log is restored *with* the log and detects nothing, so a host that
  never persists a point cannot detect a rollback — it can only detect a foreign
  store. The point to persist is the one `Host::persist_fence()` returns, never a
  point read from a running kernel that has not recorded its incarnation: the
  floor would outrun the log and the next legitimate restart would be refused as
  `IncarnationRegressed`. Fencing detects a rollback whose point the host did
  **not** roll back with the log; it does not prevent the rollback. Restore the
  point together with the log and the fence is void: the restored incarnation
  repeats, and a capability minted after the snapshot validates once the restored
  view counter catches up to the id it names
  (`a_stale_recovery_point_voids_the_fence_instead_of_detecting_the_rollback`).
  That is not a defect the kernel can fix — the restored world is byte-identical
  to one where the abandon never happened. Rollback *detection* is the optional
  guarantee and needs a floor kept outside the backup set
  ([`docs/store-identity-and-view-fencing.md`](docs/store-identity-and-view-fencing.md) §7).
- **Persist-before-publish is host policy, not kernel behaviour.** A view that
  must survive a crash has to be made durable by the host before it is exposed;
  the kernel does not journal view issuance, and holds the view to be a
  session-scoped capability by default. See
  [`docs/store-identity-and-view-fencing.md`](docs/store-identity-and-view-fencing.md)
  for the option matrix and the implementation record.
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

## Structural gate

`slop-gate` (v0.7.2, pinned in the workflow) runs on every pull request against a
baseline artifact built from `main`. Policy is strict: every rule blocks, and
structural erosion is capped at 50% of total function mass
(`.slop-gate.toml`). It is deterministic and model-free — it complements
`cargo test` and the mutation check, and replaces neither.

Erosion is a ratio, not an absolute count: it is the share of AST mass sitting in
functions at cyclomatic complexity above 10. This tree sits at **38.38%**
(166 functions, 1,872.4 total mass, 718.6 in high-complexity functions), so the
50% cap holds with room for ordinary changes rather than only for no-op diffs.
Adding a check without splitting the function that carries it will still trip
`function-mass` (limit 80.0, delta 20.0) before erosion moves much.

Those figures come from a baseline artifact built at the current `main`:

```sh
slop-gate index --ref HEAD --output /tmp/index.json
slop-gate check --base <base-sha> --head HEAD --index /tmp/index.json
```

`check` reads *revisions*, not the working tree: to gate an uncommitted change,
snapshot it first (`git stash create` yields a commit sha without moving any ref)
and pass that sha as `--head`.

**The policy is not part of a pull request.** `slop-gate` reads
`.slop-gate.toml` from the working tree, so a change that both weakened the rules
and added a dense function would otherwise pass under its own weakened policy.
The workflow therefore refuses any pull request that touches `.slop-gate.toml`
and restores the base revision's copy before checking, so the enforced rules
always come from `main`. Reproduced both ways: with the guard, a weakened policy
is refused and a dense function fails with
`error[function-mass]: new function mass 84.00 exceeds limit 80.00`; without it,
the same change reports `no findings`.

What the gate cannot defend is the workflow file itself — a pull request that
edits `.github/workflows/slop-gate.yml` runs its own edited logic. That needs
branch protection requiring review on `.github/**`, which is a repository
setting and not something this file can assert.

## Layout

```
src/lib.rs        opaque identity newtypes (store, incarnation, epoch, view, …)
src/history.rs    authoritative host history: append, grouped append, rewrite
src/kernel.rs     views, references, binding, prepare/accept/reconcile, accounting
src/journal.rs    typed log, recovery point, Host (durable commit boundary)
tests/conformance.rs
mutants.sh
docs/contract.md  docs/assessment.md  docs/store-identity-and-view-fencing.md
```

## Provenance

The contract in `docs/contract.md` was derived behaviorally from `acp-kernel`
0.0.170 (`ranxianglei/billion-context`, commit `09a5b5b777feb78081b2a5d429d9826b333aa79c`)
— from its API, design documents, implementation and test suite — and is not a
translation of its TypeScript source. This crate implements the transactional
subset of that contract; no reference source code is copied here.

`acp-kernel` is MIT-licensed with an additional attribution term. Nothing in this
repository is derived at the source level from it; if you build a product on both,
check that license separately.

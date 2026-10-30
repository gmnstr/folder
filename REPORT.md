# Contract survival report — transactional ACP prototype

Subject: `docs/contract.md`
Artifact: this repository (crate `acp-transaction-prototype`, lib `acp_txn`,
1745 lines of library code, 1788 lines of tests, std-only)
Evidence depth: 67 executable conformance tests + 33/33 killed mutants.

Short verdict: **the transactional core of the contract is implementable as
specified and the contract's claims C1–C6 survive unmodified in spirit.** Seven
places needed a decision the contract leaves open, one claim (`C2`'s accounting
in full) was reduced to the part that is testable without a compression policy,
and two failure classes the contract does not name turned out to be
*load-bearing* — without them a correct-looking kernel commits wrong state.

## 1. What survived unchanged

| Contract claim | Status | Evidence |
|---|---|---|
| C1 stable scoped identity: a reference binds one message in one epoch and is never reassigned; mutating work must carry the captured epoch and revision | survived | `rewritten_epoch_rejects_old_references`, `identity_alone_does_not_authorise_changed_content`, `two_views_over_one_history_do_not_alias_even_with_colliding_display_slots` |
| C2 accounted-for projection (retained / represented / explicitly omitted with reason) | survived for the metadata half | `unaccounted_message_is_rejected`, `omission_requires_an_explicit_reason_and_retained_pinning_is_allowed`, `cover_must_be_reachable_from_the_declared_block` |
| C3 provenance integrity: exact sources, resolvable acyclic dependencies, transitive coverage | survived | `fold_is_accepted_and_records_exact_provenance`, `transitive_coverage_crosses_child_blocks`, `missing_dependency_and_empty_sources_are_rejected` |
| C4 structural validity: source order preserved, no silent group splitting | survived | `sources_must_be_declared_in_history_order`, `duplicate_and_group_splitting_dispositions_are_rejected` |
| C5 deterministic planning (no wall clock, no counters) | survived | the whole candidate planning path takes only explicit revisions; recovery lifts allocation counters instead of reusing them (`recovery_lifts_allocation_counters_above_the_recovered_state`) |
| C6 transactional acceptance: a rejected or abandoned proposal leaves accepted state unchanged | survived, strengthened | `prepare_mutates_nothing`, `batch_is_all_or_nothing`, `a_candidate_altered_after_validation_is_not_committed` (compare full `State` before/after) |
| §4 acceptance requires captured revisions to still match | survived | `an_unrelated_append_invalidates_the_prepared_candidate_but_not_the_reference`, `no_op_acceptance_does_not_advance_any_revision`, `accept_commits_durably_and_advances_the_log_once` |
| §4 "acceptance does not imply durable persistence" | survived, made explicit in types | `Host::accept` returns `Option<CommitRev>`: `None` when nothing new became durable |
| §5 rewrite opens a new epoch; old references and pending proposals rejected; preserved state must be explicitly reconciled | survived | `rewrite_opens_new_epoch_and_reassigns_order_tokens`, `identity_preserving_rewrite_keeps_blocks_under_explicit_reconciliation`, `changed_content_under_an_unchanged_identity_invalidates_the_block`, `changed_group_membership_invalidates_the_block`, `reordering_preserved_identities_invalidates_the_block` |
| §5 truncated window is not evidence of deletion | survived | `truncated_history_cannot_certify_deletion` |

## 2. Contract changes and decisions the contract leaves open

1. **C6's reference-allocation clause.** The contract forbids a rejected proposal
   from consuming reference ids. Rather than implement allocate-and-roll-back, the
   proposal identity is a **caller-supplied idempotency token** (`ProposalId`), so
   `prepare` allocates nothing and C6 holds by construction. Block/view ids are
   allocated only inside `accept`, after every check. Trade-off: the caller must
   choose unique tokens; a token reused for a different candidate is a typed
   rejection (`a_reused_proposal_token_for_a_different_candidate_is_rejected`).
2. **C2 scope.** Full accounting implies a projection policy. This prototype
   implements the observable half — every history item must be retained,
   covered by a declared block, or omitted with a non-`Unspecified` reason — and
   refuses to invent a policy. Summary budgets, limits and quality are out of
   scope, as instructed.
3. **View identity.** A view is a *source-binding snapshot* (`id`, order token,
   content, group, plus the epoch and history revision it was cut from), not the
   exact bytes the model saw. If a host reformats material, that reformatting must
   live inside the approved binding or force revalidation. The prototype proves
   only the binding half; the byte-level half remains an open contract question.
4. **Two different lifetimes for "append".** The contract treats "append makes
   prepared work stale". It is worth splitting explicitly: an append that leaves
   bound messages identical (id, order token, content, group) keeps **references**
   resolvable, but always makes a **candidate** stale, because the candidate was
   validated against a history revision that no longer exists. Both are tested
   together in `an_unrelated_append_invalidates_the_prepared_candidate_but_not_the_reference`;
   a kernel that conflates them either breaks valid references or accepts a stale
   plan.
5. **Durability is a separate layer, not part of acceptance.** The kernel performs
   an in-memory state transition; the host appends `Payload` then `Commit` records
   and only then reports a receipt. This keeps §4's "acceptance ≠ persistence"
   honest and makes crash recovery a property of the host, not of the kernel. The
   separation must not leak the other way: the host publishes the mutated kernel
   only after the gate succeeds, so a failed append cannot leave an accepted-looking
   in-memory state with no durable record behind it (see §7).
6. **Group immutability is a hard boundary.** A published group is complete:
   `append_grouped` refuses to extend it (`GroupError::GroupExtended`), and
   `check_binding` detects growth structurally if a host bypasses the API
   (`BindError::GroupExtended`). A late tool result must therefore be modelled as
   a rewrite. This is a declared limit; pending tool exchanges are not
   implemented.
7. **Reconciliation is structural, not interval-based.** A block records an exact
   *ordered* list of source identities and order tokens. Migration keeps a block
   only when identity, order token, content and group membership all still match
   and its children survived; otherwise the block is invalidated and its coverage
   must be re-planned. Interval or relaxed-set inference would silently keep
   stale state — `inserting_unrelated_content_between_retained_sources_invalidates_the_block`
   is the counterexample.

## 3. Requirements discovered that the contract does not state

- **Re-derivation at accept (`Defect::PlanDrift`).** "Accept only if revisions
  match" is not sufficient: the candidate travels through the host, and a host
  that edits or replays a candidate must not be able to commit bytes the kernel
  never produced. Acceptance therefore re-resolves the plan and rejects drift.
  Without this check every test still passes — it took a dedicated test
  (`a_candidate_altered_after_validation_is_not_committed`) and mutant M8 to
  expose it.
- **Crash tails versus corruption of a committed prefix.** The contract asks for
  "fail closed where proof is missing" but gives no rule for telling the two
  apart. The rule adopted: a record is a tolerable tail only if it is the last
  record, or its commit decision is; anything else inside the log is
  `PayloadMismatch`, even when an earlier valid state exists
  (`torn_or_damaged_interior_record_fails_closed`). Falling back to the last
  committed prefix on *interior* damage would silently resurrect a truncated
  history.
- **Payload/commit revision equality, not just ordering.** A payload paired with a
  commit record for a different revision must be rejected
  (`missing_payload_or_swapped_payloads_are_rejected`), otherwise a swapped
  payload commits state that was never decided.
- **The commit boundary must be atomic across layers, not just across records.**
  "Append payload then commit" says nothing about what happens to the in-memory
  kernel when the append fails. Mutating it first and persisting second leaves a
  live kernel one commit ahead of its own log, and every later attempt then fails
  the next-revision gate (`host_accept_rejected_by_the_durability_gate_does_not_advance_the_in_memory_kernel`,
  mutant M22).
- **Load must re-prove what acceptance proved.** A durable projection that could
  not have been accepted — coverage by a block that does not represent the
  message, or a disposition for a message outside the committed binding — is
  evidence of damage, not state to trust. Recovering it would make the restart
  path weaker than the live path, and `projection()` would report a coverage claim
  no block supports (`recovery_rejects_coverage_by_a_block_that_does_not_cover_the_message`,
  `recovery_rejects_accounting_for_a_message_outside_the_binding`, mutants M24/M25).

## 4. Discriminating evidence

Commands (exact):

```
cargo test
# test result: ok. 58 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out

./mutants.sh   # disables one guard at a time by source marker, restores src/
# 25 mutants, 25 killed, 0 survivors, 0 compile failures
```

The integration test binary is self-contained (no filesystem access), so it can
also be run directly without cargo:

```
cargo test --no-run --message-format=json | grep -o '"executable":"[^"]*"'
```

Covered adversarial scenarios from the challenge matrix: append staleness with
surviving references; colliding display ordinals across views; two proposals from
one base commit with only one accepting; rewrite with changed content, reordering,
changed grouping; ABA (rewrite back to identical bytes resurrects nothing); nine
crash boundaries with exactly one complete binding each; retry after lost
acknowledgement, after a later commit, and duplicate acceptance; swapped payloads,
missing payload, missing commit, torn interior, torn tail; partial window cannot
certify deletion.

Not implemented (declared, not silently absent): reference formatting rules
(`m00001`, zero, `>9_999_999`) — display spelling is compatibility only and never
resolves; summary limits and refold quality; wire adapters; provider delivery.

## 5. Residual risk

Local (reducible, not done here because they are out of the assigned scope):
the lib has no doc tests and no property/fuzz driver; the mutation harness is a
shell script rather than an in-crate `xtask`; the log is in-memory so the codec
that would exist on disk (framing, checksums) is untested by construction.

External / approval-bound: real durability needs an fsync and rename-ordering
argument, an on-disk record format, and a device/torn-write model. None of that
is claimed here, and nothing in this artifact should be read as a power-loss
guarantee.

Out of authority: cross-process fencing, DB isolation levels, authentication of
the journal (equality is not authenticity), and any statement about actual ACP
provider behaviour or compression quality.

## 6. Post-review repair (blind first review)

Six reported defects were re-verified independently against the source before any
change; all six were real, one was partially right, and one was a review-harness
staging fault rather than a crate defect. Each real fix carries a regression test,
and each fix is covered by a mutant that reintroduces the defect and is killed by
that test.

| # | Claim | Independent verdict | Fix | Regression test / mutant |
|---|---|---|---|---|
| FR1 | `Kernel::accept` consults the idempotency record before epoch fencing, so replaying an old committed proposal after a rewrite returns `Duplicate` | **real** — the `applied` lookup preceded the `p.epoch != history.epoch()` check | epoch fence moved first; `Kernel::receipt(id)` keeps the historical receipt readable as an observational read only | `a_committed_proposal_from_an_older_epoch_is_rejected_not_receipted` / M13, M6 |
| FR2 | committed accounting is lost | **partly real** — `State::applied` does retain every accepted proposal, so the audit trail was not lost, but the *current* accepted projection was not recoverable: which record is current is ambiguous once two proposals exist, nothing survives a reconcile (which creates no `Applied`), and a reconciled state can claim coverage of blocks that no longer exist | added explicit `State::accounting: BTreeMap<MsgId, Accounted>` — the disposition of every bound message as of the current commit, written by `accept`; `reconcile` drops coverage that points at an invalidated block (and any entry left with nothing to say) while preserving plain retention and omission reasons, and load re-validates every entry; `Kernel::projection()` returns the current projection (`Ok(None)` before the first commit) and `Err(Unaccounted)` when a rewrite left an explicit gap | `accepted_projection_is_explicit_and_survives_recovery`, `a_rewrite_that_invalidates_coverage_leaves_an_explicit_gap`, `recovery_rejects_a_committed_projection_that_dangles` / M14, M15, M20, M21 |
| FR3 | `issue_filtered_view` silently skips unknown ids and out-of-order entries | **real** — both cases were `continue` | typed `ViewError::{UnknownMessage, NotAscending}`, returned before any id is allocated, so a rejected selection presents nothing | `a_view_selection_with_an_unknown_identity_is_rejected_atomically`, `a_view_selection_out_of_history_order_is_rejected_atomically` / M17, M18 |
| FR4 | retain + omit contradiction is not rejected | **real** — only `cover + omit` was checked; `retain + cover` is legitimate (pinned material) but `retain + omit` is not | `Defect::ContradictoryDisposition` for `retain && omit` | `a_retained_message_cannot_also_be_omitted` / M16 |
| FR5 | `Host::reconcile` reports a durability error instead of the rejection | **real** — it journalled unconditionally, so a `NotARewrite` verdict surfaced as `NotNextCommit` | returns `(Reconciliation, Option<CommitRev>)`; a rejection yields `None`, writes no record, leaves `State` identical | `a_reconciliation_attempt_without_a_rewrite_is_reported_and_writes_nothing` / M19 |
| FR6 | `mutants.sh` absent from the reviewed copy | review-bundle staging fault, not a crate defect | harness kept in the crate root and rewritten to target **source markers** instead of line numbers, so drift cannot silently mutate the wrong line; `&`/`\` in a replacement are escaped for sed | n/a |
| — | cross-store capability collision (reviewer's own observation) | **real, and out of the approved scope to fix** | no `StoreId` added; the collision is now a named, executable boundary | `documented_boundary_cross_store_refs_collide_without_a_store_id` |

Semantics chosen for FR1 (stated so it cannot drift): a mutating acceptance of a
proposal from a dead epoch is a rejection even when the same token once committed;
an identical retry inside the *same* epoch still returns its receipt, which is what
lost-acknowledgement and competing-commit scenarios require; historical receipts
remain readable through a separate non-authorising accessor.

The FR2 addition is deliberately not a second copy of the proposal list: it stores
the *current* disposition per message (retain, committed `BlockId`, omit reason),
which is exactly the information `applied` cannot answer, and it is pruned by
`reconcile` wherever the source binding changed.

### Limits this repair keeps

- Still metadata only: no compression policy, no wire adapter, no provider
  delivery, no general ACP surface.
- Single history lineage per kernel. Stores, imports and rollbacks are
  indistinguishable without a durable `StoreId`; this is documented and tested as
  a boundary, not papered over.
- Durability remains a simulation: per-record atomicity is assumed, and there is
  no `fsync`, `rename`, torn-sector, checksum or authentication argument. `accept`
  succeeding still does not prove any byte reached a device.

## 7. Second repair round (durability gate, load-time projection, recovery binding)

Two further defects were reported against the result of §6, re-verified against
the source with a red test before any change, and both were real.

| # | Claim | Independent verdict | Fix | Regression test / mutant |
|---|---|---|---|---|
| FR7 | a failed durability gate leaves the in-memory kernel ahead of the log | **real** — `Host::accept` called `Kernel::accept` (mutating `self.kernel`) and only then `durably_record`; the `?` on `DurabilityError` returned with the kernel one commit ahead and the log unchanged, so every later attempt fails the next-revision gate. `Host::reconcile` had the same shape | both paths mutate a staged kernel clone and publish it only after the gate appends its records (`let mut staged = self.kernel.clone(); … let durable = self.durably_record(staged.state())?; self.kernel = staged;`) | `host_accept_rejected_by_the_durability_gate_does_not_advance_the_in_memory_kernel`, `host_reconcile_rejected_by_the_durability_gate_does_not_advance_the_in_memory_kernel` / M22, M23 |
| FR8 | load-time projection validation is weaker than the accept-time predicate | **real** — `check_accounting_state` only required the covering block to exist and share the epoch; it never required the block to represent the message (`check_accounting`'s `CoverNotInSources` predicate) and never required accounting keys to be inside `state.binding.items`, so a forged payload recovered into a projection with a false coverage claim or a stale entry | `ProjectionError::{CoverNotInBlock, UnboundAccounting}`, checked at load via `transitive_sources(block).contains(msg)` and a `bound` set built from the binding; gaps after a rewrite stay legal | `recovery_rejects_coverage_by_a_block_that_does_not_cover_the_message`, `recovery_rejects_accounting_for_a_message_outside_the_binding`, positive control `recovery_accepts_pinned_coverage_and_a_legal_post_rewrite_gap` / M24, M25 |
| FR9 | recovery accepts a history that contradicts the committed binding | **real** — `Host::recover(history, log)` validated the log and then paired the recovered kernel with whatever `history` the caller passed; `check_binding` ran only inside `accept`, so recovery returned `Ok` for a store whose two authorities disagreed and the contradiction surfaced later as a mutation fault | `Host::recover` calls `kernel.check_binding(&history)` and maps any `BindError` to `RecoverError::InvalidState(Fault::Bind(_))`, so an inconsistent pairing is a recovery error, not a deferred one | `recovery_rejects_a_history_that_contradicts_the_committed_binding`, `recovery_rejects_a_history_that_is_shorter_than_the_committed_binding` / M26 |

Reachability of FR7 in the tests is by *simulated* crash damage: bootstrap plus one
accept, then drop the last `Kind::Commit` record from the log, which is what a lost
commit decision looks like from inside the process. Nothing here claims that a real
device loses a record this way; what is claimed is that the host's own recovery
premise ("log ends at the kernel's revision") is enforced atomically rather than
half-enforced.

What this round does **not** change: no compression policy, no wire adapter, no
provider delivery, no filesystem durability. `accept` succeeding still proves
nothing about bytes on a device, and per-record atomicity is still assumed.

## 8. Third round (gate policy integrity, evidence regeneration)

A targeted review of the final revision raised one blocking finding against the
quality gate rather than the kernel, plus two low items.

| # | Claim | Independent verdict | Fix |
|---|---|---|---|
| FR10 | the pull-request job can pass under a policy it supplies itself | **real** — `slop-gate` reads `.slop-gate.toml` from the working tree, so a change that weakened the policy and added a dense function was evaluated under the weakened policy. The baseline artifact is fingerprint-bound to the policy, which blocks the *cache-hit* path (the check fails with "invalid artifact analyzer fingerprint"), but on a cache miss the job rebuilds the index and the fingerprint matches the change's own policy | the job refuses any pull request that touches `.slop-gate.toml` and restores the base revision's copy before indexing and checking, so the enforced rules always come from `main` |
| FR11 | `MUTATION-EVIDENCE.log` did not correspond to the shipped revision | **real** — the log's restored baseline said 56 passed while the tree has 58 tests | regenerated at the current tree: 26 mutants killed, restored baseline `58 passed` |
| FR12 | `Host::accept` decides "nothing to record" by comparing `commit_rev` | **real but latent** — safe because every mutating accept advances the revision exactly once, yet an implicit invariant; a future mutation that forgets to bump it would skip the gate silently | `debug_assert!` that the state is unchanged when the revision did not move |

Reproduction of FR10, both ways: with the guard, a change that weakens the policy
is refused before the gate runs, and the same dense function under `main`'s policy
fails with `error[function-mass]: new function mass 84.00 exceeds limit 80.00`;
without the guard, that change reports `no findings` and exits 0.

Limits this round keeps: the workflow file itself is not defended by the gate — a
change that edits `.github/workflows/slop-gate.yml` runs its own edited logic, so
`main` needs branch protection requiring review on `.github/**`. That is a
repository setting, not something the artifact can assert.

## 9. Fourth round (store identity and incarnation fencing, 2026-10-29)

The two capability-scope gaps evaluated in
`docs/store-identity-and-view-fencing.md` are now implemented, with recommendation
A+C: a host-supplied `StoreId`, an explicit `Incarnation`, and incarnation
fencing as the contract default. This section is a record of what changed and
what it guarantees; it reports no findings against the previous round, whose
evidence stands as recorded in §8.

### 9.1 What changed

| Area | Change |
|---|---|
| `src/lib.rs` | `StoreId(u64)` and `Incarnation(u64)` added to the `opaque_id!` list. No entropy port, no dependency, no `unsafe`; the crate stays deterministic. |
| `src/kernel.rs` | `State` and `View` carry `store` and `incarnation`; `MsgRef` is `{ store, incarnation, epoch, view, id, seq, content }`; `RefError::{ForeignStore, StaleIncarnation}`; `Defect::ForeignViewStore`; `RecoveryPoint` with `RecoveryPoint::first`; `Kernel::new(store, history)` starting at `Incarnation(1)`; `Kernel::fence(point)` (crate-private: only `Host::recover` may cross into a new incarnation). |
| `src/journal.rs` | `Host::bootstrap(store, history)`; `Host::recover(point, history, log)`; `Host::recovery_point()`; `RecoverError::{ForeignStore, IncarnationRegressed}`. The existing `check_binding` pairing check is unchanged in behaviour and still runs on every recovery. |
| `tests/conformance.rs` | 58 → 64 tests; six new discriminating cases plus `recovery_rejects_a_durable_view_cut_in_another_store`; new `store()`/`other_store()`/`point()`/`folded(...)` helpers. |
| `mutants.sh` | M27–M31: store check in `validate_ref`, incarnation check in `validate_ref`, store comparison in recovery, floor comparison, incarnation bump. |
| Size | +103 non-comment library lines (188 added, 13 removed including doc comments) against a design estimate of ~120–180. |

### 9.2 The rule, stated once

A capability is valid only in `(store, incarnation)` — the store that minted it
and the incarnation that was current when it was minted. `validate_ref` checks
store first, then incarnation, then epoch/view/content/order, and reports the
first two as their own errors, so a rejected capability names its own failure
without the operator having to read the payload.

Identity is therefore `(incarnation, view id)`, **not** the bare view id. View
ids are not persisted and are reissued after a restart; that reuse is harmless
because the incarnation half of the name never repeats. A view committed before
the crash keeps its old incarnation and remains loadable as history; a view naming
another store could not have been produced by any op sequence and fails closed as
damage.

Recovery opens a new incarnation every time: `max(recovered, floor).next()`. The
`RecoveryPoint` — store plus floor — is the one value the host must persist
outside the log, because a floor stored inside the log is restored *with* the log
and can detect nothing. A log below the floor is refused as
`IncarnationRegressed`; a log from another store as `ForeignStore`. That is the
rollback/backup-restore case: the restored bytes agree with themselves, and only
the external floor contradicts them.

### 9.3 Evidence

- Red first: with the types and signatures landed and the five guards withheld,
  `cargo test` reported `58 passed; 6 failed` — cross-store acceptance
  (`ForeignStore` vs `Ok(())`), both rejections (each `unwrap_err()` on an `Ok`
  value), the positive control (`Incarnation(1)` vs `Incarnation(2)`), the
  previous-incarnation case (the two refs compared equal: "only the incarnation
  differs") and rollback ("recovery advanced the floor"). With the guards in,
  `64 passed; 0 failed`.
- `./mutants.sh > MUTATION-EVIDENCE.log 2>&1`: **31 mutants, 31 killed, 0
  survivors, 0 compile failures, 0 marker mismatches**, restored baseline `64
  passed`. Each of M27–M31 is caught by the test written for it.
- `slop-gate check` against a baseline artifact built at `a16b046`: **no
  findings**. Reaching that required three splits the gate demanded rather than
  the design: `Host::recover`'s identity checks and adoption step moved into
  `check_recovery_identity`/`Host::adopt`, `validate_ref`'s fence into
  `Kernel::check_scope`, and `validate_provenance`'s view-store loop into
  `State::check_view_stores`; one duplicated test opening became the `folded`
  helper.

### 9.4 Existing evidence that changed, and why

- `documented_boundary_cross_store_refs_collide_without_a_store_id` is **replaced**
  by `cross_store_references_are_rejected_even_with_identical_bytes`, not
  updated. The old test asserted the collision as a documented limit
  (`validate_ref` returned `Ok(())` for a foreign ref); its inverse cannot coexist
  with it.
- `retry_after_acknowledgement_loss_cannot_reapply_an_old_proposal` now expects
  the pre-crash bytes to be refused (`Fault::Ref { err: StaleIncarnation }`),
  re-plans over a freshly issued view, commits exactly once, and then reports
  `TokenReused` rather than `Duplicate` for the stale body — the token now belongs
  to a different candidate. Case (a) still asserts `Duplicate`. This is the
  consequence of the fence, not a weaker assertion: retrying after a restart
  requires re-presenting the selection, which is what a host must do anyway.

### 9.5 What this does and does not guarantee

Does: two stores with identical bytes no longer alias; a capability from before a
restart no longer validates; a log from another store or from below the persisted
floor is refused before it is adopted; a durable record naming a foreign store
fails closed at load; a rollback that leaves the newer floor in place is refused
with `IncarnationRegressed`.

Does not: identify two hosts that claim the same `StoreId`; detect a rollback whose
floor the host never persisted, **or one where the host restores the point together
with the log** — the restored incarnation then repeats, so a capability minted after
the snapshot validates once the restored view counter reaches the id it names
(`a_stale_recovery_point_voids_the_fence_instead_of_detecting_the_rollback`); make a
view survive a crash (persist-before-publish stays an opt-in host policy);
authenticate anything — ids are namespacing, and equality is still not proof of
authorship. No change to per-record atomicity, `fsync` ordering or device semantics
is implied.

### 9.6 Which guarantee is which

The two promises are separated deliberately (`docs/store-identity-and-view-fencing.md`
§7). **Stale-reference fencing** needs only a unique incarnation per recovery, and
the preferred default is a random host-supplied identity: unique without a durable
counter, and effective across a restore, because the restored world draws a fresh
value and the lost future's capabilities fail. **Rollback detection** is the
optional, stronger guarantee and needs an external monotonic authority — a floor
outside the backup set that is never rolled back.

This branch implements the counter variant, so it delivers the first across
restarts, not across a self-consistent restore, and it refuses a floor above the
recovered incarnation rather than accepting a host-minted random one. Neither the
random-identity API nor the external authority is in this branch; both are contract
decisions for the owner.

One documentation divergence is left to the contract owner rather than edited
here: `docs/contract.md` C1 scopes a reference to "one message or block within an
epoch", which is now narrower than the implementation (store and incarnation are
part of the name), and its unresolved decision 6 (persistence boundary) now has a
concrete answer in `Host::recovery_point()` that the contract does not yet state.

## 10. Fifth round (durable fence, 2026-10-29)

This round amends §9. It adds no new capability axis: it makes the one §9 shipped
survive a restart that commits nothing.

### 10.1 What the fourth round got wrong

Recovery bumped the incarnation in memory and nothing wrote it down. Two probes
against the shipped tree, both reproduced before any change:

- **A restart could be refused as a rollback.** Recover to `Incarnation(2)`,
  persist `recovery_point()` (floor 2), recover again from the *unchanged* log:
  `Err(IncarnationRegressed { durable: Incarnation(1), floor: Incarnation(2) })`.
  A legitimate restart is indistinguishable from a restored backup, and the store
  cannot start.
- **Two runs could open the same incarnation (ABA).** Recover twice from the same
  log with the point they started from; both enter `Incarnation(2)` and reissue
  `ViewId(1)`, and a reference minted by the first run validated on the second:
  `left: Ok(())`. Persisting the pre-bump value instead of the bumped one
  reintroduces this.

The root cause is one missing write: the incarnation bump had no durable record,
and `recovery_point()` reported a value the log had never seen.

### 10.2 What changed

| artifact | change |
|---|---|
| `src/journal.rs` | `Host::persist_fence(&mut self) -> Result<RecoveryPoint, HostError>` stages the running state, records it through the existing payload/commit pair, adopts it, and returns the point that is now durable. `recovery_point()` keeps its shape and gains a doc comment naming the writes that make it safe to persist. `recover` stays read-only. |
| `tests/conformance.rs` | 64 → 67 tests: `restart_without_an_intervening_commit_recovers_after_the_fence_is_persisted` (the refusal above), `capabilities_minted_before_the_fence_was_persisted_are_fenced_after_the_next_restart` (the ABA above), `a_commit_after_recovery_also_persists_the_incarnation` (the no-fence-needed path). |
| `mutants.sh` | `M32` (`persist_fence` stages without recording) and `M33` (`persist_fence` returns the pre-bump point). |
| docs | this section, README's fencing paragraph and limits, and §6.3.1 of the design record. |

### 10.3 The obligation, stated once

```
recover(point, history, log)          // read-only, opens max(recovered, floor).next()
  -> persist_fence()                  // records that incarnation, returns the durable point
  -> persist the returned point       // the host's own storage; the crate cannot see it
  -> issue capabilities
```

A host that accepts work before its next restart may skip `persist_fence`: a commit
records the whole state, incarnation included, and
`a_commit_after_recovery_also_persists_the_incarnation` pins that. A host that does
neither gets the ABA above — the crate offers no other source of a persist-worthy
point, and cannot require that the host use the one it offers.

### 10.4 Evidence

- `cargo test`: **67 passed, 0 failed**.
- `./mutants.sh > MUTATION-EVIDENCE.log 2>&1`: **33 mutants, 33 killed, 0
  survivors, 0 compile failures, 0 marker mismatches**, restored baseline `67
  passed`.
- Red first, staged so the failures are assertions and not compile errors: with
  `persist_fence` returning the pre-bump point, the refusal test failed on
  `left: Incarnation(0) right: Incarnation(2)`; with `persist_fence` recording
  nothing, both fence tests failed (`Called Result::unwrap() on an Err value:
  IncarnationRegressed { durable: Incarnation(1), floor: Incarnation(2) }`); with
  no `persist_fence` at all, the ABA probe printed `left: Ok(())`.
- `slop-gate check --base a16b046`: **no findings**; erosion 38.38% (166
  functions, 1,872.4 total mass, 718.6 high-complexity).

One expectation worth recording, because it was wrong in the dispatch that ordered
this round: a `persist_fence` that *returns* the pre-bump point does not resurrect
capabilities, provided it still records the state. Once the fence is recorded, the
log's own incarnation forces the next run above it, so the guarantee rests on the
*recorded* incarnation, not on the floor the host persists. The stale return value
is caught by the refusal test's `safe.incarnation_floor == Incarnation(2)`
assertion (`M33`), and the ABA is caught by the no-record mutant (`M32`).

### 10.5 What this does and does not guarantee

Does: a restart that commits nothing can recover as often as it likes, each time
into a fresh incarnation; capabilities from a run that was fenced and recorded stop
validating in every later run; a host can tell, from the return value, which point
is safe to persist.

Does not: make the host persist anything (the floor is still outside the log, and
the crate has no view of host storage); prevent rollback, only expose it; prevent a
host from persisting a point the log never held, which it will then experience as
`IncarnationRegressed`; authenticate ids. The fence is a normal state write: it
occupies one commit revision, and it records any views issued before it — durable
from then on, but fenced in every later incarnation.


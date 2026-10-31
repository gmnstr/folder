# Contract survival report — transactional ACP prototype

Subject: `docs/contract.md`
Artifact: this repository (crate `acp-transaction-prototype`, lib `acp_txn`,
std-only, no dependencies)
Evidence depth: 227 executable tests (37 library + 65 conformance + 28
reversible-lifecycle + 11 finding reproductions + 29 compression slice + 50
file-backed store + 2 process-abort durability + 1 tail-memory bound + 4
projection-cost bounds) plus one
`compile_fail` doctest — 228 test runs in total — and 115/115 killed mutants (64
kernel mutants, 48 file-backed-store mutants and three adapter mutants run against
the real host binary; see §10 and README).

Round note: this report is the **v1** record (the contract-survival argument) and
its verdict table is unchanged. The v2 phase — reversible lifecycle, rendered
binding, identity-fenced recovery, policy modules — is specified in
`docs/kernel-v2-contract.md` and tested in `tests/lifecycle.rs`; README carries
the current counts and the mutation table.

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
cargo test --offline
# test result: ok. 37 passed; … (library, 20 of them src/store)
# test result: ok. 65 passed; … (conformance)
# test result: ok. 50 passed; … (file-backed store)
# test result: ok. 2 passed;  … (process-abort durability)
# test result: ok. 1 passed;  … (tail-memory bound)
# test result: ok. 4 passed;  … (projection-cost bounds)
# test result: ok. 28 passed; … (reversible lifecycle)
# test result: ok. 11 passed; … (finding reproductions)
# test result: ok. 29 passed; … (compression slice)
# doctest: ok. 1 passed; … (the compile_fail identity bound)

./mutants.sh   # disables one guard at a time by source marker, restores src/
# 115 mutants, 115 killed, 0 survivors, 0 compile failures
```

Counts quoted inside the round-by-round sections below are historical: each says
what was observed on the tree it names. This block is the current total, and
`MUTATION-EVIDENCE.log` is the current run.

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

## 9. Compression vertical slice (explicit ranges, model-visible projection)

The slice adds what the contract above left to a compression policy: an
explicit-range fold (`Op::FoldRange`), complete disposition accounting at
acceptance, and `Kernel::render`, the projection the model actually sees. It
changes no accepted-state rule; it makes two of them enforceable at the commit
boundary and adds the read side that did not exist.

| Addition | Why the contract needed it |
|---|---|
| `Kernel::expand_range` producing an explicit `Vec<MsgId>` | the contract's selection is an explicit identity list; a range is only a spelling of one, so it is expanded, validated and then committed exactly like a list — nothing downstream knows ranges exist |
| `CommitError::{UnaccountedSource, ForeignDisposition, DuplicateDisposition}` before mutation | "explicitly accounted for, or rejected" (C2) was previously enforced at `prepare` only; the commit boundary now re-checks the set condition, so a hand-built or stale proposal cannot commit half a projection |
| `Kernel::render` | the accepted projection was a data structure, not a model view; rendering had no owner, so ordering, block placement and the retained-with-cover case were undefined |
| `ProjectionError::{StaleEpoch, DuplicateBlockPosition}` | `render` is the first consumer that receives a history it did not commit, so it must refuse an epoch it never reconciled rather than describe a previous epoch's bytes |

Two defects were found while reviewing the slice, both now pinned:

- **Stale epoch (Medium, real).** `render` returned `Ok` for a history from an
  unreconciled rewrite: a summary stood for three messages while one of them had
  changed. Fixed with `ProjectionError::StaleEpoch`, tested by
  `render_refuses_a_history_from_a_later_epoch` and mutant M31.
- **Range-fold overlap policy (design, documented).** The reference kernel warns
  and skips already-covered messages; this slice rejects the range
  (`RangeError::OverlapsCommitted`), because a silent skip is the loss the slice
  exists to prevent. The host narrows the range itself.

Known gap this round keeps: after an invalidating rewrite there is no
"keep everything, re-project" op — an all-retain empty proposal is a `NoOp` and
writes no accounting, so a host must re-fold the changed span or omit with a
reason. `docs/compression-slice.md` states this and the other non-goals.

That gap is now closed: a re-projection after reconciliation commits, because the
accounting it would write differs from the accepted one
(`docs/compression-slice.md:153-156`, test
`an_all_retain_reprojection_after_reconciliation_is_a_commit`). The paragraph above
is kept as written because it records what the round found at the time.

### 9.7 Third review round (list-form parity, load predicate, demo assertion)

A blind review of the slice returned REVISE with one Medium: the same fold,
spelled as an explicit source list, skipped two rules the range spelling enforces.
That is the hole the slice exists to close, one spelling over.

| Finding | Severity | Was real? | Fix |
|---|---|---|---|
| F1 — `Op::Fold` could re-fold covered material and accept a blank or source-copied summary | Medium | **yes** — `resolve_fold` checked refs, order and groups, and never the committed coverage or the summary; `check_range_summary`/`OverlapsCommitted` were reachable only from `expand_range` | one shared `check_overlap(oi, ids)` and one shared `check_summary(oi, summary, joined)` now run for both spellings; the list form reports the same `RangeError` variants, so the same act is refused however it is written |
| F2 — `REPORT.md` carried three different mutant counts for one artifact | Medium | **yes** — §7's command block said 25/25 while §8 and the log said 26 and 32 | the command block states the totals observed in this round (86 tests, 36 mutants) and marks the round-by-round figures below as historical; the live totals appear once, in the header and that block, and §9.8 records the pass that caught the two lines this row had missed |
| F3 — the load-time predicate was weaker than the acceptance predicate | Low | **yes** — recovery accepted `cover + omit` and an `Unspecified` omission that acceptance refuses | `check_disposition` now applies both; new `ProjectionError::OmittedWithoutReason` |
| F4 — three documented fail-closed errors had no pinning test | Low | **yes** — `DuplicateBlockPosition`, pre-commit verbatim rendering and render's `Contradictory` were unasserted | `render_refuses_two_blocks_that_claim_one_position` (later `recovery_refuses_two_blocks_that_claim_one_position`, once acceptance itself refused the state), `recovery_rejects_a_disposition_that_both_covers_and_omits`, `recovery_rejects_an_omission_without_a_reason`; the pristine-verbatim path stays covered by the append tests |
| F5 — the demo never asserted compression; a summary could be longer than its sources | Low | **yes** | a `compression` check fails when the projection does not shrink; the source-text rule now compares trimmed text, so one trailing space no longer passes |

`DuplicateBlockPosition` was, in practice, unreachable by construction at the time
of this round: the plan keyed positions by the message that carries the cover, and
one message has one cover. **Superseded for current head by the acceptance-time
check** — it is now checked on the **anchor** each summary stands at (the earliest
token among its transitive sources) and on each covered message's **order token**
(`src/kernel.rs:1640-1655`), and it also runs in `Kernel::accept`, because the
plan's keying was an argument about
acceptance that the renderer never relied on and a caller could walk around it by
withdrawing coverage and re-folding the withdrawn message.

Evidence for this round: `cargo test` → 58 + 29 = 87 passed; `./mutants.sh` →
36 mutants, 36 killed, 0 survivors, 0 compile failures (`MUTATION-EVIDENCE.log`
regenerated at this tree); the real-transcript demo asserts `compression` as well,
762k → 76k characters over a 526-message fold, with continuation checks green.

### 9.8 Fourth review round (counts, and the transitive-coverage residual)

The delta re-verification of §9.7 passed every code finding — shared overlap and
summary rules on both spellings, the anchor-based duplicate check, load parity —
and returned REVISE for two documentation-and-residual issues:

| Finding | Severity | Was real? | Answer |
|---|---|---|---|
| F2′ — two live count claims still said 32 while the current total was 36 | Medium | **yes** — `REPORT.md:7` and `:124` contradicted `MUTATION-EVIDENCE.log`, while §9.7 claimed they were current | both lines corrected to 36/36; the header and command block now read 87 tests / 36 mutants, and this section records the pass that caught them |
| N1 — acceptance checked direct covers only, so a child block's transitive sources could be folded again; render was said to then refuse | Low | **partly** — the fold is reachable, the refusal is not: every accepted proposal restates accounting whole, so the parent's covers are dropped once a later proposal retains its sources. The summary disappears; no message is printed twice | pinned by `a_later_proposal_that_retains_a_folded_span_drops_its_summary_instead_of_printing_twice`; the other spelling (one proposal folding the span while adopting the child) is refused at prepare time by the shared overlap rule |

The residual that remains is stated rather than guarded: a block whose sources a
later proposal retains leaves the projection silently, without an invalidation
record. That is the accounting model working as specified — the host restates what
it wants shown — but a host that forgets to re-cover loses the summary, not the
content, because the retained messages render verbatim.

Evidence for this round: `cargo test` → 58 + 29 = 87 passed; mutants unchanged at
36/36 (no guard changed); the §9.7 diff is otherwise untouched.

## 10. File-backed journal, durable state codec and rollback floor

The durability model was an in-memory `Vec` of payload/commit records: it carried the
semantics and proved nothing about a disk. This round adds `src/store/` and leaves
`src/journal.rs` untouched, so `Host`/`Log` stay the reference semantics, `DurableHost`
is the same protocol over a real file, and every earlier test passes unchanged.

What the store adds, in the order the disk sees it:

* a 36-byte preamble — magic, format major/minor, reserved flags, `StoreId`, CRC-32 over
  the preamble — so a file is this format for this store, an explicitly unsupported
  version, or an error, before any record is interpreted;
* framed records: a 16-byte header (magic, body length, kind, zeroed reserved) plus body,
  checksummed over header *and* body, so a torn or spliced record cannot pass as a
  shorter complete one;
* a canonical codec for `State` — fixed little-endian widths, no varints, maps in
  strictly ascending key order, explicit option tags — with a total decoder: every
  length field is untrusted, every prefix of a valid encoding is an error, no input
  panics, and re-encoding a decoded state reproduces the same bytes;
* append = payload write → `sync_data` → commit write → `sync_data`, with `accept`
  publishing the staged kernel only after the commit is durable; a commit frame can
  therefore never exist without its payload;
* an optional rollback floor in its own file, replaced atomically (temp file, `fsync`,
  `rename`, directory `fsync`), monotone, and refusing a record that belongs to another
  store;
* recovery that opens the journal read-only, performs no write, and separates an
  uncommitted payload from physical damage; appending resumes at the last commit
  boundary, never behind a dangling payload.

**The one demonstrated defect of this round.** A checksum-valid record whose kind is
unknown is refused after a clean prefix (`CorruptFrame { defect: UnknownKind }`), but the
look-ahead that classifies physical damage did not count it as "a frame follows", because
`is_whole_frame` required a *known* kind. A file with damage before such a record was
therefore truncated — damage and record together — and appended over, silently discarding
the one record the format exists to report. Kind is now part of interpretation only: the
look-ahead is kind-agnostic, and `classify` is what rejects a kind this build does not
have. Pinned by `an_unknown_kind_frame_after_damage_fails_closed`; the clean-prefix
refusal is unchanged. The same round pins a replayed revision pair on the file path
(`a_duplicated_commit_pair_is_refused`) — bytes that are individually legal, refused at
recovery because the commit revision is not the next one — which until now was only a
property of the in-memory log.

Evidence for this round, as measured when the round closed: `cargo test --offline` → 35 library
(20 of them `src/store` unit tests) + 59 conformance + 45 durable + 2 process-abort + 11 finding
reproductions + 28 lifecycle + 29 slice + 1 tail-memory = **210 passed**, 0 failed, plus one
`compile_fail` doctest. The suite has grown since — the current totals are
`REPORT.md:6-11`. Every
durable test writes and re-reads real bytes in a scratch directory
(`ACP_DURABLE_TEST_DIR`, default the process temp dir); the two abort tests kill a real
child process with `std::process::abort()` after a durable accept and recover in the
parent. `docs/durable-store.md` §6 splits the claims into what real files establish, what
injected faults establish, and what is argued from call order.

Mutant coverage for the store is §11: forty-two mutants (S1–S42) disable one store guard at a
time and are all killed, with the catching test recorded for each.

Residual, stated rather than hidden: no power-loss measurement is possible here (no
`dm-flakey`, no device removal, `unshare` is EPERM), so ordering guarantees are arguments
about the order of the calls; CRC-32 is integrity, not authentication; there is no
cross-process lock or lease; the trusted-assembler surface (§5.12) is unchanged. The
structural-gate figures in the README predate this module and were not re-measured in this
environment. The two scale limits this section originally left open — an append-only journal
that grows one full state per commit, and a recovery that reads the whole file into memory —
are closed in §12, with the measurements that show it.

## 11. Mutation coverage for the file-backed store

`mutants.sh` grew a store section: forty-two mutants (S1–S42) that each disable one guard in
`src/store/`, plus a per-mutant test set. A kernel mutant now runs the kernel suites and a
store mutant runs the store suites (`--lib --test durable --test durable_crash --test tail_memory`); the
harness prints the test set it used so the log shows which suites had the chance to catch
the mutant, and `--no-fail-fast` lets every suite in that set run, so a mutant records all
the tests that catch it instead of only the first suite to fail.

Coverage was aimed at the checks that had no discriminating test before this round, which
a count of the error names in `tests/durable.rs` made visible: `UnsupportedFlags`,
`ReservedBits`, `CommitBodyLength`, `TruncatedPreamble`, `BadPreamble`, `PreambleChecksum`,
`NotNextCommit`, `NoCommittedState` and the floor's `Trailing` were each reachable in the
implementation and asserted nowhere. They now have `every_incompatible_format_is_refused_by_name`,
`the_durability_gate_refuses_a_revision_that_is_not_the_next_one`,
`a_journal_without_a_committed_state_cannot_take_a_write`, a 44-byte floor case, and the
ordering test below.

Two defects in the harness itself came out of the first store run, and both were fixed:
the failure-name filter accepted only `[a-z_:]`, so a caught test whose name contains
digits (`a_two_is_not_a_bool_and_255_is_not_a_tag`) was reported as `caught by: <none>`,
and a replacement containing `|` broke `sed`'s own delimiter, so the mutation silently did
not apply while the run still printed a passing summary. The escaper now covers `|` as well
as `&` and `\`, and the filter takes `[a-z0-9_:]`.

A review of the harness as an instrument added four more, all fixed before the recorded
run. The pristine baseline was re-copied from `src/` at every start, so a run interrupted
mid-mutant seeded its own mutation as the next run's baseline; it is now seeded once,
restored from thereafter, and `src/` is compared against `HEAD` on all three sides —
worktree, index and untracked files, so a staged mutation is refused as well as an
unstaged one — with a refusal and non-zero exit if they differ. The verdict was keyed on
the caught-by name list, so a failing test whose name fell outside the filter's charset
printed as a survivor; it is now keyed on the suites' reported failure count, and the name
list is attribution only. A test binary that aborts emits no `test result:` line at all, so
a non-zero cargo exit also counts as a kill, which is how an abort is told apart from a
survivor. And `TREE` / `TREE-AFTER` were printed for a human to compare; a mismatch is now
a non-zero exit, because a run that cannot put the tree back is not evidence for anything.
The recorded log is generated with the log path outside the checkout, so its `TREE` block
names a clean tree at the commit it was run against — `3732412`, the head this round ends
at, so the log and the code it covers are the same revision.

The ordering test took two attempts and the first is worth recording: it armed the payload
sync and the rollback sync and asserted that the file kept a complete payload frame and no
commit. It failed with `left: 2, right: 3`, because `Journal::roll_back` truncates with
`set_len` *before* it syncs, so the written prefix is never observable through the file —
the process that would have left those bytes behind is the one that died, and a live
rollback erases them. The test now arms the payload sync and the *commit write* and asserts
that the error names the sync and that the commit-write fault is still armed: the pair
reaches its first boundary first, and an implementation that wrote the commit before the
payload was durable would consume the other fault. That is the property S30 mutates.

Result: 115 mutants, 115 killed, 0 survivors, 0 compile failures (64 kernel, 48 store, 3
adapter). Every store mutant's record is in `MUTATION-EVIDENCE.log`, which carries the
tree digest of the run it was produced from. `M36` was retired in the same round: the
duplicate-anchor rule it disabled in `render_plan` is now enforced at the write gate and at
load, so no test can reach the renderer's copy of it; the rule stays pinned by `S47` and by
`recovery_refuses_two_blocks_that_claim_one_position`.

The first run for this round recorded a provenance mismatch that the run itself did not cause:
this checkout is shared, and another session created and rebuilt an untracked `demo/oc2-plugin/`
tree inside it while the harness was running, so the closing `TREE-AFTER untracked=` digest
differed from the opening one even though `index` and `worktree` — the digests that cover the
crate — matched and `src/` was byte-identical to the commit under test. Rather than argue the
comparison away, a run was repeated once the foreign tree was gone, and every recorded run since
has been checked the same way: the log in `MUTATION-EVIDENCE.log` was produced at `3732412` in a
checkout with no untracked files at all while it ran (`untracked=e3b0c442…`, the digest of an
empty input), so both its `TREE` blocks are identical down to every field
(`head=3732412595c66e9b8edc20b14a2468fbda46bd91`, `index=b698daae…a208`).

What this does not establish: a killed mutant shows that some test fails when a guard is
removed; it does not show that the *failure is the one the guard promises*. The store
mutants are aimed at guards whose failure mode is an error value or a missing write, so the
caught-by test names in the table are the argument, and the tests themselves assert the
specific error variant and the bytes on disk. No mutant can be run for a power-cut ordering
because no power cut can be produced here (see §10 and `docs/durable-store.md` §6.3), and
the structural gate still has not been re-measured for `src/store/`.

## 12. Scale: checkpoint replacement and streaming recovery

§10 ended with two limits stated rather than solved: the journal was append-only, so every
commit stored a whole state again, and recovery read the entire file into memory before it
scanned it. This round closes both and measures the difference on the same host, with the
same workload, on the same bytes.

**What changed.** `src/store/stream.rs` makes one pass over the file in file order and hands
each record to a sink. The recovery paths that only need the durable state
(`Journal::read_latest`, `DurableHost::recover`) use a sink that keeps the last committed
state and nothing else, so peak memory is a constant multiple of one decoded state — 5.52 to
5.58× measured, because the pass holds the encoded body, the state being decoded and the state it
replaces, plus the decoder's own scratch; the host that adopts the result adds 0.02× — instead of
the file plus every payload in it. The materialising reader (`Journal::read`) still exists
and runs through the same framing code, so there is one scan implementation; the two are
compared at every byte offset of every prefix
(`the_streamed_scan_agrees_with_the_log_at_every_truncation`) and refuse the same sequences
at the same indices. `Journal::compact` rewrites the journal as one committed pair holding
the current tip — temp file, `fsync`, read the temp back and verify it decodes to exactly
that state at exactly that revision, `rename`, reopen, directory `fsync` — and refuses any
state whose revision is not the durable tip and, since the review of this round, whose
encoded bytes are not the payload the journal holds — the revision is not the identity of a
state, so a candidate at the right revision with a different spent ledger is refused as
`TipMismatch` rather than written — which makes "a checkpoint cannot drop an acknowledged
commit" a property of the API rather than of the caller. A directory sync that fails after
the rename is reported *and remembered*: the replacement stays pending on the live handle
and the next append completes that sync before it writes, so no commit is acknowledged into
a name a crash can still erase. The same exactness is what keeps a
spent capability dead: the checkpoint carries the whole `State`, incarnation and spent ledger
included, and it does not move `commit_rev`, so the floor still fences and no write the
checkpoint discards can be made to look current. `docs/durable-store.md` §4.1 carries the
protocol and the interruption argument, §5 the sink rules, §7 the remaining limits.

**The measurement.** `examples/store_scale.rs` drives a real `DurableHost` over a real file in
the process temp directory: message *i* is folded at a fresh view position, one commit per
fold, and each commit stores the whole state because the store has no delta encoding — so the
journal is quadratic in commits. That is the workload the code has, not a defect the
measurement introduces. A counting global allocator records the live peak during recovery and
is reset immediately before it; recovery latency is the median of five rounds, each a fresh
open and recover in the same process. Both builds run the identical example with the same
padding (`hist(commits + 64)` messages), so the journal and the state it decodes to are the
same on both sides. The earlier `commits + 1` series is not comparable and is not used here:
`State.accounting` grows with the number of messages in the history (`src/kernel.rs:402`),
and at 250 commits the decoded state is 3,540,248 bytes.

**The two builds write the same bytes.** With compaction disabled the journal this build
writes is byte-for-byte the one `2321b6a` writes — 38,609,257 bytes and 202 frames at 100
commits, 445,964,182 bytes and 502 frames at 250 — because checkpointing adds no format
change: it replaces history with a shorter history, it does not change how a record is
written. What differs is what the recovery path holds while it reads those bytes.

| 100 commits, `compact_every = 0` | `2321b6a` | this build |
| --- | --- | --- |
| journal bytes / frames | 38,609,257 / 202 | 38,609,257 / 202 |
| decoded state bytes | 757,448 | 757,448 |
| recovery peak bytes | 217,091,031 | 4,228,144 |
| peak ÷ decoded state | 286.61× | 5.58× |
| peak ÷ journal | 5.62× | 0.11× |
| recovery latency (median of 5) | 1,866.8 ms | 712.1 ms |
| commit rate | 51.3/s | 42.3/s |

| 250 commits, `compact_every = 0` | `2321b6a` | this build |
| --- | --- | --- |
| journal bytes / frames | 445,964,182 / 502 | 445,964,182 / 502 |
| decoded state bytes | 3,540,248 | 3,540,248 |
| recovery peak bytes | 2,477,855,412 | 19,607,898 |
| peak ÷ decoded state | 699.91× | 5.54× |
| peak ÷ journal | 5.56× | 0.04× |
| recovery latency (median of 5) | 6,920.3 ms | 4,114.9 ms |
| commit rate | 29.7/s | 31.9/s |

Peak memory at `2321b6a` tracks the file, not the state: 286.61× the decoded state at 100
commits and 699.91× at 250, i.e. it grew 11.4× while the state grew 4.7×. In an earlier
`commits + 1` series, where the journal reached 22,234,307,296 bytes at 1000 commits, that
recovery never completed in this environment (it was still allocating when the run was
stopped). This build's peak is 5.54–5.58× the decoded state at both sizes and 0.04× the file
at 250, and the ratio is flat in the size that grows: 51.3× less peak memory at 100 commits
and 126.4× less at 250, on byte-identical inputs.

A third point tests the claim where the old path could not be measured at all. At 500 commits
the journal is 3,156,839,057 bytes over 1002 frames and the state it decodes to is 12,578,248
bytes; `2321b6a` was not run at that size, because its own ratio implies a peak near 8.7 GB on
top of a 3.16 GB file, and the earlier 1000-commit run of that build never finished. This
build recovers the file at 69,427,968 bytes — 5.52× the state, 0.02× the file — in 28,858.7 ms
(median of five), and compacts it to 12,578,324 bytes in 522.2 ms. Across 100, 250 and 500
commits the peak is 5.58×, 5.54× and 5.52× the decoded state while the file grows 81.8×: the
retention is a function of the state, not of the file. Latency is the opposite shape — 712.1,
4,114.9 and 28,858.7 ms for 38.6 MB, 446 MB and 3.16 GB, linear at roughly 110 MB/s of decoded
history, because every body is still validated.

**Compaction.** `host.compact()` replaces the journal with the committed state at the tip and
nothing else. Both sizes, same protocol:

| | 100 commits | 250 commits | 500 commits |
| --- | --- | --- | --- |
| `compact_ms` | 72.897 | 117.831 | 522.219 |
| journal bytes before → after | 38,609,257 → 757,524 | 445,964,182 → 3,540,324 | 3,156,839,057 → 12,578,324 |
| frames before → after | 202 → 2 | 502 → 2 | 1002 → 2 |
| frames removed | 200 | 500 | 1000 |
| shrink ratio | 50.97× | 125.97× | 250.97× |

The cost of a checkpoint is one encode of the state plus a write, a read-back and two
`fsync`s: 72.9, 117.8 and 522.2 ms as the state grows 757 KB → 3.5 MB → 12.6 MB, i.e. wall time
tracking the state rather than the file it replaces. The exact-tip comparison added in round 4 is
measured rather than assumed: at 250 commits the same example reports `compact_ms` 109.2 against
101.4 before the comparison existed, and `compact_peak_bytes` 27,976,878 — 7.90× the state,
unchanged — because the encoded candidate is released as soon as the temporary file holds it,
before the read-back that would otherwise overlap it. The comparison reads the committed payload
once, in 64 KiB pieces, so its cost is one more pass over the state-sized payload, small next to
the commit-phase variance on this host (22–33 commits/s).

**What the multiple is.** The 5.5× is not the host's adoption of the recovered state, which a
first reading of "one state plus a copy" suggests. The same run measures the two separately at
250 commits: `Journal::read_latest` alone peaks at 19,552,141 bytes (5.52× the
3,540,248-byte state) and `DurableHost::recover`, which adopts that result, at 19,607,898 bytes
(5.54×) — adoption adds 55,757 bytes, 0.02×. The multiple sits in the read pass, which at the
instant of its peak holds the encoded body it is checksumming, the state it is decoding, the
state it has not yet replaced, and the decoder's own scratch. The checkpoint path has its own,
larger peak: 27,976,878 bytes, 7.90× the state, over the 101.4 ms that compaction took in that
run — one encoded tip, the written bytes, the read-back of the temporary file and the records
`verify_checkpoint` materialises. Both are constants in the file's length, which is the claim;
neither is a constant in the state's size, which is why §7 states that limit rather than hiding it.

The surviving payload is byte-identical to the live state (`same_payload` in the tests), so a
checkpoint is a rewrite of the same state, not a re-encoding. Recovery after it, on a journal
that has since grown a 50-commit tail: at 150 commits, 48,205,899 bytes, peak 6,308,878 bytes
(5.57× the 1,132,898-byte state) in 939.5 ms; at 300 commits, 198,543,699 bytes, peak
23,503,632 bytes (5.54× the 4,245,698-byte state) in 1,769.7 ms; at 550 commits,
673,506,699 bytes, peak 76,348,702 bytes (5.52× the 13,833,698-byte state) in 6,417.7 ms. The
300-commit journal recovers in 1.77 s where the 250-commit append-only journal took 4.11 s,
and the 550-commit one in 6.42 s where its own pre-compaction file of 3.16 GB took 28.9 s.

**What the numbers do and do not say.** Streaming bounds memory; it does not by itself make
recovery fast. Every payload body is still read, checksummed and decoded so that revision
contiguity, payload-versus-commit pairing and the store identity are validated against what
the file actually holds — only the retention changed, which is why the 250-commit latency
improves 1.68× and the segment is not skipped. Compaction is the lever for both size and
latency, because after it there is one state to decode instead of 251. The write path is
unchanged: a commit still stores a whole state (3,900,067.5 bytes per commit in the
250-commit run's tail phase, 13,218,567.5 at 500), so checkpointing bounds the file of a store
that has been running, not the cost of any single commit — a delta or copy-on-write codec is a
separate, unmade change. Recovery latency on this host is also swap-sensitive: the 250-commit baseline
ran while the box held 9.6 GB in swap, so its 6,920.3 ms is an upper bound for that build here
rather than a device-independent constant; the peak-memory figures, which are the claim, do
not depend on that.

One re-measurement followed the review remediation that bounded the tail search's memory
(`docs/durable-store.md` §5): the 250-commit journal recovers at 19,607,898 bytes, 5.54× the state,
in 4,485.6 ms, against the pre-remediation build's 4,630.1 ms and the same 19,607,898-byte peak
run back-to-back on the same host. The remediated pass reads each body once more to fold it into the
running checksum, but that second read comes from page cache; the commit rate across these runs
varied 22–33 commits/s on the same host, which is the larger effect, so the peak — unchanged to the
byte — is the number that carries the claim.

**Still open** — and repeated in `docs/durable-store.md` §7 so the two do not drift:
compaction is manual (nothing in the crate decides *when*, and no caller here compacts on a
schedule); a checkpoint is a snapshot replacement, not a segment rotation, so there is no
replay from an older snapshot and no concurrent compaction; recovery holds a constant multiple
of one decoded state (5.52–5.58× measured across 2 to 1002 records, 5.52× for the read pass
alone) and at most one frame body at a time, and the checkpoint path peaks higher still
(7.90× the state), so memory is bounded by the state rather than by the file and not by a small
constant; the single-writer assumption is unchanged, so two processes still cannot share a
journal; and no power-loss claim is made anywhere in this section — the interruption results
are injected faults and real truncations of real files (`docs/durable-store.md` §6.2), not a
power cut.

## 13. Reconciliation over the consumption edge, and a write-side validity gate

A rewrite invalidates a block whose ordered sources changed and, transitively, every block that
consumed it. The rule was one-directional: `block_invalidated` asked only whether a *child* had
been dropped (`block.children.iter().any(|c| dropped.contains(c))`). Consumption is recorded on
both ends — the child's status becomes `Retired(Retirement::Consumed(parent))` and the parent
keeps the child in `children` — so invalidating the *parent* left the retired child in place,
naming a block the same pass had removed. `State::validate_provenance` refuses exactly that shape
(`check_retirement_status` returns `Defect::ConflictingBlockOps(child)`), and `Kernel::reconcile`
never validated its own result: it dropped the parent, kept the child and returned
`Reconciled { kept: [child], invalidated: [parent] }`. `DurableHost::reconcile` then appended that
state to the journal, so the corruption was durable — recovery validates on the way in
(`Kernel::from_state` → `State::validate_provenance` → `Fault::Defect`), which made the journal
unopenable rather than silently wrong.

Reproduction, red before the fix: fold messages 1–2 into `child`, fold messages 3–4 into `parent`
with `children: [child]`, rewrite message 3's content only, reconcile. Before the fix
`kept` held the retired child and `blocks` still contained it; the test failed at
`the child cannot outlive the parent that consumed it: it is retired under a block that is gone`.
After the fix the same reconciliation drops both, `invalidated == [BlockId(1), BlockId(2)]`, and
`validate_provenance()` is `Ok` — the child goes with the parent, and every block that consumed the
child then follows through the existing downward rule, so the closure is two-way and cascading
without a second traversal.

Two changes carry it. `block_invalidated` now returns true for a block whose status is
`Retired(Consumed(parent))` when `dropped` contains the parent **or** the parent is absent from the
map — the map still holds blocks during the fixpoint, because `reconcile` retains only after it, so
both arms are needed to cover a parent removed by the same pass and one missing for any other
reason. And `DurableHost::durably_record` now applies recovery's predicate before it writes:
`DurabilityError::InvalidState(Fault)` when `State::validate_provenance` rejects the candidate,
checked after the revision gate and before `journal.append`, so a state the recovery path would
refuse is refused on the way out. The gate is fail-closed and reports rather than repairs: the
journal is the only copy that survives a process, and a host that guessed which blocks to drop
would be inventing a commit nobody accepted. The cost is one provenance walk per commit, on a path
that already encodes and syncs the whole state; the invalidating test measures nothing because
there is nothing to measure — the walk is the same one recovery already performs.

Verification beyond the two reproductions: the durable test reopens the journal after the
reconciliation at a fresh incarnation and finds the same `commit_rev` with no blocks, re-projects
all six messages with `carry_all` (a real commit, not a no-op), folds one more block afterwards, and
recovers once more with that block present — so the repair is durable, explicit and does not
poison later acceptance. The gate test removes a block from the committed tip, bumps the revision,
and asserts `DurableError::NotDurable(DurabilityError::InvalidState(Fault::Defect(
Defect::ConflictingBlockOps(child))))` with the journal byte-identical and the previous position
still recoverable. `M57` (invalidation drops the parent's arm) and `S43` (the shared gate skips the
provenance check and records any candidate) are the mutants for the two guards; `S44` removes the gate's
call from the in-memory recorder alone and is caught only by its unit test, so the shared gate is
pinned on both paths rather than by accident.

The first review of this round found the in-memory recorder missing that gate. It is now one function,
`journal::check_candidate`, called by both recorders, and the unit test
`the_in_memory_host_refuses_a_state_recovery_would_reject` covers the path that has no filesystem behind it.

## 14. What the whole-artifact review found, and what closed it

The first review of the complete artifact (`f7c288a`, 350 files, blind, `openai/gpt-6.1-sol#low`)
returned **FAIL — four findings**. Two were behavioural, one was a soundness gap in the durability
boundary that §13 had claimed closed, and one was documentation drift. All four are fixed and each
behavioural one has a test that fails against `f7c288a` itself, so the finding is reproduced rather
than merely believed.

**FR-1 (High), the gate was weaker than recovery.** `journal::check_candidate` called
`State::validate_provenance` only, while `Kernel::from_state` also ran the projection invariants
(`check_accounting_state`: `UnboundAccounting`, `Contradictory`, `Unaccounted`,
`OmittedWithoutReason`, `DanglingCover`, `CoverOnRetiredBlock`, `CoverNotInBlock`). A caller-supplied
next-revision candidate with an intact block graph and a dangling cover was therefore appended and
then refused on recovery — exactly the persist-then-refuse failure the gate exists to prevent, and a
direct contradiction of §13's sentence "the gate also refuses a state recovery would reject". The
repair is not a second check beside the first: `State::check_recoverable` now holds both predicates
(`validate_provenance` then `check_accounting_state`), `Kernel::from_state` calls it, and
`check_candidate` calls it, so the write side and the read side run one function and cannot drift.
A legal post-rewrite gap stays legal — an empty accounting map is a declared gap, not damage — which
the third assertion of `the_durability_gate_refuses_a_projection_recovery_would_reject` pins.
`S45` removes the projection half and is caught by both recorders' tests.

**FR-2 (Medium), the range spelling skipped the tier guard.** `expand_range` never called
`check_tier_above_children`, which the list spelling calls, so a `FoldRange` parent could consume a
higher-tier child. `Kernel::accept` only `debug_assert!`s provenance, so a release build could accept
it and then the durable recorder would refuse the result. The range now applies the same guard.
`a_range_fold_refuses_a_parent_below_its_child_tier` fails at `f7c288a` by *preparing successfully*
(`called Result::unwrap_err() on an Ok value`), and `M58` removes the guard.

**FR-3 (Medium), the cover ordinal used the wrong index.** `Disposition.cover` indexes the
block-producing ops of the proposal, but `check_range_coverage` compared it with the ordinal among
all ops, so any non-producing op before a range — a `Restore`, an `Unfold`, a `Refold` — shifted
every cover by one and the valid batch was rejected. The check now takes the pending-block index
separately and keeps the op ordinal for diagnostics. `a_restore_before_a_range_shifts_the_cover_ordinal`
fails at `f7c288a` with `Range { op: 1, err: NotContiguous { at: MsgId(3) } }` on a batch that is
correct, and `M59` restores the confusion.

**FR-4 (Medium), the documents contradicted the code.** Four current-facing claims were false:
`README.md` said "no filesystem code" while `src/store/` writes and syncs real files; the "Explicit
limits" bullet said references carry "no store component" while every `MsgRef`, `BlockRef` and
`RenderView` carries `store` and `incarnation` and `Kernel::check_scope` refuses a foreign one with
`RefError::WrongStore`; `docs/kernel-v2-contract.md` required every active block to have a cover
while its own projection rules permit inert coverless blocks after an explicit retain; and its
residual section still listed compaction as unavailable while `Journal::compact` implements it. All
four are reconciled in place, and the residual that does remain is stated as what it is: the store
identity is *carried but not derived*, so `Kernel::new`'s fixed `StoreId(0)`/`Incarnation(0)` still
makes two stores bootstrapped through the default collide. Historical records — `docs/assessment.md`,
`docs/store-identity-and-view-fencing.md`, this report's earlier rounds — keep their dated claims and
are marked as records, not current guarantees.

## 15. The renderer carried the same quadratic walk

Round five reviewed the artifact at `fe25fe0` blind and returned **PASS WITH FINDINGS** with one
Medium: the position rule, the directory sync, the floor bound and the validation pass all held, but
`RenderWalk::push` (`src/kernel/fold.rs`) asked `Kernel::check_cover` once per emitted message, and
that wrapper built a fresh source set for the block on every call. So `Kernel::projection` had been
made linear while `Kernel::render` — the path a reader actually takes to see the accepted projection
— still walked a block's sources once per covered message: `O(N² log N)` in the width of a block.
The round-four test measured only `projection`, which is why the review question "is covered-message
validation proportional to block width" could be answered with a yes that did not cover rendering.

The count now lives in `RenderWalk` (`sources: BTreeMap<BlockId, BTreeSet<MsgId>>`) and is passed to
`State::check_cover`; the two-argument `Kernel::check_cover` wrapper is gone. `tests/projection_cost.rs`
brackets `Kernel::render()` as well as `Kernel::projection()` on the same wide-block fixture and
asserts the same growth ratio. Measured allocations:

| width | projection, cached | projection, per message | render, cached | render, per message |
| --- | --- | --- | --- | --- |
| 64 | 35 | 867 | 101 | 920 |
| 256 | 117 | 11,637 | 331 | 11,806 |
| 1024 | 447 | 178,623 | 1,251 | 179,253 |

`S51` re-introduces the per-message source set in the renderer and is killed by the two rendering
bounds (`2 passed; 2 failed`), exactly as `S48` is killed by the validation bounds.

One harness-level lesson came out of this: the allocation counter had been process-wide, and because
`cargo test` runs these tests in parallel one test could charge another — a run reported 357,429
allocations at width 1024 instead of 179,253, and the ratio assertion passed on a defective build.
The counter is thread-local now, and each measurement runs on its own thread's count alone.

## 16. Closing verification: three documentation and test-strength gaps

The closing review read the artifact at `39bae7a` blind and returned **PASS WITH FINDINGS**. Every
behavioural question was answered in the artifact's favour — the withdrawal-then-refold projection
is refused at acceptance, one predicate guards acceptance, both recorders and recovery, a reopened
journal discharges its directory sync before it acknowledges, an over-long floor file is refused
from the metadata before a byte is allocated, and covered-message validation is one walk per block
in `projection` and in `render`. The three findings were about how well the code is described and
how strongly one of its guarantees is held.

`docs/durable-store.md` called `State::check_recoverable` "two predicates, not one" while the same
section said one function serves both paths; the code is one predicate composed of two parts, and
the sentence now says so. `REPORT.md`'s round-four note still described `DuplicateBlockPosition` as
"unreachable by construction", which stopped being true when the rule moved to the gate at
`src/kernel.rs:1640-1655`; the note keeps its history and now carries a supersession line.

The third was a real gap in test strength. The refusal test checked the error, that nothing was
recorded and that the accepted projection still rendered — but never compared the kernel's state
across the refusal, so the rollback at `src/kernel.rs:924-927`
(`let before = self.state.clone(); self.publish(…); if let Err(error) = self.state.check_recoverable() { self.state = before; return Err(error); }`)
could be deleted without a failing test. The obvious repair, asserting `host.kernel.state()` around
`host.accept`, does not discriminate: `DurableHost::accept` stages a clone and assigns `self.kernel`
only after a successful record, so the host path cannot show a half-applied state. With the
rollback replaced by `let _ = before;`, the host-level assertion still passed. The test now drives
the kernel directly — `let mut direct = host.kernel.clone(); let before = direct.state().clone();`
then `direct.accept(&h, &p)` and `assert_eq!(direct.state(), &before, "a refusal that publishes
before it checks must restore the pre-commit state")` — and it fails on that mutation, showing
`commit_rev: CommitRev(3)`, `next_block: 3` and an extra `BlockId(2)` against `CommitRev(2)`.

`M60` keeps that guarantee honest: it drops the rollback and is killed by the strengthened test
alone (`64 passed; 1 failed`). The inventory is 115 mutants — 64 kernel, 48 store-backed and three
adapter — and the suite is 227 tests plus one `compile_fail` doctest, 228 runs.

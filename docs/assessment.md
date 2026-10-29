# Prototype assessment

**Status:** exploration complete. The repaired bounded kernel was independently
verified — 51 conformance tests pass, 21/21 mutants killed, all first-review
findings resolved. The broader contract does **not** survive unchanged: durable
view publication and cross-store/restore fencing remain explicit gaps.

**Scope:** the transactional state machine only. No compression policies, wire
adapters, general ACP implementation, or production durability claim.

**Governing contract:** `docs/contract.md`.

## Required contract amendments

1. Define epoch allocation and never-reuse across restart. An epoch is a
   namespace/fence, not a content hash: rewriting back to earlier bytes must not
   resurrect old references.
2. Separate immutable source identity, presented-view identity, history revision,
   and accepted commit revision. A source item is not identified by its position in
   a transient model view.
3. Separate reference validation from proposal acceptance. Old view references can
   survive an append when exact source binding remains valid; a prepared candidate
   is stale after append and must be prepared and host-validated again. Candidate
   revision checks are exact equality, not ordering inequalities.
4. Define rewrite reconciliation evidence. Matching raw IDs alone is insufficient;
   preserve exact content and the declared ordering/group structure, or invalidate
   dependent state. Old-epoch capabilities remain invalid even when state is
   explicitly migrated.
5. Bind host approval to an exact candidate and its captured base, rather than
   treating approval as an unscoped boolean.
6. Define a durable joint host/kernel commit and its recovery linearization point.
   In-memory kernel acceptance is not durable host acceptance. Recovery must select
   a complete binding, with persistent duplicate detection or an equivalent
   stale-operation rejection mechanism.
7. Define structural equality for deterministic planning, including projection and
   provenance accounting. Keep reporting timestamps outside correctness decisions.
8. Persist the CURRENT accepted accounting, not only historical accepted proposals.
   Retained/covered overlap must remain inspectable after commit and recovery;
   dangling coverage must fail closed. Reconciliation that creates an unaccounted
   gap must report it, not silently publish a complete projection.
9. Reject unknown or unordered filtered-view selections atomically; do not silently
   skip them. Reject retain+omit; permit retain+cover as explicit pinned overlap.
10. Fence old-epoch mutating accepts before duplicate lookup. Historical receipt
    lookup is a separate observational operation and authorizes no mutation.
11. A reconciliation rejection must not append a journal record or masquerade as a
    durability failure.
12. Specify the journal fault model: distinguish an uncommitted tail from a damaged
    committed prefix, require exact payload/decision revision equality, and fail
    closed on mismatched committed bindings.
13. Specify view-publication durability. Persist the view and its allocation before
    external publication, or use a fresh recovery incarnation that invalidates all
    pre-crash outstanding views. Persisting only accepted compression commits is
    insufficient to promise never-reused presented-view identity.
14. Scope epochs/views by a durable history/store identity. Restoring an older
    backup or forking/importing a log additionally needs fresh incarnation/fencing
    rules; a stored StoreId alone does not prevent rollback reuse.

## Verdict by scenario

| Scenario | Observed result |
|---|---|
| Unrelated append after a view was issued | Exact source refs remain valid; old prepared candidate rejects |
| Rewrite: changed bytes, order, grouping or inserted source between covered messages | Dependent blocks invalidate; unchanged structural sources may explicitly reconcile |
| Rewrite back to original bytes | Old-epoch refs do not revive |
| Competing proposals, duplicate/lost-ack retry | One application; same-epoch duplicate returns historical receipt; old-epoch accept rejects |
| Commit crash cuts, missing/swapped payload, torn committed prefix | Recover complete binding or reject; never silently mix host/kernel states under the declared typed-log model |
| Filtered selection or accepted projection would lose accounting | Reject or report explicit gap, not silent omission |
| Independently bootstrapped histories with identical contents | Reference capabilities collide: cross-store isolation is NOT implemented |
| Publish view only in RAM, crash, recover, issue a different view | View ID can be reused: durable publication identity is NOT implemented |

The core C1–C6 intentions are implementable for a single lineage with explicit
lifecycle choices. The experiment does not justify claiming a complete crash-safe
ACP kernel or an unchanged contract.

## Review interpretation

An independent targeted contract review identified the same missing dimensions but
supplied two unsafe formulations that are not adopted here: reference validity
cannot be specified by a backwards history/kernel revision inequality, and an
in-memory accept lost before persistence cannot automatically be recognized as
durably committed after restart. The protocol must define its durable decision
point and acknowledgement boundary explicitly. Per-item identity and whole-view
identity also need distinct definitions.

## Test and execution evidence

- Prototype: std-only Rust, no dependencies, no compression policies or adapters.
  Library: **1,459 LOC** across four modules; tests: **1,303 LOC**.
- Repaired conformance run: **51 passed, 0 failed**, exit 0, executed in a
  fixture-pinned sandbox with a `review-exec/v1` receipt.
- Frozen tree digest at that run: `sha256:3eb9ec3baa646a61a95cf8d4378650ae8d5e471bc94e43c46111ef948a6d5ae7`;
  test binary SHA-256 `6b745a5c24462d2ead0c087fd384f82f4e9cf5f9f71fb5f7b73f6139123d6af3`.
- Final editorial-only correction tightened two comments after targeted review; a
  recursive diff confirmed no executable source changes. Rebuilt offline and reran
  51 tests successfully. Final frozen tree
  `sha256:3ac9598ef5dfa94f1f19e0ba518531de4418d5f66f89e149ae73bc55e7e21a6d`;
  binary SHA-256 `51dbd5434f346e6e519087e7dd2118ed66b182b8b6fb7be296c659157c9b01cd`;
  the corresponding sandboxed run also passed 51/51.
- Historical first pass: **42 tests passed, 12/12 mutants killed**, independently
  reproduced. The blind first review nevertheless found missing cases; those are
  now in the final suite.
- Final mutation result independently reproduced: **21/21 mutants killed**, no
  compile failures, restored baseline **51 passed**. Raw log: `MUTATION-EVIDENCE.log`.
- Dispatcher-added repeated-prepare determinism check (verification copy, not part
  of the frozen bundle): **136 size/selection cases passed**, comparing complete
  prepared values and accepted state before/after.
- Cross-store counterexample: **two independent stores with identical initial
  history produce equal source references, and one store accepts the other's
  reference.** Epoch fencing currently means within one lineage only. Cross-history
  isolation requires an additional durable history/store identity.
- View-identity crash counterexample: bootstrap store; issue filtered view
  `[m1,m2]` only in RAM; recover from the last durable commit; issue `[m1,m3]`.
  Both get the same ViewId, and the old `m1` reference validates under the new
  selection. The crate already declares views issued since the last commit
  non-durable; this demonstrates why that boundary must be part of the contract
  rather than mistaken for crash-safe publication.
- **Not run by any reviewer:** the mutation harness — sandbox presets permit the
  pinned test binary only. Mutation results were reproduced by the dispatcher
  outside the review sandbox.

The tests cover append-valid references versus stale candidates, view-slot
ambiguity, competing/duplicate proposals, changed-content/order/group rewrites,
rewrite-back-to-original-content, partial history, crash boundaries and lost
acknowledgements, and malformed/mixed log records. These are bounded counterexample
tests, not exhaustive verification.

Author-documented scope decisions: groups are immutable once published (late
members require rewrite); views bind source snapshots, not provider-visible bytes;
proposal IDs are caller-supplied idempotency tokens; accept re-derives candidates;
reconciliation requires exact structural source matches; materialization alone is
not a durable commit; payload and commit revision equality is mandatory. Targeted
review confirms repairs, not production certification.

## Independent first review

A blind first review ran the frozen bundle (42/42 green) and returned six findings.
All five behavioural findings were real; the sixth was a review-bundle staging fault
(`mutants.sh` was not copied into the reviewed artifact), not a crate defect.

Repairs added regression coverage for old-epoch duplicate acceptance, silent
filtered-view selection loss, contradictory retain+omit metadata, and host
reconciliation error attribution. The accepted-accounting finding was partially
correct: the applied-proposal ledger retained original dispositions, but did not
define the current projection across reconciliation; the repair adds explicit
current accounting with recovery validation.

A targeted re-verification then confirmed: FR1–FR5 resolved with discriminating
tests and matching mutants, FR6 staging repaired, 51/51 via a fresh sandbox run,
and no new regressions. Its mutation limitation (inspection only) was closed by the
dispatcher's separate 21-mutant rerun. Two comment inaccuracies it flagged were
corrected with no executable change. This was re-verification, not ship
certification; the boundary counterexamples above remain genuine contract limits.

## Reproduce

```sh
cargo test           # 51 passed
./mutants.sh         # run in a scratch copy: it edits and restores src/
```

## Limits

A crash model can discriminate old/new/mixed state under declared persistence
primitives. It cannot establish actual filesystem durability, storage-controller
behavior, database isolation, multi-writer fencing, or provider exactly-once
delivery. Those remain host obligations and integration tests, not achievements of
this prototype.

The executable model has one history lineage and its recovered store. Epoch/view
allocation in that model is not a proof of globally unique capabilities across
independently bootstrapped stores, cloned logs, or rollback to an older backup. A
production contract must scope capabilities by an immutable history/store identity
and define rollback/import fencing, or explicitly exclude those operations. Exact
structural equality checks are not authentication.

The successful tests support a narrower statement than "the contract survives
unchanged": the core safety intentions are implementable after lifecycle decisions
are made explicit. The model does not validate rendered model bytes, pending
tool-exchange completion, summary fidelity, or compression usefulness.

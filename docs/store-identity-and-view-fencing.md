# Store identity and view fencing — evaluation

> **Historical record.** This note documents the counter-based prototype that PR #1
> built and the gaps it left. It is kept as implementation evidence, not as
> specification: `docs/recovery-contract-spec.md` is now normative for recovery
> identity and rollback state, and supersedes the design argued here wherever the two
> differ. Its §1, §6.4 and §7 describe the counter variant — the mechanism the
> specification replaces — and are preserved because they record what was measured,
> including the counterexample that motivated the replacement.

Status: **evaluated, not implemented.** These are the two gaps the transactional
prototype deliberately leaves open (`README.md` "Explicit limits", contract
amendments 13 and 14 in `docs/assessment.md`). This note records what a minimal
implementation would have to do, at what cost, and why it is a separate round
rather than a patch to this prototype.

Later note (current code, not the record above): references and views now *do*
carry `store: StoreId` and `incarnation: Incarnation`, and `Kernel::check_scope`
refuses a foreign one with `RefError::WrongStore`. The collision below survives
only because the identity itself is still caller-supplied and defaults to the
fixed pair `StoreId(0)`/`Incarnation(0)`; nothing derives it from durable bytes.
The §1 table therefore describes the mechanism that remains, not the reference
shape that has since changed.

## 1. What is actually broken today

Both failures are already executable, not hypothetical:

| Gap | Reproduced by | Mechanism |
|---|---|---|
| Cross-store collision | `documented_boundary_cross_store_refs_collide_without_a_store_id` | A reference is `(epoch, view, id, seq, content)`. Two stores bootstrapped from identical bytes reach the same epoch, mint the same view ids and therefore issue **equal** references; one store's `validate_ref` accepts the other's reference. |
| View-id reuse after crash | `dispatcher_documents_unpersisted_view_identity_reuse_after_crash` (dispatcher verification copy, not in the frozen bundle) | Views issued since the last commit are RAM-only, so `next_view` recovered from the durable payload does not account for them. After restart the kernel hands out the same `ViewId` for a *different* selection, and an old reference then validates against content it never saw. |

A third case is adjacent and shares the same root cause: **rollback**. Restoring an
older log restores that log's counters, so ids that were issued after the restored
snapshot can be issued again. `Kernel::from_state` lifts `next_block`/`next_view`
above whatever survives *in that state* — which is exactly the wrong direction for
a rollback, because the abandoned future is not in the state at all.

## 2. Why `Epoch` does not already solve it

`Epoch` fences *within one lineage*: a rewrite increments it and old references are
rejected. It is a rewrite counter, not a store or process identity, so it cannot
distinguish two independent stores (both start at 1), and it is restored verbatim
by rollback. Anything that has to survive a restart, a clone or a restore needs an
identity that is **not** derived from position or content.

## 3. Durable `StoreId`

Required properties:

1. Allocated once, at bootstrap, before any capability is issued.
2. Never reused by a different store — including after re-initialisation of a
   store whose data was deleted.
3. Present in every capability (references, views, blocks), so a foreign
   capability fails by comparison rather than by luck.
4. Persisted with the durable records, so recovery adopts the id it actually
   recovered and can reject a record from a different store.

Options:

| Option | Shape | Cost | Weakness |
|---|---|---|---|
| **A. Host-supplied** | `Host::bootstrap(store, history)` | cheapest; no randomness; keeps the crate deterministic | uniqueness becomes a host obligation; a careless host recreates collisions |
| **B. Random at bootstrap** | 128-bit `StoreId` from the OS/host entropy port | ~10 LOC at bootstrap | introduces an entropy port into a `std`-only, dependency-free crate; tests must inject it |
| **C. Explicit incarnation + host id** | `StoreId` (host) + `Incarnation(u64)` bumped on every recovery | most precise; makes rollback observable | two new axes to thread through every identity |

Recommendation: **A + C**. The prototype stays deterministic (no entropy port,
tests stay reproducible), the host owns uniqueness — which is where the durable
namespace actually lives — and the incarnation gives a property a bare `StoreId`
cannot give: *detecting* that a store was restored from a backup rather than
resumed.

Minimal change surface:

- `StoreId` and `Incarnation` opaque newtypes (`src/lib.rs`), `State` carries both.
- `MsgRef` becomes `(store, incarnation, epoch, view, id, seq, content)`; `View`
  gains the store and incarnation it was cut in. `validate_ref` rejects a foreign
  store before any other check, and reports a distinct error so a host can tell
  "wrong store" from "stale".
- Journal: the bootstrap payload carries the store id and incarnation; recovery
  rejects a record whose store id differs, and refuses to *lower* the incarnation.
- Tests: two stores with identical bytes; a foreign ref; a restored log (rollback)
  whose abandoned views/refs must not validate; incarnation monotonicity.

Estimated size: **~120–180 LOC of library code plus ~200 LOC of tests**. It is not
a large change, but it changes the shape of every capability, so it invalidates the
frozen evidence set and the existing mutant markers — which is the whole reason it
is a separate round.

## 4. View-publication fencing

Two independent questions hide behind one word:

**(a) May a published `ViewId` ever be reused?** Today, yes, after a crash. Two ways
to stop it:

| Option | Mechanism | Cost | Consequence |
|---|---|---|---|
| **Persist-before-publish** | Journal a view record (or extend the payload) before the id leaves the kernel | a durable write per issuance | publication becomes a durability operation; turns a cheap per-turn step into an fsync; needs a third record kind and a recovery rule for a view record with no later commit |
| **Incarnation fencing** | Views are scoped by the incarnation that issued them; recovery bumps the incarnation, so every pre-crash view is unknown | ~20 LOC, composes with §3 | pre-crash views become unusable — which is already the declared semantics ("view ids are session-scoped capabilities, not durable authority") |

**(b) Must the kernel know what the host actually rendered?** No, and it should not:
views are source-binding snapshots, and the rendered-bytes question is a host
obligation (documented limit). Fencing must not be confused with byte-level
identity.

Recommendation: **incarnation fencing as the contract default**, persist-before-
publish as an explicit *host* policy for the rare host that must survive a restart
mid-turn with outstanding views. That keeps the cheap path cheap and makes the
expensive guarantee opt-in and visible.

Contract wording this implies (replacing the current hand-wave in amendment 13):

> A presented-view identity is valid only within the incarnation that issued it. A
> restarted kernel MUST NOT reissue a view id, a block id or an epoch that could
> have been observed before the restart. A host that requires an issued view to
> survive a crash MUST persist it before exposing it, and MUST accept that
> publication is then a durability operation.

## 5. What this evaluation does *not* claim

- No implementation, no new tests, no mutant coverage for these two gaps.
- The estimate above is a design estimate, not a measured one.
- Neither gap affects the C1–C6 transactional properties already verified; both
  are about **capability scope**, not about commit or recovery correctness.
- Fencing does not make external storage honest: equality and ids are still not
  authentication.

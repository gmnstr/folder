# folder recovery contract — identity, rollback sequence, and the host/kernel boundary

**Status:** specification, 2026-10-30. Nothing here is implemented. PR #1
(`feat/store-identity-and-incarnation-fencing`, head `c0d8507`) is unmodified by this
document.
**Reviews:** the recovery/identity portion of `docs/contract.md` (C1–C6) as built by
that PR.
**Authority:** this document is normative for recovery identity and rollback state.
`docs/store-identity-and-view-fencing.md` is retained as the historical record of the
counter variant that preceded it — implementable evidence of what was built and what
failed, not a specification. Where the two disagree, this document governs and the
older one is the artifact being corrected.
**Counterexample preserved:** the self-consistent-restore revival, measured by a
dispatcher-side probe (not committed) and pinned on PR #1 by
`tests/conformance.rs::a_stale_recovery_point_voids_the_fence_instead_of_detecting_the_rollback`.
**Code references are pinned to PR #1 head `c0d8507`.** `main` at `0f2d0d1` has no
`check_scope`, no `RecoveryPoint`, and no renamed rollback test, so every `file:line`
below is a pointer into that branch, not into `main`.

---

## 1. Finding — one field is doing two jobs

The branch carries a single value, `Incarnation(u64)`, and uses it for both of these:

| use | code | algebraic requirement |
|---|---|---|
| discriminate capabilities minted in different lives | `check_scope` compares `r.incarnation != state.incarnation` → `StaleIncarnation` (`src/kernel.rs:625-637`) | **uniqueness** — no order, no memory |
| detect that a log is older than what this store already published | `state.incarnation < point.incarnation_floor` → `IncarnationRegressed` (`src/journal.rs:255-266`) | **monotonicity over a durable floor** — order, and memory that survives the restore |

One `u64` cannot be both. Concretely, the branch pays three prices, each observed in
this round:

1. **Derived identity repeats.** `Kernel::fence` computes
   `incarnation = max(recovered, floor).next()` (`src/kernel.rs:446-449`). Uniqueness
   is then inherited from the log's memory of the last value — which is exactly what
   a restore destroys. Restore the log and the point together and the next recovery
   reopens the same number; the abandoned capability revives once the restored view
   counter reaches its id. Pinned by the test named above.
2. **The fence needs a durable write before any capability is published.** Because
   identity is derived, an unrecorded bump does not survive, so the second restart
   repeats the identity — the residual documented as "an unrecorded fence does not
   fence". Hence `persist_fence()`, a state write whose only purpose is to make
   uniqueness true.
3. **A host cannot inject a random identity.** `RecoveryPoint.incarnation_floor` is
   a *lower bound on what the log must already hold*, not an identity to adopt.
   Measured against this tree:

   ```
   Err(IncarnationRegressed { durable: Incarnation(1), floor: Incarnation(6840143423593250818) })
   ```

   (dispatcher-side probe, not committed.) The random value is read as "this log lost a newer
   incarnation" and refused before adoption.

**Root cause is structural, not a bug.** Uniqueness is satisfied by *forgetting
nothing*; monotonic detection is satisfied by *remembering everything*. A restore
erases memory. Any design that derives identity from remembered state inherits the
revival; any design that relies only on freshness cannot order anything.

**Amendment.** Split the value into two fields with different writers, lifetimes and
failure modes: a **random incarnation identity** (host-minted, per recovery,
unordered) and a **monotonic rollback sequence** (host-authoritative, per store,
optional). The reference carries the first and never the second, so the sequence can
advance without invalidating a single live capability.

---

## 2. The two guarantees, kept apart

| | **G1 — stale-reference fencing** | **G2 — rollback detection** |
|---|---|---|
| Promise | a capability minted in one recovery never validates in another | a log older than this store's published state is refused before adoption |
| Needs | a **unique** incarnation per recovery | a **monotonic** sequence plus a floor that survives restores |
| Memory | none | external, monotone, never rolled back |
| Failure mode if unavailable | abandoned capability revives | stale log is adopted silently; durable work in the lost future is discarded without notice (capabilities from that future still fail G1) |
| Cost | one CSPRNG draw per recovery | one extra durable write per commit, with an ordering constraint (§7) |
| Status | **required default** | **optional** |

Relation: **the two are independent; neither implies the other.** G1 is uniqueness
without order, G2 is order with an external floor. It is tempting to think G2 subsumes
G1 — if a stale log is never adopted, the log's sequence never repeats, so a counter
identity would never repeat either. That reasoning fails on two counts:

- **G2 accepts an equal state.** The floor refuses a log *older* than it; a log whose
  seq equals the floor is a legitimate restart and is adopted. Two recoveries from
  that same log therefore open the same sequence value, and if identity were derived
  from the counter, the identity repeats — G1 fails while G2 is working correctly.
- **G2 says nothing about recovery within one log.** Choosing a fresh incarnation each
  time is a separate act. The counter variant in PR #1 had to add `persist_fence` — an
  extra durable write whose only job was to make the number change — precisely because
  ordering did not supply uniqueness.

**G1 does not imply G2** either: a random identity is unique without being ordered, so
no comparison is possible. The practical consequence is the one that matters: G1 is
cheap and mandatory, G2 is expensive and optional, and any design that makes G2 a
*prerequisite* for G1 — by deriving identity from a counter — has made the cheap
guarantee depend on the expensive one.

---

## 3. Normative model

```
StoreId(u128)          // host-allocated namespace; stable for the life of the store
Incarnation(u128)      // opaque identity of one recovery; unordered; never derived
RollbackSeq(u64)       // monotone counter over durable states; ordered; external floor
```

A capability is a seven-tuple; **`rollback_seq` is deliberately absent**:

```rust
pub struct MsgRef {
    pub store: StoreId,
    pub incarnation: Incarnation,
    pub epoch: Epoch,
    pub view: ViewId,
    pub id: MsgId,
    pub seq: Seq,
    pub content: String,
}
```

`State` carries `store`, `incarnation` (informational — what the state was written
under), and `rollback_seq` (the durable position of this payload). The floor is the
only value the host keeps outside the log, and only when it wants G2.

---

## 4. Minimal host/kernel API

The kernel stays deterministic: no entropy, no clock, no I/O. The host mints the
identity and the kernel adopts it verbatim.

```rust
pub struct RecoveryPoint {
    pub store: StoreId,
    pub rollback_floor: Option<RollbackSeq>,   // None = G2 not used
}

pub enum RecoverError {
    ForeignStore { expected: StoreId, found: StoreId },
    RollbackDetected { durable: RollbackSeq, floor: RollbackSeq },   // G2
    IdentityReuse { incarnation: Incarnation },
    InvalidState(Fault),
    Empty,
}

impl Host {
    /// First start of a store: no durable state yet.
    pub fn bootstrap(store: StoreId, history: History, incarnation: Incarnation)
        -> Result<Host, HostError>;

    /// Open a recovered store under a freshly minted identity.
    pub fn recover(point: RecoveryPoint, history: History, log: Log, incarnation: Incarnation)
        -> Result<Host, RecoverError>;

    /// What the host must persist next: the store, and the floor if G2 is in use.
    /// Call after an accepted commit to learn the seq that commit made durable.
    pub fn recovery_point(&self) -> RecoveryPoint;
}
```

Normative rules on this surface:

- **A1** `recover` MUST adopt `incarnation` verbatim. It MUST NOT increment it, derive
  it from recovered state, or substitute a default.
- **A2** `recover` MUST reject `incarnation == recovered_state.incarnation` with
  `IdentityReuse`: a repeated identity means the host reused a value, and adopting it
  reintroduces exactly the collision the axis exists to prevent. This is the only
  reuse a kernel can observe; the rest is the host's entropy obligation (§6).
- **A3** The identity check MUST precede every other reference check except
  `ForeignStore`, and MUST report a distinct error. Order stays: store → incarnation →
  epoch → view → content/order (`src/kernel.rs:642-646` today).
- **A4** `RollbackSeq` MUST NOT appear in a capability, a view, or any accepted
  projection keyed by capability. It is store state, not identity.
- **A5** Recovery MUST NOT write. A refusal (`ForeignStore`, `RollbackDetected`,
  `IdentityReuse`, `InvalidState`) leaves the log byte-identical.
- **A6** The optional axis degrades to `None`: a host that supplies
  `rollback_floor: None` gets G1 and no G2, and MUST NOT be able to infer detection
  from any other surface.
- **A7** An `Entropy` port is a permitted *alternative* to host-minted identity (same
  signature, `fn incarnation(&mut self, store: StoreId) -> Incarnation`) and MUST be
  called exactly once per recovery, after the process exists. It is not the default:
  keeping the kernel deterministic is why the value is an argument.
- **A8** An identity MUST NOT be persisted for reuse. There is no API to record one
  and no parameter that carries a previously used one; a host holding an old value has
  no supported way to present it, and A2 rejects it if that value is also the one in
  the recovered state.

A8 deletes `persist_fence` outright rather than reworking it. That function existed to
make a *derived* identity differ between restarts; with a minted identity there is
nothing for it to do, and keeping a write that only serves a property the design no
longer needs would invite the counter variant back through a side door.

---

## 5. Lifetimes

| value | lifetime | durable? | may it be restored as evidence? |
|---|---|---|---|
| `StoreId` | store | yes, host-side | yes — it is a namespace, not a claim of freshness |
| `Incarnation` | one recovery (process) | stored in payloads as the label of the views they contain | **no** — never compared across recoveries, never reused, never persisted for adoption |
| `RollbackSeq` | store | yes, in every payload + external floor | yes, for ordering only |
| `ViewId` | one incarnation | no (RAM) | ids may be reissued; identity is `(incarnation, view id)` |
| `Epoch` | one history lineage | yes | yes |
| `BlockId` | store | yes | yes |
| `CommitRev` / `KernelRev` | store | yes | yes, for log integrity only |

Two rules follow, and they are the whole design in two sentences:

- **Nothing that must be unique may be restored.**
- **Nothing that must be restored may be treated as evidence of freshness.**

---

## 6. Entropy freshness

- **E1** ≥128 bits from a CSPRNG, drawn **once per recovery**. 64 bits is defensible
  (collision ≈ 2⁻³² over 2³² recoveries) but is not the default.
- **E2** Drawn **after** the process exists — not at library initialisation, not
  cached across recoveries, not inherited across `fork()` without reseeding. A
  process that forks MUST draw after the fork.
- **E3** MUST NOT be derived from time, pid, counter, content, history, the log, the
  store id, or any field a restore could reproduce. Derivation is how the counter
  variant happened; it must not be reintroduced under a new name.
- **E4** Entropy failure is **fail-closed**: no silent fallback to a counter or a
  timestamp. A silent fallback restores the exact defect this specification exists to
  remove, and it would be invisible in tests.
- **E5** The kernel's only entropy check is A2 (repeat of the recovered value). A
  stuck source that yields the same value across two recoveries of *different* logs is
  undetectable in-kernel — that is a host fault model, and the host should assert
  freshness at its own boundary.

### 6.1 Why freshness replaces the fence

With a fresh identity per recovery, the pre-crash capabilities carry a different
incarnation and fail `StaleIncarnation` with no durable write at all. The residual
"an unrecorded fence does not fence" therefore disappears on the identity axis: there
is nothing to record for G1 to hold.

### 6.2 Why freshness survives a restore

A restore brings back bytes, not entropy. The restored kernel mints a *new* identity,
so capabilities minted in the lost future fail rather than revive — including in the
exact counterexample of §10. This is the property the counter variant cannot have.

### 6.3 Continuity is remapping, not identity reuse

A host may want a restart treated as continuous: the operator's session continues and
a client's references keep working. The way to get that is **not** to re-present the
old identity — that is what A8 forbids and what I1 rules out, and an earlier draft of
this section contradicted both by offering it as an opt-in "continuity mode". Reusing
an identity to preserve continuity would also hand back exactly the revival
counterexample of §10, with the host's blessing and no diagnosis.

Continuity is instead a **remapping** performed by the host:

1. recovery mints a fresh identity and opens the store under it (I1, A2);
2. the host re-issues the views it needs and receives new capabilities;
3. the host translates its own stable handles — session ids, message ids, its
   persisted handle table — onto the new capabilities.

Only step 3 is durable, and it stores *host handles*, never an `Incarnation`. Every
capability minted before the restart fails G1 and is replaced, which is the point:
a client handle that survives is one the host deliberately re-anchored, not one that
validated itself by accident.

The cost is stated plainly: **every live capability dies with the process**, and a host
that wants resumable sessions pays one re-issue pass per recovery. That is the price of
G1 being unconditional, and it is cheaper and more predictable than a mode switch whose
failure appears only after a restore.

---

## 7. Crash ordering

Two write streams exist; only one of them is ordered.

**Identity axis (no ordering requirement).** A crash loses the identity; the next
recovery mints another. Nothing has to be flushed first. This is the entire
ordering simplification the split buys.

**Rollback axis (one rule).** The floor MUST never lead the log:

- **C1** The floor is advanced **after** the payload carrying that `rollback_seq` is
  durable (payload + commit record both present). Advancing it earlier means a crash
  between the two writes leaves `floor > log`, and the next *legitimate* restart is
  refused — a false rollback.
- **C2** The floor MAY lag arbitrarily. Lag costs detection window only: a rollback
  to a log whose seq is at or above the floor goes undetected.
- **C3** Initial floor is 0 (`RecoveryPoint { rollback_floor: Some(RollbackSeq(0)) }`),
  valid for the first bootstrap and for any number of restarts of the same log.
- **C4** Recovery writes nothing (A5); the first post-recovery durable write is the
  host's choice, and the floor advances only after it.
- **C5** The log's torn-tail rule is unchanged and independent: an unpaired tail is
  discarded, never repaired by the floor. A floor never compensates for a torn tail,
  and a torn tail never advances the floor.

| crash point | log state | floor state | next recovery |
|---|---|---|---|
| after payload+commit, before floor advance | seq N | ≤ N−1 | accepted; detection window narrowed |
| between payload and commit | seq N−1 | ≤ N−1 | torn tail discarded, accepted |
| after floor advance, before response | seq N | = N | accepted, idempotent |
| floor advanced first (violating C1) | seq N−1 | = N | **refused** — false rollback, host bug |
| restore of an older log with a current floor | seq < floor | = N | `RollbackDetected` (G2) |
| restore of an older log and an older floor | seq = floor | older | accepted; G2 lost, G1 still holds via fresh identity |

---

## 8. Acceptance invariants

Each is testable without a filesystem, with an in-memory log and a scripted entropy
source.

| id | invariant | prevents |
|---|---|---|
| I1 | Two recoveries of one store never share an incarnation (E1–E3, A2, A8). | revival of an abandoned capability |
| I2 | Within one hosted kernel, the incarnation never changes; no operation rewrites it. | a capability changing meaning mid-life |
| I3 | A pre-recovery reference fails `StaleIncarnation`, before epoch/view/content are even examined. | ambiguous diagnosis, stale acceptance |
| I4 | A reference from another store fails `ForeignStore`, checked first. | cross-store aliasing |
| I5 | `recover` with `rollback_floor: Some(f)` where `recovered.rollback_seq < f` fails `RollbackDetected`. | silent adoption of a stale log |
| I6 | The floor never exceeds the newest durable `rollback_seq` (host ordering, C1). | false rollback refusals |
| I7 | A refusal leaves the log and floor untouched and adopts nothing (A5). | half-adopted recovery |
| I8 | Adopting a new identity never resurrects a capability from an earlier one, including after a self-consistent restore. | the §10 counterexample |
| I9 | `rollback_floor: None` yields G1 and never G2, with no other behavioural difference (A6). | coupling the axes |
| I10 | Recovered durable views from an older incarnation remain *loadable* and their refs *fail*. A payload written before the presentation lease existed may hold more views than the kernel now keeps: recovery still loads it and trims the set to the newest `kernel::MAX_RETAINED_VIEWS`, so the store stays readable and only the presentations beyond the lease are gone (their refs fail as any evicted view's do). | bricking a legitimate store |
| I11 | Identity reuse of the recovered value fails `IdentityReuse` (A2). | silent collision from a stuck source |
| I12 | A torn tail is discarded and never advances the floor (C5). | detecting a rollback that did not happen |
| I13 | No API accepts an identity from a previous recovery; continuity is host remapping (§6.3), not adoption (A8). | a mode switch that re-creates the §10 revival |

---

## 9. Amendments required to `docs/contract.md`

- **C1** is scoped "within an epoch". It must be scoped by `(store, incarnation, epoch)`:
  an epoch is a rewrite counter, not a life. Without this, C1 is satisfied by a design
  where a restored store re-admits old references.
- **New C7 — Identity freshness.** Every recovery opens under an identity unique to
  that recovery; identities are minted, never derived, never persisted for reuse, and
  never accepted from a previous life; a repeat of the recovered identity is a defect,
  not a warning.
- **New C8 — Ordered rollback state is separate.** Any monotonic position used to
  refuse a stale log is store state, kept outside the accepted projection, absent from
  capabilities, and advanced only after the state it describes is durable.
- **New C9 — Guarantee declaration.** A host MUST be able to state, and the kernel MUST
  be able to report, whether rollback detection is enabled. A store that runs without
  it MUST NOT present its recovery as "integrity checked".

C2–C6 stand unchanged: the accounted-for projection, exact provenance, ordering and
group integrity, deterministic planning, and rejection purity are orthogonal to which
identity mechanism is used.

---

## 10. Counterexample, preserved

The sequence, exactly as measured on PR #1 head (counter variant, `persist_fence`
called, so the "unrecorded fence" residual does not apply):

1. `bootstrap(StoreId(1))`, one accepted fold → log `L1` (incarnation 1), point `floor 1`.
2. `recover(floor 1, L1)` → `Incarnation(2)`; `persist_fence()` records it.
3. `issue_view` → `ViewId(1)`; mint `r = (store 1, inc 2, epoch, view 1, MsgId(3), seq, content)`; abandon `r`, never commit.
4. Restore the backup **set** — `L1` *and* the point `floor 1`.
5. `recover(floor 1, L1)` → `Incarnation(2)` again (the fence record rolled back with the log).
6. `issue_view` → `ViewId(1)` again.
7. `validate_ref(r)` → **`Ok(())`**.

Measured output:

```
rolled incarnation = Incarnation(2)
reissued view = ViewId(1) abandoned view = ViewId(1)
validate abandoned = Ok(())
```

Under this specification the same sequence ends at step 5 with a **fresh identity**:

- step 5 mints `Incarnation(R')`, `R' ≠ 2` with probability `1 − 2⁻¹²⁸`;
- step 7 returns `StaleIncarnation { view: ViewId(1), issued: Incarnation(2), current: Incarnation(R') }`;
- G2 is absent (`rollback_floor: None`) or misses detection (the floor was restored),
  which is the *declared* limit, not a surprise.

The counter-variant test stays in the suite: it is the regression that catches anyone
reintroducing derivation, and it is the only executable record of the difference
between the two axes.

---

## 11. Migration from the prototype

| today | specification |
|---|---|
| `RecoveryPoint.incarnation_floor: Incarnation` | `RecoveryPoint.rollback_floor: Option<RollbackSeq>` |
| `Kernel::fence` derives `max(recovered, floor).next()` | deleted; `recover` takes the identity |
| `Host::persist_fence` required for uniqueness | deleted; no identity write exists (A8) |
| `RecoverError::IncarnationRegressed` | `RollbackDetected` (G2) + `IdentityReuse` (A2) |
| `State.incarnation` authoritative | stored label of the views in the payload; never compared across recoveries |
| session continuity via a recorded identity | host remapping onto freshly issued capabilities (§6.3) |
| tests pinning counter derivation | keep as counter-variant regression, plus new random-identity cases |

Estimated size: ~120–200 library lines and ~200–300 test lines on top of the current
prototype, no new dependency (the host supplies entropy; the crate stays deterministic).

---

## 12. Open decisions for the owner

1. **Width.** 128-bit identity (default here) or 64-bit with a documented collision
   budget.
2. **Duplicate detection across stores.** A2 compares against the recovered state only.
   A global "seen identities" ledger would catch more, at the cost of a new durable
   structure.
3. **Remapping surface.** §6.3 fixes *that* continuity is host remapping; it does not
   fix how a host stores its handle table (own database, sidecar, client-visible ids).
   That is a separate design, and it must not store an `Incarnation`.
4. **Seq granularity.** Per commit (simple, one extra write per commit) or per batch of
   commits (fewer writes, wider detection window).
5. **Authority placement.** Separate file, separate device, host-side row in an
   existing transactional store — the spec requires only that it is outside the backup
   set and monotone.
6. **Multi-writer fencing.** Out of scope here; a monotone floor doubles as a fencing
   token if the owner later wants one, but that is a different contract.

## 13. Non-claims

Not claimed: that entropy is available or correct (host); that the floor is durable or
untampered (host storage); that a malicious writer is detected (equality and identity
are not authentication); that a view survives a crash (persist-before-publish stays
host policy); that G2 is free (it costs an ordered write per commit). Nothing here
prevents a rollback — G2 only makes one visible, and only while its floor outranks the
log.

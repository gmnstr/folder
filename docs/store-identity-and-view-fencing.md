# Store identity and view fencing — evaluation and implementation

Status: **implemented (2026-10-29).** Sections 1–5 are the evaluation that
preceded the change and are kept as written; §6 records what was built and §7 the
residuals that remain. The gaps this note described are closed as *capability
scope* — a foreign or pre-restart capability is now rejected by identity — and
remain open as *host obligations* (persisting the point `Host::persist_fence`
returns, and persist-before-publish where a host needs a view to survive a crash).
§6.3.1 records the durable-fence correction that followed the first
implementation.

Note on §1's reproduction pointers: `documented_boundary_cross_store_refs_collide_without_a_store_id`
no longer exists. It asserted the collision as a documented limit, so it could not
survive the fix; its inverse is
`cross_store_references_are_rejected_even_with_identical_bytes`.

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
a rollback, because the abandoned future is not in the state at all. Fencing does
not close this case either: restore the point with the log and the incarnation
counter rolls back too, so the next recovery reopens the same incarnation.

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

## 6. Implementation (2026-10-29)

Recommendation **A + C** was built: host-supplied `StoreId`, explicit
`Incarnation`, and incarnation fencing as the contract default. Measure against
§3's estimate: **+103 non-comment library lines** (188 added and 13 removed
including doc comments) across `src/lib.rs`, `src/kernel.rs` and `src/journal.rs`;
the estimate was ~120–180.

### 6.1 Identity

`StoreId(u64)` and `Incarnation(u64)` join the `opaque_id!` list in
`src/lib.rs` — no entropy port, no new dependency, the crate stays deterministic
and every test names its store. `State` and `View` carry both, and a reference
becomes a seven-tuple:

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

`Kernel::validate_ref` checks them in that order — store, then incarnation, then
the epoch/view/content/order checks — and reports them as separate errors:

```rust
RefError::ForeignStore { expected: StoreId, found: StoreId }
RefError::StaleIncarnation { view: ViewId, issued: Incarnation, current: Incarnation }
```

Store first is deliberate: an operator triaging a rejected capability needs to
distinguish a wiring error ("this host was pointed at another store") from a stale
capability ("this was minted before the last restart") from an epoch mismatch,
without reasoning about the payload.

### 6.2 Identity is `(incarnation, view id)`, not the bare counter

Recovery bumps the incarnation, and view ids are *not* persisted, so a restarted
kernel hands the same `ViewId` to a different selection again. That reuse is
harmless by construction: the id is only half the name, and the other half is the
incarnation the ref was minted in. This corrects the contract wording quoted at
the end of §4, which said a restarted kernel "MUST NOT reissue a view id". Under
option C it may reissue it, and must — view ids are not durable. What must not
happen is that a pre-restart capability validates, and that is what the
incarnation check guarantees.

A view from an *older* incarnation is a legal durable record: it was cut before
the crash and recovery moves the state past it. Only a view naming a different
store is damage, because no op sequence could have produced it:

```rust
Defect::ForeignViewStore { view: ViewId, expected: StoreId, found: StoreId }
```

That check lives in `State::validate_provenance`, so both `Kernel::from_state` and
any later re-validation see it through `Fault::Defect`, like the other load-time
defects.

### 6.3 Recovery fences by identity, not by trust

```rust
pub struct RecoveryPoint {
    pub store: StoreId,
    pub incarnation_floor: Incarnation,
}

impl Host {
    pub fn bootstrap(store: StoreId, history: History) -> Result<Host, RecoverError>;
    pub fn recover(point: RecoveryPoint, history: History, log: Log) -> Result<Host, RecoverError>;
    pub fn recovery_point(&self) -> RecoveryPoint;
    pub fn persist_fence(&mut self) -> Result<RecoveryPoint, HostError>;
}
```

`RecoveryPoint::first(store)` is floor `Incarnation(0)`, the point a freshly
bootstrapped host has. `recover` rejects, before adopting anything:

- `RecoverError::ForeignStore { expected, found }` — the recovered state names
  another store;
- `RecoverError::IncarnationRegressed { durable, floor }` — the recovered
  incarnation is *below* the persisted floor, i.e. an older log (a backup, a
  restored snapshot) was loaded over this one. Every counter in such a log agrees
  with itself; the floor is the only evidence outside the restored bytes.

A positional `(store, incarnation, history, log)` signature was rejected as a swap
hazard — four `u64`-ish arguments in a row is exactly how a store id ends up in
an incarnation slot.

The returned kernel's incarnation is `max(recovered, floor).next()`: every
recovery opens a new incarnation, so capabilities from before the crash are fenced
even where their view ids are reissued. `Kernel::fence` applies the point and
leaves the allocation counters (`next_block`, `next_view`) untouched — `from_state`
already lifts those above everything in the recovered state, and lifting them
further would silently skip ids for no benefit.

#### 6.3.1 The new incarnation has to be recorded

Recovery is read-only and the bump lives in memory, so the identity it opens is not
durable until something writes it. The first implementation stopped here and two
defects followed, both reproduced before the fix:

- **A restart looked like a rollback.** Restart, kernel at `Incarnation(2)`, host
  persists `recovery_point()` (floor 2); the next restart compares the log's
  `Incarnation(1)` with floor 2 and returns
  `IncarnationRegressed { durable: Incarnation(1), floor: Incarnation(2) }`. The
  store cannot start.
- **Two runs opened the same incarnation.** With the log unchanged and no floor
  persisted, the second restart also enters `Incarnation(2)` and reissues
  `ViewId(1)`; a capability abandoned at the first restart validates again. The
  identity `(incarnation, view id)` repeats itself.

`Host::persist_fence` records the state the host is running — incarnation included
— through the same payload/commit pair as an accepted proposal, and returns the
point that is now durable. Both defects close at once: the log's incarnation is
what the next recovery bumps above, so the next run is `Incarnation(3)` whatever
floor the host happens to persist. Returning the point from the call that made it
durable is deliberate: a host cannot obtain a persist-worthy point from anywhere
else.

The obligation is ordered: `recover` → `persist_fence` → persist the returned
point → issue capabilities. A host that accepts work before its next restart needs
no fence, because a commit records the whole state too. `recovery_point()` remains
an accessor, and its doc comment names the writes that make its value safe to
persist; the crate cannot enforce the host's storage, so this is an obligation
made visible rather than a property the library can prove.

### 6.4 Evidence

- 67 conformance tests (was 58): ten added, one replaced (see the note above).
  The six the brief required are all discriminating: identical-bytes cross-store
  rejection; recovery rejection of another store's log; pre-crash refs rejected
  after restart (`StaleIncarnation`) while the reissued view's own ref validates;
  floor above the durable incarnation refused; rollback refused with the newer
  floor, and with the stale one the incarnation repeats so a post-snapshot
  capability revives — asserted, not glossed
  (`a_stale_recovery_point_voids_the_fence_instead_of_detecting_the_rollback`);
  and a positive control in
  which recovery succeeds, the incarnation increases, previously committed views
  still load, their refs fail, and fresh refs validate. The seventh,
  `recovery_rejects_a_durable_view_cut_in_another_store`, covers the load-time
  damage channel. The last three cover §6.3.1:
  `restart_without_an_intervening_commit_recovers_after_the_fence_is_persisted`,
  `capabilities_minted_before_the_fence_was_persisted_are_fenced_after_the_next_restart`,
  and `a_commit_after_recovery_also_persists_the_incarnation`.
- `mutants.sh` grew seven marker-based mutants (`M27`–`M33`: store check,
  incarnation check, recovery store comparison, floor comparison, incarnation
  bump, `persist_fence` that stages without recording, `persist_fence` that
  returns the pre-bump point). Full run: **33 killed, 0 survivors, 0 compile
  failures, 0 marker mismatches**, restored baseline green.
- `slop-gate`: clean. Three functions and one duplicated test opening had to be
  split on the way (`Host::recover` → `check_recovery_identity` + `Host::adopt`,
  `Kernel::validate_ref` → `check_scope`, `State::validate_provenance` →
  `check_view_stores`, and the `folded` test helper); the gate is what demanded
  it, not taste.

## 7. Which identity buys which guarantee

Two different promises are often conflated here. They need different mechanisms,
and only one of them is about rolling back at all.

| Guarantee | Promise | What the mechanism needs |
|---|---|---|
| **Stale-reference fencing** | A capability minted in one recovery never validates in another. A reference from before a restart fails. | The incarnation value must be **unique per recovery**. Uniqueness, not consecutiveness — nothing needs to know the previous value. |
| **Rollback detection** | A log older than the host's last durable state is **refused** at recovery, before adoption. | An **external monotonic authority**: a floor that lives outside the backup set, is never restored to an older value, and outranks every log the host will ever present. |

### 7.1 Preferred default for stale-reference fencing: a random host-supplied identity

The recommended default for the contract is that the **host mints the incarnation
randomly** — for example 128 bits from its own entropy source at each recovery —
and the kernel adopts it verbatim. Identity is the pair `(StoreId, Incarnation)`.

Why this is the default rather than a counter:

- **Uniqueness needs no memory.** A counter is unique only if the last value
  survives, which is exactly what a restore destroys. A random draw is unique
  without coordination, without a durable counter, and without a monotonic
  authority.
- **It is restore-safe.** After any restore the host draws a fresh value, so a
  capability minted in the lost future fails with `StaleIncarnation` instead of
  reviving when the restored counters catch up (the counterexample in §6.4 and the
  test named there).
- **It does not claim rollback detection.** Nothing is compared, so nothing is
  detected: the store starts normally against an older log. That is the honest
  trade — the guarantee is deliberately narrower.

The kernel's only obligation under this option is to reject a repeat it can
observe: an incarnation equal to the one it is recovering is not unique and
indicates a host bug, and adopting it would reintroduce the collision the identity
exists to prevent.

### 7.2 Optional: rollback detection needs external monotonic authority

Detecting a restore is a strictly stronger and *optional* requirement. It cannot be
derived from the log, because a restored log agrees with itself in every counter it
carries. It needs a floor held outside the backup set that is never rolled back —
a separate durable record, a host-side epoch line in a monotonic store, a hardware
counter, anything the restore procedure does not touch.

With that authority `IncarnationRegressed { durable, floor }` refuses the older log
before any of it is adopted. Without it there is nothing to compare, and no kernel
can manufacture the evidence.

The two guarantees compose: a host that needs both keeps a monotonic floor
externally **and** draws the incarnation randomly above it, so the floor answers
"is this log stale?" and the random identity answers "was this capability minted
in an earlier life?".

### 7.3 What this prototype implements, and what it does not

This branch implements the **counter variant**: `Kernel::fence` derives
`incarnation = max(recovered, floor).next()`, and `check_recovery_identity`
requires `floor <= recovered` — a floor above the recovered incarnation is refused
as `IncarnationRegressed`, because it means the log lost a newer incarnation.

Consequences, stated plainly:

- Identity is a durable counter, so it **repeats** after a self-consistent restore;
  stale-reference fencing therefore holds across restarts but not across a restore
  that brings the point back with the log (§6.4 pins that case).
- A host **cannot** inject a random identity through `RecoveryPoint`: its floor is a
  lower bound on what the log must already hold, so a random value above the durable
  incarnation is refused before adoption. Verified against this tree, not assumed.
- Random host-supplied identity needs `Host::recover` to accept the identity the
  host minted, with the kernel adopting it instead of deriving it. That is an API
  change, and it is deliberately **not** in this branch, together with the external
  rollback authority. Both are contract-level decisions for the owner.

## 8. Residuals

- **The host must persist the point `persist_fence` returns.** The floor lives
  outside the log on purpose — a value stored inside the log is restored *with* the
  log and detects nothing. `persist_fence` returns the point only after the log
  holds it, so persisting that value is sufficient; persisting a point read from a
  kernel that has not recorded its incarnation (before `persist_fence`, with no
  intervening commit) makes the floor outrun the log. Both halves are host
  obligations the crate cannot enforce, and both are diagnosable: the first
  surfaces as `IncarnationRegressed { durable, floor }`, the second as a
  capability that validates when it should not.
- **An unrecorded fence does not fence.** If a host neither calls `persist_fence`
  nor accepts work before its next restart, the second restart opens the same
  incarnation and reissues the same view ids, so a capability abandoned at the
  first restart validates again (§6.3.1). The crate exposes no other way to make a
  persist-worthy point; it cannot require that the host use it.
- **The fence is a state write, not a marker.** It advances `commit_rev` (and
  `kernel_rev`), so it occupies one commit revision in a host's log, and it records
  the views that were issued before it — those views become durable but stay fenced
  in every later incarnation.
- **Persist-before-publish remains a host policy, not a kernel behaviour.** A view
  issued and never committed is still lost on restart. Fencing makes that loss
  safe (its refs stop validating); it does not make the view survive.
- **Ids are namespaced, not persisted, and not authentication.** Two stores with
  the same `StoreId` are indistinguishable. `StoreId` closes accidental collision
  between independent stores; it does not detect a host that mislabels its own
  storage, and equality of ids is still not proof of authorship.
- **Rollback is detected only while the floor outranks the log.** Recovery refuses
  a log below the floor and refuses a foreign store; it cannot tell a deliberate
  restore from a mistake, it cannot reach a floor the host never persisted, and a
  restore that brings the point back with the log restores the incarnation counter
  too, leaving the fence nothing to compare — a capability minted after that
  snapshot then validates once the restored view counter reaches its id.
- **The floor is a lower bound, not a comparison.** A host that persists a floor
  *above* the recovered incarnation refuses its own recovery; that is either a host
  bug or a genuinely older log, and the two are indistinguishable by design —
  `IncarnationRegressed` carries both numbers so an operator can tell which case
  they are looking at.
- **Rollback detection is the optional guarantee, not the default one.** §7
  separates them: random host-supplied identity buys stale-reference fencing alone;
  refusing an older log needs an external monotonic authority this branch does not
  add.
- **Not attempted** (out of scope for this branch, as decided): random host-supplied
  incarnation identity (the preferred default for stale-reference fencing, §7.1) and
  an external monotonic rollback authority (§7.2); also persist-before-publish,
  journal view records, an entropy port, authentication, compression behaviour and
  wire adapters.


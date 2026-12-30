# folder: core correctness contract (C1–C9)

This document owns the core invariants (`C1`–`C9`), the transactional
`prepare` → `accept` protocol, and the append/rewrite semantics for `folder`
(`folder-core`): a host-independent, `std`-only Rust kernel for transactional
LLM context management. The kernel never generates summaries; a summary is
host/model-authored data whose provenance and structure the kernel checks, not
its factual completeness or semantic fidelity.

## 1. Scope and canonical vocabulary

- **Invariant prefixes:** `C1`–`C9` in this document; `K1`–`K11` (kernel
  lifecycle) in `docs/kernel-v2-contract.md`; `R1`–`R13` (recovery) in
  `docs/recovery-contract-spec.md`. Decisions in `docs/kernel-v2-contract.md`
  keep their `D` prefix.
- **Leading summary zone:** summaries render in one leading, append-ordered
  zone (ascending `BlockId` / commit order) ahead of all unfolded verbatim
  messages — never interleaved in place. The earliest
  covered message (`at`) and the transitive provenance anchor (`first_seq`)
  are provenance metadata, not render positions.
- **Display spellings are not references:** a rendered label cannot distinguish
  generations or lifetimes. Mutating operations cite scoped capabilities
  (`MsgRef` / `BlockRef`) resolved through a captured epoch and revision.
- **Accounted-for projection, not exclusive coverage:** covered messages may
  remain visible (for example, pinned opening content), and an omitted message
  need not be covered. Every history item still needs an explicit disposition
  (§2, invariant C2).

## 2. Domain and authority

The host supplies:

- An ordered authoritative history with immutable message identities.
- Explicit message-part grouping and tool-exchange relationships.
- A history epoch and revision.
- A deterministic budget function, if budget-dependent policy is enabled.
- Summaries and explicit selections; the kernel never generates summaries.

The kernel owns:

- Reference allocation within an epoch.
- Compression blocks and their provenance.
- The accepted projection state and its revision.
- Validation, projection planning and transactional acceptance.

A summary is **host/model-authored data**. The kernel can establish its provenance and structural validity, not factual completeness or semantic fidelity.

## 3. Essential correctness invariants

### C1. Stable, scoped identity

A reference identifies exactly one message or block within one `(store, incarnation, epoch)` triple. It is never reassigned within that epoch.

The lifetime matters: an epoch is a rewrite counter, not a life. A reference from an earlier incarnation of the same store remains structurally valid — same store, same epoch number — and yet must not address anything the current process may act on. Scope it by the lifetime that issued it, or a restored store re-admits references that recovery was supposed to retire.

References supplied to mutating operations must carry—or be resolved through—a captured epoch and revision. A bare display string cannot distinguish two generations.

Message identity alone must not silently authorize changed content.

### C2. Accounted-for projection

Every authoritative history item has an explicit disposition:

- Retained unchanged.
- Represented by a specified block.
- Omitted by an explicitly enabled projection rule, with a reason.

Synthetic summaries are identified separately from source messages.

Covered-but-retained items are permitted—for example, pinned opening content. The accounting must represent this overlap rather than assume a partition.

No omission may occur merely because an identifier cannot be resolved.

### C3. Provenance integrity

Each block records the exact source identities it represents and any child blocks it consumes.

- All dependencies resolve.
- Dependency relationships are acyclic.
- Derived coverage equals the declared transitive coverage.
- Consuming a block does not discard its provenance.
- Restored source material remains retrievable through the host’s history interface.

Numeric reference intervals alone are insufficient evidence of coverage.

### C4. Structural validity

An accepted projection preserves source ordering among retained items and obeys the declared message-group and tool-exchange constraints. Summary placement follows §1: summaries render in the single leading append-ordered zone ahead of unfolded verbatim messages, and `at` (the earliest covered message) is provenance metadata, not a render position.

When a fold would split an indivisible group, the kernel must either reject it or perform an explicitly authorized expansion. It must not silently delete unrelated material to repair the result.

Provider-specific validity remains the host adapter’s responsibility.

### C5. Deterministic planning

Given identical history, state, policy and budget results, planning produces an equivalent candidate projection.

Wall-clock timestamps, logging and reporting counters must not affect correctness decisions.

### C6. Transactional acceptance

A rejected or abandoned proposal leaves the **accepted kernel state unchanged**.

This includes blocks, reference allocation, revisions and tombstones. Diagnostics may be returned separately; they are not committed state.

### C7. Identity freshness

Every recovery opens under an identity unique to that recovery. Identities are minted, never derived, never persisted for reuse, and never accepted from a previous life. A repeat of any lifetime the store has already written under is a defect, not a warning: accepting it would hand back the capabilities that lifetime issued.

### C8. Ordered rollback state is separate

Any monotonic position used to refuse a stale log is store state. It is kept outside the accepted projection, absent from every capability and view, and advanced only after the state it describes is durable.

### C9. Guarantee declaration

A host must be able to state, and the kernel must be able to report, whether rollback detection is enabled. A store that runs without it must not present its recovery as integrity checked.

## 4. Transactional projection acceptance

Use an explicit **prepare → validate → accept** boundary:

1. **Prepare** against `(epoch, history_revision, kernel_revision)`.
2. Resolve every selection exactly; validate provenance, policy and structural constraints.
3. Produce a candidate view, disposition accounting, state delta and proposal identity.
4. The host validates adapter-specific constraints and any required budget limit.
5. **Accept** only if all captured revisions still match.
6. Commit the state delta and advance the kernel revision exactly once.

Additional rules:

- A batch is all-or-nothing; silent skipping of invalid entries is prohibited.
- No-op proposals return a typed no-op result without advancing the revision.
- Repeating acceptance of the same proposal must not apply it twice.
- Host rejection discards the proposal.
- A host transformation after preparation invalidates acceptance unless that transformation is part of the validated candidate.
- Kernel acceptance does **not** imply provider delivery or durable persistence. Those boundaries belong to the host.

An exclusive owner can enforce this without locks or internal CAS. Concurrent integrations need equivalent revision checking.

## 5. History revisions and host rewrites

### Append

Appending messages advances the history revision. Existing identities and content remain unchanged.

Previously prepared proposals become stale. The minimal contract requires re-preparation, even if the append appears unrelated.

### Rewrite

Editing, deleting, reordering or replacing existing history is an explicit rewrite—not an append or an inferred disappearance.

The minimal safe rule is:

- A rewrite starts a **new epoch**.
- Old references and pending proposals are rejected.
- Existing compression state is not silently reused.

Preserving references across rewrites requires an optional, explicit reconciliation contract that proves identity/content correspondence and revalidates affected blocks.

### Partial history

A truncated input window is not evidence that absent messages were deleted.

The host must distinguish:

- Complete authoritative history.
- A partial window with access to authoritative backing history.
- An explicit rewrite.

Without sufficient backing history, the kernel rejects operations requiring unavailable provenance.

### Stale-reference rejection

Mutating operations reject:

- Wrong epoch.
- Stale history or kernel revision.
- Unknown identity.
- Changed source content.
- Unavailable required provenance.

No neighbour snapping or active-ancestor substitution occurs implicitly. Such resolution may be offered as a **new proposal requiring explicit acceptance**, not silently substituted into the original request.

## 6. Policies and compatibility—not invariants

**Configurable compression policies:**

- Opening-message pinning.
- Recent-message/token protection.
- Summary length and minimum-benefit requirements.
- Nested compression depth or tier limits.
- Nudge thresholds.
- Refold eligibility.
- Tool-exchange expansion versus rejection.

Once selected, these policies must be enforced consistently during planning and acceptance. Their particular default values are not correctness guarantees.

**Optional compatibility behavior:**

- Display-spelling formatting and reference capacity.
- Three-tier consumption rules.
- Lenient JSON repair.
- Prompt and nudge text.
- Token snapshots, reporting counters and legacy state fields.

Typed selections are the kernel input. JSON repair belongs outside the minimal contract. Search, ranked recommendations and refolding are optional; block/provenance inspection is sufficient for the minimal observation surface.

## 7. Discriminating acceptance tests

| Boundary | Test that must distinguish correct from incorrect behavior |
|---|---|
| Coverage versus pinning | Fold a range containing the pinned opening group. Its source content remains once verbatim, its summary renders once in the leading summary zone, and accounting records both coverage and retention. |
| Unexplained loss | Deliberately omit an unrelated source item from a candidate. Validation rejects it despite otherwise valid block coverage. |
| Batch rollback | Prepare a batch whose later range fails. Accepted state—including allocator and tombstones—remains unchanged. |
| Host rejection | Prepare a valid fold, then reject its provider projection. No block, reference or revision is committed. |
| Stale acceptance | Prepare, then append history or accept another proposal. Accepting the old proposal fails without mutation. |
| Duplicate acceptance | Accept the same proposal twice. The second attempt cannot create another block or increment revision again. |
| Rewrite collision | A new epoch reuses the same display spelling for a different message. A request carrying the old epoch rejects rather than targeting the new message. |
| Same ID, changed content | Supply altered content under an existing identity without a rewrite declaration. Reject. |
| Partial history | Omit an old message from a declared partial window. Do not tombstone it or invent replacement coverage. |
| Tool/group boundary | Select half a tool exchange or multipart opening message. Reject, or return an explicitly expanded proposal; never silently repair by unrelated deletion. |
| Nested provenance | Consume a block, then inspect transitive coverage. Every original identity remains attributable; cycles and missing dependencies reject. |
| Refold compatibility | Eligible restored block refolds under the same ID and coverage; the `restored` flag set by `Op::Restore` clears. Partial coverage or an unrestored ancestor rejects. |
| Summary limits | A structurally valid but misleading summary cannot be certified semantically correct by the kernel; tests assert only the declared structural/length policy. |

## 8. Resolved design cross-references

The choices this document once left open are now pinned by the kernel-v2
profile in `docs/kernel-v2-contract.md` (decisions `D1`–`D12`, invariants
`K1`–`K11`) and by the recovery contract in `docs/recovery-contract-spec.md`
(invariants `R1`–`R13`):

- **Restoration:** `Op::Restore` records only the host’s assertion that it
  exposed the block’s material inline; the obligation is the host’s:
  it must return what it retrieved (`retrieval::block` with `Depth::Full`)
  before recording the restore. `Op::Refold` may then replace the summary and
  clears the `restored` flag; a reference naming the replaced summary stops
  resolving (`RefError::SummarySuperseded`).
- **Persistence:** `store::DurableHost` binds accepted state to a durable
  snapshot (`journal::Host` is the in-memory reference model, not the store),
  and recovery takes the explicit identity contract of
  `docs/recovery-contract-spec.md` (`R1`–`R13`).
- **Reference lifetime:** a reference is live for one epoch and one lifetime:
  retired blocks, a replaced summary and a dead incarnation all stop
  resolving, by design.
- **Summary trust:** summaries stay untrusted host/model-authored content (§2;
  `docs/kernel-v2-contract.md` decision D9).


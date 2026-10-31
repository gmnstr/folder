# Rust ACP — minimal correctness contract

**Reference:** `acp-kernel@0.0.170`, commit `09a5b5b777feb78081b2a5d429d9826b333aa79c` in `ranxianglei/billion-context/kernel`.

This contract specifies a host-independent kernel, not TypeScript compatibility. Requirements below are proposed Rust guarantees; reference behavior is distinguished explicitly. This report supersedes the correctness-contract portions of the earlier feasibility report and reassessment, not their historical observations. No implementation-size estimate or implementation is included.

## 1. Corrections to the previous report

| Item | Correction against the pinned reference |
|---|---|
| **E1/E2: coverage and pinning** | Covered messages may remain visible because of pinning or inline restoration. Therefore “no active block claims a visible message” is false. Nor must every omitted message be covered: filtering and tool-pair repair can omit messages for other reasons. Require **accounted-for projection**, not exclusive coverage. The reference pins the opening user message’s whole mapped core run when `wireIndex` identifies multiple parts—not necessarily one core message. Summaries cannot precede that pinned run. |
| **E4: reference arithmetic** | Reference indices start at **1**, with a **five-digit padding floor**, widening naturally: `m00001`, `m99999`, `m100000`. Valid indices are `1..=9_999_999`. Earlier “six digits, index zero” wording was wrong. These spellings and limits are compatibility behavior, not fundamental correctness. |
| **E5: atomicity** | The reference guarantees rollback of folding effects on application failure, **not exact equality with the input state**. Classification may retain dead-reference tombstones; `kernel/src/compress.ts:747–763` documents that exception. The Rust contract below deliberately adopts a stronger, explicitly scoped transaction. |
| **E10: refolding** | Successful reference refolding **clears** `restoredInline`; it does not set it. It retains block identity, coverage and tier, replaces the summary, optionally updates topic, and assigns a fresh run ID. Eligibility requires fully contained restored blocks and restored active ancestors (`kernel/src/refold.ts:46–94`; `kernel/src/compress.ts:263–286`). Refolding is an optional operation, not a universal correctness invariant. |

The previous reassessment also overstated several conclusions: CAS is not intrinsically required inside a single-owner kernel; arbitrary tokenizers need not satisfy the proposed subadditivity law; fixture agreement does not prove semantic correctness.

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

References supplied to mutating operations must carry—or be resolved through—a captured epoch and revision. A bare display string such as `m00001` cannot distinguish two generations.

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

An accepted projection preserves source ordering among retained items and obeys the declared message-group and tool-exchange constraints.

When a fold would split an indivisible group, the kernel must either reject it or perform an explicitly authorized expansion. It must not silently delete unrelated material to repair the result.

Provider-specific validity remains the host adapter’s responsibility.

### C5. Deterministic planning

Given identical history, state, policy and budget results, planning produces an equivalent candidate projection.

Wall-clock timestamps, logging and reporting counters must not affect correctness decisions.

### C6. Transactional acceptance

A rejected or abandoned proposal leaves the **accepted kernel state unchanged**.

This includes blocks, reference allocation, revisions and tombstones. Diagnostics may be returned separately; they are not committed state.

This is stronger than the pinned reference’s tombstone exception.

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

- `mNNNNN` formatting and reference capacity.
- Three-tier consumption rules.
- TypeScript boundary snapping.
- Lenient JSON repair.
- Prompt and nudge text.
- Token snapshots, reporting counters and legacy state fields.
- TypeScript state import/export.

Typed selections are the kernel input. JSON repair belongs outside the minimal contract. Search, ranked recommendations and refolding are optional; block/provenance inspection is sufficient for the minimal observation surface.

## 7. Discriminating acceptance tests

| Boundary | Test that must distinguish correct from incorrect behavior |
|---|---|
| Coverage versus pinning | Fold a range containing the pinned opening group. Its source content remains once, the summary follows the whole group, and accounting records both coverage and retention. |
| Unexplained loss | Deliberately omit an unrelated source item from a candidate. Validation rejects it despite otherwise valid block coverage. |
| Reference formatting | Compatibility profile: `1 → m00001`, `100000 → m100000`; zero and values above `9_999_999` reject. Core identity tests do not depend on this spelling. |
| Batch rollback | Prepare a batch whose later range fails. Accepted state—including allocator and tombstones—remains unchanged. |
| Host rejection | Prepare a valid fold, then reject its provider projection. No block, reference or revision is committed. |
| Stale acceptance | Prepare, then append history or accept another proposal. Accepting the old proposal fails without mutation. |
| Duplicate acceptance | Accept the same proposal twice. The second attempt cannot create another block or increment revision again. |
| Rewrite collision | New epoch reuses display ref `m00001`. A request carrying the old epoch rejects rather than targeting the new message. |
| Same ID, changed content | Supply altered content under an existing identity without a rewrite declaration. Reject. |
| Partial history | Omit an old message from a declared partial window. Do not tombstone it or invent replacement coverage. |
| Tool/group boundary | Select half a tool exchange or multipart opening message. Reject, or return an explicitly expanded proposal; never silently repair by unrelated deletion. |
| Nested provenance | Consume a block, then inspect transitive coverage. Every original identity remains attributable; cycles and missing dependencies reject. |
| Refold compatibility | Eligible restored block refolds under the same ID and coverage; `restoredInline` becomes false. Partial coverage or an unrestored ancestor rejects. |
| Summary limits | A structurally valid but misleading summary cannot be certified semantically correct by the kernel; tests assert only the declared structural/length policy. |

TypeScript execution is useful for validating **claimed reference behavior**, particularly refolding, pin grouping and rollback exceptions. It is not the acceptance authority for this new contract.

## 8. Unresolved design decisions

1. **Pinning default:** always preserve the opening group, or require the host to select that policy?
2. **Tool structure:** reject incomplete source exchanges, or permit explicitly declared open/pending exchanges?
3. **Rewrite continuity:** is epoch reset sufficient, or must a later profile support identity-preserving reconciliation?
4. **Restoration:** should the first contract expose an inline-restore/refold lifecycle, or only immutable block inspection and new folds?
5. **Budget acceptance:** which quantity must fit—kernel text estimate or final provider request—and who supplies the authoritative measurement?
6. **Persistence boundary:** what host protocol binds accepted kernel state to a durable history snapshot?
7. **Reference lifetime:** must every allocated reference remain resolvable indefinitely, or may explicit retention policy expire it?
8. **Summary trust:** are summaries merely untrusted content, or must hosts attach approval/provenance metadata?


These decisions require explicit policy choices; none should be inferred from TypeScript artifacts.

8. **Summary trust:** are summaries merely untrusted content, or must hosts attach approval/provenance metadata?


These decisions require explicit policy choices; none should be inferred from TypeScript artifacts.

Resolved for the kernel-v2 profile in `docs/kernel-v2-contract.md`: (4) restore marks a
block as surfaced inline while refold may replace its summary, and the *host* — not the kernel
— is the one obliged to return the material it retrieved (`retrieval::block`, `Depth::Full`)
before it records the restore; a reference dies when the summary it named is replaced
(`RefError::SummarySuperseded`). (6) `store::DurableHost` binds accepted state to a durable snapshot
(`journal::Host` is the in-memory reference model, not the store),
and recovery takes an explicit identity contract (`docs/recovery-contract-spec.md`). (7) A
reference is live for one epoch and one lifetime: retired blocks, a replaced summary and a dead
incarnation all stop resolving, by design. (8) summaries stay untrusted content (contract D9).

## Related material

- `docs/assessment.md` — what this prototype demonstrated, and which contract
  gaps it exposed.
- `REPORT.md` — contract survival report for the executable prototype.

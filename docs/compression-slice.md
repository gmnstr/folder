# Compression slice

Scope of the first compression vertical slice: **explicit-range folding with a
caller-supplied summary, complete source accounting at acceptance, and a
model-visible rendering** — driven end to end from a real Codex rollout
transcript. It is a slice, not a compression subsystem.

## What the slice adds

| Piece | Where |
|---|---|
| `FoldRange { start, end }`, `RangeError`, `Rendered`, `Kernel::expand_range` | `src/kernel/fold.rs` |
| `Op::FoldRange` variant (the existing `Op::Fold` keeps its explicit source list unchanged) | `src/kernel.rs` |
| `CommitError` + `Kernel::check_dispositions` / `account_commit` | `src/kernel.rs` |
| `Kernel::render` (the model-visible projection) | `src/kernel/fold.rs` |
| `ProjectionError::DuplicateBlockPosition` | `src/kernel.rs` |
| Codex rollout loader (JSON reader + record mapping + grouping) | `src/rollout.rs` |
| `acp-fold-demo` end-to-end driver | `src/bin/acp-fold-demo.rs` |
| Synthetic fixture and summary | `demo/codex-rollout-sample.jsonl`, `demo/summary.txt` |

## Rules the kernel enforces

**A range fold names its whole span.** `FoldRange` is inclusive and the proposal
must name every message in it, so a range can never claim to fold more than it
lists. Rejections, each a distinct named variant of `RangeError`:

- `Reversed { start, end }` — `start.seq > end.seq` (an empty span is the same
  mistake, not a silent no-op).
- `NotContiguous { at }` — a message inside the span that the proposal does not
  cover (C2).
- `OverlapsCommitted { at, block }` — a message already represented by a
  committed block. The reference kernel warns and skips these; this slice
  rejects, because a silent skip is exactly the loss the slice exists to prevent.
- `BoundarySplitsGroup { at, group }` — `start` is not the first member of its
  declared group, or `end` is not the last. There is no implicit expansion and no
  neighbour snapping: the host must widen the range itself.
- `EmptySummary`, `SummaryIsSourceText` — a summary that is blank after trimming,
  or identical to the concatenated source text, is not a compression.

A malformed reference still fails as `Fault::Ref { op, index, err }` with the
existing `RefError` — the range rules never mask a bad reference.

**The explicit list answers to the same rules.** `Op::Fold` is the same semantic
act spelled with an explicit source list, so it cannot be the way around a rule
the range form enforces: `resolve_fold` runs the same overlap check
(`OverlapsCommitted`) and the same summary check (`EmptySummary`,
`SummaryIsSourceText`) before a candidate is prepared. Sources must be ascending,
whole groups only (`GroupSplit`), and every source ref must still validate.

**Acceptance accounts for the whole binding.** `accept` builds `state.accounting`
from the committed dispositions only after checking the set condition
`Kernel::check_dispositions`: every message in the new binding has exactly one
disposition, and no disposition names a message outside it. Rejections are
`Fault::Commit(CommitError::UnaccountedSource | ForeignDisposition |
DuplicateDisposition)` and they run **before** the first state mutation, so a
rejected acceptance changes nothing. `retain + cover` stays legal (pinned
material): the message renders verbatim even though a summary also represents it.

**Rendering walks the history, not the proposal.** `Kernel::render(history)`
returns `Vec<Rendered>` in order-token order:

- a covered, non-retained message renders nothing; its block renders exactly once,
  at the slot of its earliest covered message (`Rendered::Summary::at`), while
  `first_seq` reports a different number: the minimum seq over the block's
  transitive sources, which is provenance rather than a position (contract D12);
- a retained message renders verbatim even when a block also covers it (and it
  precedes the summary when both sit at the same position);
- an omitted message renders nothing, and its `OmitReason` stays in the
  accounting;
- messages beyond the committed binding — appended after the last commit —
  render verbatim: unaccounted, never dropped;
- a state with no commit yet renders every message verbatim (the same "nothing
  accepted yet" case `projection()` reports as `Ok(None)`);
- it fails closed: `Unaccounted`, `DanglingCover`, `Contradictory`,
  `OmittedWithoutReason`, `DuplicateBlockPosition` and `StaleEpoch` are errors,
  never silent skips. `DuplicateBlockPosition` is checked on the *slot* each
  summary is emitted at — the first message the block currently covers — so two
  blocks cannot print at one message order token, while any number of blocks may
  share a provenance anchor and still render (kernel contract D12). Because
  accounting already allows one cover per message, the slot rule is structurally
  implied and only a hand-assembled `State` can violate it.
  That check runs wherever the projection invariants run — at load, at the
  recorders' gate, and in `Kernel::accept` — so a projection the renderer would
  refuse cannot become a commit in the first place.

**A rewrite must be reconciled before it can be rendered.** A rewrite opens a new
epoch; until `reconcile` runs, the accepted projection describes the previous
epoch, so `render` refuses a history from a later epoch with
`ProjectionError::StaleEpoch { expected, found }`. Reconciliation is structural:
a block survives only if every source keeps its identity, order token, content and
group, so a rewrite that leaves a folded span alone keeps its summary, while a
rewrite that changes one folded message invalidates the block. An invalidated
block's messages lose their coverage and are therefore left without an accepted
disposition, so the next `render` fails with `Unaccounted` rather than silently
restoring the text or printing the stale summary. The host then re-projects —
either by folding the corrected span again, or by restating every surviving
message as retained with no block at all.

**Continuation.** Folding does not disturb the surviving tail: every surviving
message's `MsgRef` still validates after a commit and after a later append, and a
candidate prepared before an append is rejected with `Fault::StaleHistory` and
leaves state untouched.

## The demo

```
acp-fold-demo --transcript <rollout.jsonl> [--from N] [--to M] [--summary <file>] [--append <text>]
```

Parses a Codex rollout JSONL with a real JSON value reader (string escapes,
`\uXXXX`, `\uD83D\uDE00`-style pairs decoded to one scalar; a lone surrogate
becomes U+FFFD because Rust strings cannot hold one). `response_item` payloads
contribute `message` (role + `content[]` text), `function_call` /
`custom_tool_call` (name + arguments) and `function_call_output` /
`custom_tool_call_output` (output), paired by `call_id` into one declared group;
`event_msg.agent_message` contributes assistant text, and `event_msg.user_message`
only when no `response_item` message carries the same text (Codex duplicates it).
Every unmodelled record or payload shape is skipped, never fatal.

Without `--from/--to` the range defaults to the longest contiguous run of complete
tool groups before the final user turn; when there is none it folds nothing and
says so instead of guessing.

Output is line-oriented and machine-checkable: message count and character volume
before/after, the block id, the rendered projection, the post-append projection,
and `OK` / `FAIL <reason>` for surviving refs, accounting completeness, content
retention and compression itself (`compression` fails when the projection did not
shrink, so a "summary" longer than its sources cannot pass as one). The process
exits non-zero on any `FAIL`.

## Deliberately not implemented

- **No tiers or policy.** `tier` is carried through, never chosen; nothing decides
  *when* to fold.
- **No nudges.** No token budget, no threshold, no automatic trigger.
- **No summarisation by the kernel.** The summary is caller-supplied text; the
  kernel only validates that it is not blank and not the source text.
- **No tool-call rewriting or repair.** Tool exchanges are grouped for range
  legality only; their content is untouched.
- **No durable persistence.** This is a single-process, in-memory slice; `Host`
  and the journal are unchanged.
- **No refolding, no block merging, no hierarchical (block-of-blocks) ranges** —
  `Op::FoldRange.children` exists but is only validated, never produced by a
  range fold.
- **No TypeScript compatibility** — the reference implementation's spelling,
  indices and warn-and-skip overlap policy are explicitly not reproduced.
- **No streaming, no incremental rendering.**

## Remaining gaps

- `MsgId`-level `OmitReason` is only `PolicyBudget` / `Unspecified`; there is no
  rich reason model yet, so "why did this vanish" is coarse.
- Range folds cannot nest: a summary cannot cover a block, only messages.
- The demo's default range is a heuristic over tool groups, not a policy; a real
  host would hand the kernel an explicit range from its own budget logic.
- `render` rebuilds the whole projection on every call. It is O(history) and
  allocates every content string; nothing is cached between calls.
- Overlap is rejected per message. A host that wants the reference's
  "skip already-covered messages" behaviour must narrow the range itself.
- A re-projection after an invalidating rewrite may be a projection-only commit:
  an all-retain restatement with no block, which commits because the accounting
  it produces differs from the accepted one. It records retention and nothing
  else, so a host that wants the repair to say *why* a message is retained has no
  place to say it: `OmitReason` is attached to omission, not retention.
- `render` is the only consumer that checks the epoch. `projection()` reads
  committed state alone, so it cannot notice a history it was never given; a host
  that calls `render` with the wrong history gets the error, one that only reads
  `projection()` does not.

**Coverage is restated, not accumulated.** Every accepted proposal names a
disposition for every bound message, so accounting is a whole-state restatement
rather than a patch. That closes the transitive-coverage gap in practice: if a
proposal folds a span an earlier block still transitively covers but *retains*
those sources, the earlier block loses its covers and its summary leaves the
projection — the messages then render verbatim, never twice. The overlap test in
`check_overlap` reads direct covers only, so this case is not refused; it is
resolved by the restatement. A block losing its covers this way produces no
invalidation record, which is the accounting model working as specified: the host
said "show these verbatim". `a_later_proposal_that_retains_a_folded_span_drops_its_summary_instead_of_printing_twice`
pins it, and `recovery_refuses_two_blocks_that_claim_one_position` guards the
forged-payload case where two blocks claim one *emission slot*: acceptance and
recovery refuse the state by name, so the renderer never sees it. Its companion
`recovery_accepts_two_blocks_that_share_a_provenance_anchor` pins the other half
of the rule — a shared anchor is legal and both summaries print, at their own
slots.

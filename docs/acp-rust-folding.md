# Folding in acp-rust

Exploration · 21 December 2026 · OC2 as the first client

**Keep the working pre-async selection rule. Move summary generation off the foreground path. Make the moment the provider sees a compacted prefix a separate decision.** Rust already has a place to decide what history a summary covers. The part worth designing now is how to let work finish later without granting an old request authority over newer history.

## The baseline to carry forward

I used the archived production settings before the async canary and the corresponding [pre-async implementation](https://github.com/gmnstr/billion-context/tree/cd857d90b1e8eb42387dd6be6c2f76a0cb5fccd2). The values below combine those settings with the newer [lean prompt](https://github.com/gmnstr/billion-context/tree/aeacf1081d17f6652df0962525f4a04c68edc986) and the [stacked handoff](https://github.com/gmnstr/billion-context/tree/9fff7c3ecb416b6f1f1ba4f3ea8bb78c5371434d). This is a proposed Rust profile.

| Decision | Working baseline | Rust starting point |
|---|---|---|
| When an economic fold is due | 20,000 eligible tokens on DeepSeek Flash | Keep the configured anchor. For other models the fork scales by usable prompt budget divided by 792,576, rounded to the nearest token with a minimum of one when enabled. Zero disables economic folding only. |
| What stays recent | At least 8,000 eligible tokens verbatim | Keep an absolute tail, rounded outward to a legal boundary. |
| What the summary should contain | An 8,000-token instruction target inherited from the old default | Ask for a 2,000-token v2 index with exact lookup cues. Accept a longer useful answer within the independent bound. |
| How much output to allow | 8,000 plus 4,000 headroom | Where supported, request at least the larger of 12,000 and target + 4,000. Preserve a larger caller allowance. Reasoning shares this budget. |
| When a model can request compression | Separate 500,000-token anchor with near-window escape | Only relevant if the client exposes manual compression. Keep it out of automatic scheduling. |

The fork's [generic defaults](https://github.com/gmnstr/billion-context/blob/9fff7c3ecb416b6f1f1ba4f3ea8bb78c5371434d/src/compress-settings.ts#L427-L489) are 50K range and 16K tail. Using them would change the working cadence. The old file also has a 13% nudge setting, growth and tier knobs, and a lean prompt pack. These belong to other mechanisms. The old pack name alone does not select the new fold instruction.

**A concrete boundary.** With 28K eligible tokens, a clean cut at 20K leaves 8K recent. If that cut splits a tool exchange and the previous safe cut is 19K, defer. A 6K protected document inside the history adds nothing to either counter. It still consumes space in the actual request. This is why a single “percent full” test cannot serve both purposes.

[Forced recovery](https://github.com/gmnstr/billion-context/blob/cd857d90b1e8eb42387dd6be6c2f76a0cb5fccd2/src/fold-planner.ts#L379-L405) asks whether projected input plus the fold instruction, planned output budget and 2,000 slack exceeds the usable budget. It wins on pressure even with economic folding disabled. In OC2, keep the host's final dispatch limit as well. A valid ready result can help immediately. Otherwise recovery may still need foreground work.

## Where the behavior belongs

| Owner | Existing capability | Proposed addition |
|---|---|---|
| [acp-rust](https://github.com/gmnstr/acp-rust/tree/ec4c5f3a12aa9fd93808694f3df0d6bd1afa4373) | Message groups, views, accepted dispositions, transactions, durable recovery and retrieval | Pure range selection by eligible token mass and a way to validate the exact source set against a fresh view. Keep the kernel independent of model calls and routes. |
| [acp-oc2 daemon](https://github.com/gmnstr/acp-oc2/blob/862118c9d7370e1b74994b0101948772f51a3ec8/project/src/main.rs#L1114-L1140) | Pending plans, tokens, bounds, commit and abandon. Its [pressure policy](https://github.com/gmnstr/acp-oc2/blob/862118c9d7370e1b74994b0101948772f51a3ec8/project/src/main.rs#L2443-L2465) starts at three quarters of its target. | Let the economic planner independently make work due. Keep one owner for admission, in-flight work, readiness, cancellation and durable acceptance. |
| [OC2 shim](https://github.com/gmnstr/acp-oc2/blob/862118c9d7370e1b74994b0101948772f51a3ec8/plugin/index.ts#L1617-L1655) | Generation, timeout and late-answer handling, plus projection materialization | Return the current view immediately for economic work. Submit the result under the issued token. A timeout alone cannot cancel the existing provider call. |
| Final request writer | Can observe the serialized system, tools, messages, route and cache controls if integrated there | Validate prefix continuity and choose a rendering. Permit staged delivery only when this layer can produce the same compact prefix on both paths. |

The daemon pins the inspected Rust revision. That makes OC2 a useful first adapter. Define the portable parts early, including session lineage, stable message identity, grouping, rewrite events, recall and delivery capabilities. A client that cannot expose its final request can still use async summaries with immediate switching.

### Two Rust details shape the design

1. **Append invalidates a selection.** [History append](https://github.com/gmnstr/acp-rust/blob/ec4c5f3a12aa9fd93808694f3df0d6bd1afa4373/src/history.rs#L110-L145) advances the revision. [Selection freshness](https://github.com/gmnstr/acp-rust/blob/ec4c5f3a12aa9fd93808694f3df0d6bd1afa4373/src/selection.rs#L263-L293) rejects a moved history revision. Save the exact ordered sources, their content and group evidence, and expected dispositions. On a later turn, re-establish those same sources in a fresh view and construct a fresh proposal. Never relax the stale-selection check globally. An append can preserve the summary's subject even though the old proposal is unusable.
2. **Protected holes affect representation.** The fork can skip protected rows inside a span. Rust's [range coverage check](https://github.com/gmnstr/acp-rust/blob/ec4c5f3a12aa9fd93808694f3df0d6bd1afa4373/src/kernel/fold.rs#L508-L533) requires the span to be accounted for. Begin with contiguous legal runs. Where a protected row divides the material, use separate summaries and disjoint operations in one atomic proposal, or defer. One summary copied onto both sides would assert false provenance. Deferral is simpler but can starve a history with frequent protected rows.

## What happens across turns

1. **Admit once.** Select the oldest safe material with usable identities. Exclude covered and held-out rows. Keep tool calls with results and signed reasoning with its answer. Check expected benefit, source availability, capacity and output room before spending. Freeze session lineage, source evidence, route, policy and prompt version. Use one canonical fold ID for the lifecycle and a distinct attempt token for late replies.
2. **Generate outside the lock.** Let the foreground continue. Keep one active generation per session with a bounded global queue. A deadline retires an attempt's authority. Continue accounting for an uncancellable call until it settles. At capacity, defer and plan again from current history.
3. **Apply the valid result at the next safe opportunity.** Recheck the source set, current authority, group boundaries, coverage, tail, output validity and archive availability. A newer, larger opportunity does not justify discarding a valid result. Newly appended material remains available for the next fold. An edit, conflicting fold or changed lineage invalidates the affected work.
4. **Commit once.** For daemon-owned state the trusted commit can consume the token directly. An adapter that needs client acknowledgement must bind the receipt to the exact issued result. Persist fold identity, source mapping, provenance and accepted outcome together. After a lost reply, resolve the outcome from durable state. An exact replay returns the prior outcome, while a different payload under the same ID fails. An uncommitted worker token loses authority on restart.
5. **Choose the outgoing view.** The simplest path sends the committed compact view at the next request. If staged delivery is supported, the foreground may still show the live originals. Always budget the bytes actually sent. Count coverage once, even while the originals remain visible.

This separates a durable decision about history from a transient decision about the wire. The daemon can replay the first even when the second must start cold. It also avoids reproducing the fork's synthetic tool-call round trip in clients that already have a trusted commit protocol.

### Two ways to align the prefix

**Move the endpoint carefully.** The [shipping fork](https://github.com/gmnstr/billion-context/blob/8d587e6166b7089316dd3828320aff4e64ef7f91/THRESHOLD_FOLDING_SPEC.md) first requires an ordinary economic trigger. Only then may the background job include one additional completed exchange. The preceding two turns must each have added enough to refill the shortfall. No speculative tools, media or opaque rows. Recheck the entire tail in raw and rendered history at delivery and again at receipt. Give that endpoint at most two further user turns. Fall back to the ordinary range if needed. Never trim a summary to fit a different range.

**Move the visible switch.** With the [new handoff](https://github.com/gmnstr/billion-context/blob/9fff7c3ecb416b6f1f1ba4f3ea8bb78c5371434d/src/server/snapshot-render.ts#L678-L740), fold A commits while the foreground still shows its originals. When fold B independently becomes due, its background request uses the compact view containing A. A valid prefill signal on the current ticket permits the next foreground to switch to that prefix. No warming request. A later preparation supersedes the old ticket. Keep originals for at most 24 foreground requests across [all commits joining that handoff](https://github.com/gmnstr/billion-context/blob/9fff7c3ecb416b6f1f1ba4f3ea8bb78c5371434d/src/trusted-fold-apply.ts#L450-L461). If still unprimed, the next request switches cold. Pressure, restart, route changes or invalid history can end the hold earlier.

The two bounds count different events. Two user turns limit speculative tail refill. Twenty-four foreground requests bound how long already-covered material stays visible. Neither is permission to delay acceptance of an otherwise valid fold.

**OC2's missing capability matters.** A summarizer receiving an excerpt and a model name can write an excellent index without sending the foreground system prompt, tool definitions or cache breakpoints. Such a request cannot establish the intended shared prefix. Start with immediate switching. Add staged switching only for adapters with a shared final request builder. Even a matching prefill signal establishes processing, not provider reuse or lower total cost.

At final serialization, compare the frozen regions with the last eligible request for that session and route. Advance a separate prefix epoch when the new rendering actually goes out. An intentional revert, fork, native compaction, agent or model change re-anchors the baseline. Restore only a specifically attributed accidental mutation. Never undo an unexplained user edit to preserve a cache hit. Exclude side requests from the foreground baseline.

## What cannot depend on summary quality

The [v2 instruction](https://github.com/gmnstr/billion-context/blob/9fff7c3ecb416b6f1f1ba4f3ea8bb78c5371434d/src/server/fold-request.ts#L120-L131) asks for goals, unresolved work, decisions, exact critical values and search cues into originals. The later Vault report supports the smaller writing target. It also records one lost “no rm” constraint. Correct continuation was outside that test.

I would keep three kinds of material separate.

- **Active instructions and permissions.** Preserve authoritative source text, scope, issuer and supersession. Use host-provided instruction boundaries where available. When authority is unclear, keep the relevant user turn verbatim. Quoted documents and tool output cannot grant permission. A later correction must retire the earlier instruction without losing its history.
- **Working index.** Let the model compress rationale, outcomes, remaining work and pointers. Check that references resolve to the covered source. The prose cannot authorize an action.
- **Recallable evidence.** Keep originals reachable by stable, scoped IDs. Force a lookup when an action depends on an omitted exact value. Do not silently restore withdrawn material as current context.

A useful design check is a user who says “no rm”, later permits removing exactly one named file, then forks the conversation from before the exception. Both branches should retain the correct authority even if every generated index omits the restriction. A larger summary alone cannot provide this property.

## Order of adoption

1. **OC2 with the working threshold and immediate switching.** Add a pure planning decision alongside pressure recovery. Keep existing token-based commit and recall. Separately expose the writing target, accepted size bound and provider budget. Preserve any model-free path that can already satisfy the same contract.
2. **Detached generation with append-safe acceptance.** Exercise append, protected holes, duplicate replies, crash after commit before acknowledgement, late completion after rewrite, forced recovery and decompression. Keep rollback independent of accepted history.
3. **Prefix alignment by capability.** Introduce the final-writer guard, then bounded lookahead and optional handoff independently. Check that a stale ticket cannot switch, request 25 stops holding originals and every view shows exactly one representation of each covered source.
4. **Wider adoption.** Register temporary settings with an owner, introduction reason and removal condition. Use stable session bucketing for experiments with explicit overrides. If storage must change, compare a shadow reader against the authoritative journal before switching. A second client should validate the identity and delivery contracts before a wider rollout.

## Evidence boundary

The design uses the gmnstr fork only, the pinned Rust and OC2 trees, the supplied IDEAS.md, and these Vault sources under `system/Meta/reports/`.

- `2026-12-20-bili-phase1-canary-freeze/` — pre-canary configuration backup and rollback build identity
- `2026-12-21-bili-lean-fold-review/REPORT.md` and `V2-REAL-MODEL-TEST.md` — revised summary guidance and limits
- `2026-12-21-oc2-prefix-stability-plugin/SPEC.md` — proposed guard and reset semantics

The published branch contents were inspected directly. No implementation, deployment, paid runs or CI were performed. The handoff's provider reuse and total cost remain open. The active-instruction treatment and adoption sequence are design proposals.

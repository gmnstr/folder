# acp-rust — ideas and design inheritance

Started 2026-12-21, from the bili campaign debrief.
Status: idea document, not a spec. Daniel's read
(2026-12-21): acp-rust is probably the next project
to attack after FNMS.

## What acp-rust is

Daniel's own Rust implementation of the context
engine ideas developed and battle-tested in his
billion-context fork (gmnstr/billion-context).
The TypeScript fork is the prototype; acp-rust is
the product. The fork's code is disposable. Its
contracts are the inheritance.

## Sequencing (Daniel, 2026-12-21)

- Nothing goes upstream in this phase of the
  process. That is sequencing, not a ruling-out
  of upstream contribution ever.
- If the bili fork is ever released publicly, it
  will be a static archive: no PRs, no issues, no
  maintenance promise. A publication, not a
  project.
- Release of the fork archive makes sense only
  after acp-rust is out and stable. The fork then
  reads as provenance and research record, not as
  a competing project. Waiting costs nothing; the
  work is not perishable.
- Rationale for not engaging upstream mid-flight:
  upstream (ranxianglei/billion-context, ~9,600
  stars, 2,180 open issues, PR numbers past 9000)
  is a firehose. A half-formed divergent
  architecture dropped into it would have been
  noise, and a finished, stable artefact is what a
  maintainer could actually use.

## From Daniel's fork (the depth)

Developed and verified in the fork; these transfer
as contracts, not code:

- Threshold-driven economic folding: admit
  carefully, generate once, apply mandatorily for
  valid candidates. Exceptions are validity
  exceptions only.
- Async folding with zero foreground blocking
  (canary: fold wait p50 6,230 ms to 12 ms, zero
  discards vs legacy 5.7%).
- Receipt authority: at-most-once delivery,
  durable provenance on committed blocks
  (bili.fold-block-provenance), deterministic
  replay.
- Canonical identity for folds: invalidation,
  teardown, eviction and GC all keyed on one
  canonical id.
- Prefix stability across the entire lifecycle as
  an invariant, including deliberate transitions.
- Cache-transparent fold delivery: the next
  already-due background fold establishes the
  compacted prefix before the foreground switches
  to it. No dedicated warming request. (Offline:
  post-delivery excess suffix 2 bytes vs matched
  folding-off turn. Live provider verification
  still open.)
- Summaries as an index into archived, recallable
  originals, not the last copy: lean 2K default,
  routing cues and exact critical facts, zero-miss
  critical retention gate.
- Prefix-stability guard placed where the request
  bytes are final: inside the proxy/egress path,
  with a per-session prefix epoch, fold commits at
  the point of application, restore for attributed
  mutations, re-anchor for legitimate resets
  (revert, fork, model/agent switch, native
  compaction), and miss-attribution telemetry.
  Design: vault SPEC v2,
  system/Meta/reports/2026-12-21-oc2-prefix-
  stability-plugin/.

## From upstream (the breadth)

Upstream went wide where the fork went deep.
Patterns worth adopting for acp-rust:

- Canonical message and session identity as
  written contracts (their MESSAGE-IDENTITY and
  SESSION-IDENTITY specs), decided before the
  engine. Most lane problems are identity problems
  in disguise.
- Multi-client lanes (Claude Code, Codex, Zed,
  Command Code, pi, Hermes): client-agnostic core,
  per-client wire adapters.
- Lifecycle ledger for configuration: every
  temporary switch registered with introduction
  reason and retirement condition, CI-enforced so
  no knob exists outside the ledger. Adopt on day
  one; expensive to retrofit. (The fork's own
  foldSessionScope config-surface debt is the
  local evidence.)
- Deterministic rollout bucketing: env, then
  config, then stable hash bucket of session id.
- Foreign compaction interception: detect and
  intercept the client's own native compaction
  instead of pretending it does not happen; treat
  it as an epoch event.
- Storage migration in shadow mode: new store
  proves itself while the old stays the source of
  truth, then flips.

Summary line: acp-rust wants the fork's engine
and upstream's governance.

## Open questions

- Review of the fork's two newest commits
  (cache-transparent delivery feba5fe74, lean
  summaries 5c3b179cd) by an unlike lineage
  (Claude) before anything builds on them.
- Live provider verification of cache-transparent
  delivery: does the provider reuse a prefix
  established by a background request? DeepSeek
  direct lane is the natural test (content-
  addressed cache); Anthropic's breakpoint cache
  is the risky case.
- Guard spec v2 open questions, incl. whether the
  OC2 attribution patch lives upstream or as a
  local port patch.
- What is acp-rust's first client lane? OC2 is the
  incumbent; the identity contracts argue for
  deciding the multi-client shape early.

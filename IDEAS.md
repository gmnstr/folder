# folder: ideas and design inheritance

Status: idea document, not a specification. Nothing here is a
promise. Where a claim is about the fork's code, it describes
the state of that code, not of folder.

## What folder is

folder is a Rust implementation of the context engine ideas
developed in the billion-context fork. The fork is a TypeScript
prototype. folder is the product. The fork's code is disposable;
its contracts are the inheritance.

## Sequencing

- Nothing goes upstream during this phase. This is a sequencing
  choice, not a ruling-out of upstream contribution later.
- If the fork is released publicly, it will be a static archive:
  no pull requests, no issues, no maintenance promise.
- An archive of the fork makes sense only after folder is out and
  stable. The fork then reads as a provenance and research record,
  not as a competing project.
- Reason for not engaging upstream mid-flight: the upstream
  project receives a high volume of issues and pull requests. A
  divergent architecture added before it was finished would have
  been noise. A finished, stable artefact is easier for a
  maintainer to use.

## From the fork (the depth)

Developed and tested in the fork. These transfer as contracts,
not as code:

- Threshold-driven economic folding: admit carefully, generate
  once, apply mandatorily for valid candidates. Exceptions are
  validity exceptions only.
- Async folding with no foreground blocking. In the fork's canary
  run, fold wait time fell from a p50 of 6,230 ms to 12 ms, with
  zero discards against 5.7% under the legacy path.
- Receipt authority: at-most-once delivery, durable provenance on
  committed blocks, and deterministic replay.
- Canonical identity for folds: invalidation, teardown, eviction
  and garbage collection are all keyed on one canonical id.
- Prefix stability across the whole lifecycle as an invariant,
  including deliberate transitions.
- Summaries as an index into archived, recallable originals, not
  the last copy. The fold prompt contract is at version v4. It
  has a marked Constraints section, a 2K index target, an echo
  filter that strips leaked tool-ban lines, and a prohibition on
  tool calls inside the fold request.
- Cache-transparent fold delivery: the next already-due background
  fold establishes the compacted prefix before the foreground
  switches to it, with no dedicated warming request. Offline, the
  post-delivery excess suffix was 2 bytes against a matched turn
  with folding off. Live provider verification is still open.
  The code for this exists only on a branch of the fork. It is
  not merged, and the fork's current stateless generate call
  cannot run it.
- Prefix-stability guard placed where the request bytes are final,
  inside the proxy or egress path. It uses a per-session prefix
  epoch. Folds commit at the point of application. Attributed
  mutations are restored, and legitimate resets (revert, fork,
  model or agent switch, native compaction) re-anchor the epoch.
  Miss attribution is recorded as telemetry.

## From upstream (the breadth)

Upstream went wide where the fork went deep. Patterns worth
adopting for folder:

- Canonical message and session identity as written contracts,
  decided before the engine. Most lane problems are identity
  problems in disguise.
  Warning: do not adopt the upstream message-identity scheme as
  written. Its content-hash plus occurrence-number ids can reuse
  an id, which is upstream issue #69. folder-core already prevents
  this by construction. Any identity scheme adopted must carry the
  non-reuse rules that issue #69 calls for.
- Multi-client lanes (Claude Code, Codex, Zed, Command Code, pi,
  Hermes): a client-agnostic core with per-client wire adapters.
- Lifecycle ledger for configuration: every temporary switch is
  registered with its introduction reason and retirement
  condition, and CI enforces that no knob exists outside the
  ledger. Adopt on day one; it is expensive to retrofit.
- Deterministic rollout bucketing: environment, then config, then
  a stable hash bucket of the session id.
- Foreign compaction interception: detect and intercept the
  client's own native compaction instead of ignoring it. Treat it
  as an epoch event.
- Storage migration in shadow mode: the new store proves itself
  while the old one stays the source of truth, then the two flip.

Summary line: folder wants the fork's engine and upstream's
governance.

## Open questions

- Review of the fork's two newest commits by a reviewer outside
  the fork's own lineage, before anything builds on them.
- Live provider verification of cache-transparent delivery: does
  the provider reuse a prefix established by a background
  request? A direct DeepSeek lane is the natural test, since its
  cache is content-addressed. Anthropic's breakpoint cache is the
  riskier case.
- The guard's open questions, including whether the OpenCode
  attribution patch lives upstream or as a local port patch.
- What is folder's first client lane? OpenCode 2 is the incumbent.
  The identity contracts argue for deciding the multi-client shape
  early.

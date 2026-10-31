# ACP-Rust roadmap

**Baseline:** the Phase 1 baseline review in `docs/phase1-baseline-review-7c28f19.md`
(artifact `7c28f19`); current work is its remediation on
`feat/kernel-reversible-lifecycle`.

This is a design roadmap, not an implementation contract or a claim that the
phases are complete. Its scope is ACP-Rust: a transactional context kernel,
its library interface, policy, and file-backed persistence. Existing contracts
remain authoritative until deliberately revised. In particular, preserve
accepted-state semantics, reversible lifecycle, provenance, recovery identity,
rollback floors, and read-only recovery. Do not reopen settled identity
decisions without a concrete counterexample.

| Phase | Focus | Intended outcome |
| --- | --- | --- |
| 1 | Consolidate baseline and authority semantics | Independently checked baseline and a clear, versioned contract |
| 2 | Context discovery and inspection | Scoped, read-only search, inspection, and status |
| 3 | Advanced compression policy | Advisory, revision-bound selection and hierarchical planning |
| 4 | Projection and persistence efficiency | Measured improvements for specified workloads |
| 5 | Public API authority and hardening | A reusable library with enforceable authority boundaries |

Phases describe objectives, not permission to bypass dependencies. In
particular, enforce the single-writer assumption early for file-backed stores,
before relying on them where concurrent opens are possible. Broader breaking
API restrictions can wait until the interface and the separate integration
pin have stabilized.

## 1. Consolidate the baseline and define authority

Close the independent-review gap for the post-remediation baseline; pin the
reviewed commit and clearly version the kernel contract. Reconcile current
documentation with implementation and evidence, retaining explicit limits
rather than presenting a passing review as proof of physical power-loss
behavior or semantic correctness.

Before designing discovery APIs, document and test the distinction between
identifiers and capabilities, their permitted uses, and the effects of
recovery on issued handles. Specify whether inspection values are immutable
snapshots, borrowed views, or live handles, and distinguish supported
construction and mutation paths from prototype escape hatches. This describes
the existing identity decisions rather than reopening them.

**Conditional safety prerequisite:** before treating a file-backed store as
safe for independent concurrent opens, enforce exclusive writer ownership and
reject a second writer. Specify lock ownership, crash behavior, platform
support, and replacement/reopen behavior. This does not require distributed
multi-writer coordination or block other Phase 1 work; until enforcement
exists, deployments must maintain the documented single-writer constraint.

**Acceptance:** the pinned tree has independently checked correctness claims,
no unresolved material findings, a versioned contract, and explicit authority
and recovery semantics. Outstanding assumptions and review limits are named.

## 2. Context discovery and inspection

Define discovery scopes and disclosure rules **before implementation**:

1. The current visible projection.
2. Active summaries and explicitly requested underlying source material.
3. Retired, invalidated, or historical material, if supported, under an
   explicit separate scope.

Historical or withdrawn material must not silently appear as current context.
Results identify their scope, status, typed identity, and provenance; a hit is
not authority to mutate a block or proof that source content remains valid in
the current binding. Specify how results resolve through the hierarchy and how
stale or unavailable references fail.

Start with deterministic, read-only keyword or lexical search rather than
embeddings or a complex indexing engine. Add inspection of provenance, tier,
coverage, relationships, status, and available retrieval depths, and status for
compression structure and existing blocks. Compressible regions are relative
to a policy; budget estimates are relative to a named estimator and must not
be represented as provider-accurate token counts.

**Acceptance:** scoped results resolve to the intended material and hierarchy,
distinguish current from historical or invalidated material, and do not mutate
accepted state or confer mutation authority. Tests cover empty, stale, and
invalidated results as well as disclosure boundaries.

## 3. Advanced compression policy

Extend the pure planning layer beyond selection of an old contiguous prefix:
eligible non-prefix spans, multiple independent blocks, hierarchical rollups,
tier progression, configurable pinning and recent-context protection,
minimum-benefit and budget-aware selection, and grouped-message safeguards.
Avoid imposing a universal strategy: hosts and models may supply their own
selections.

Policy proposes; the kernel validates and accepts or rejects. Plans must bind
to the relevant view or revision and be revalidated on acceptance. Span
selection is distinct from summary generation: a proposed benefit may be an
estimate until the host supplies a summary and an identified estimator.

**Acceptance:** policies can propose multigenerational plans across independent
blocks without gaining acceptance authority. Tests cover valid plans and
rejection of stale views, changed groups, consumed blocks, and overlaps. The
kernel enforces tier non-descent and permits equal parent and child tiers;
policy normally selects strict ascent and refuses when it cannot select a
representable higher tier. Test both guarantees without strengthening the
kernel contract.

**Milestone:** core context-management capability complete for specified use
cases. A library-level scenario must discover compressed material and inspect
its provenance, retrieve original material behind a selected block, compress
a non-prefix region, maintain multiple independent blocks, perform a
hierarchical rollup, and preserve or explicitly invalidate results across a
rewrite. This is not a claim of production readiness, an enforced public API
boundary, or unqualified scalability.

## 4. Projection and persistence efficiency

Measure repeated rendering and reconstruction, and consider exposing a
deterministic stable projection prefix so consumers can preserve their own
prefix caches. Provider-specific caching remains outside the kernel.

Measure full-state write amplification, journal growth, checkpoint cadence,
and recovery latency. Evaluate delta journaling or copy-on-write against the
snapshot design; adopt a more complicated format only when measurements
justify its additional recovery and compatibility obligations.

**Acceptance:** repeatable reports identify the environment, workloads,
state sizes, limits, checkpoint cadence, and observed time, memory, and disk
growth. Improvements preserve recovery, provenance, and transaction guarantees.
The existing full-state write path and journal processing do not establish
constant cost for indefinitely growing histories. Prior baseline measurements
were made in the local session container, not CT 104; do not label them as CT
104 results. Future Rust tests and compilation run on CT 104.

## 5. Public API authority and hardening

Once the interface stabilizes, restrict direct access to authoritative mutable
state and journal internals where needed. Make validated transactions,
identity-fenced recovery, read-only inspection, and constrained construction
and restoration the normal supported paths. Preserve the distinction between
identity and authority established in Phase 1.

Strengthen assurance with adversarial, property-based, and mutation tests of
the actual public boundary, including invalid construction, stale handles,
recovery, and attempts to bypass transaction validation.

**Acceptance:** ordinary library consumers cannot accidentally bypass the
published guarantees through supported APIs, and discriminating tests exercise
those boundaries. Any remaining escape hatches and compatibility breaks are
explicit.

## Out of scope

Model inference and summary generation, agent-facing tools and prompts,
provider token accounting and cache statistics, OC2/Codex lifecycle wiring,
semantic correctness certification, and distributed multi-writer
coordination belong outside this roadmap. Provenance alone cannot certify the
semantic quality of a summary. The goal is useful equivalent capabilities,
not feature-for-feature replication of a reference implementation.

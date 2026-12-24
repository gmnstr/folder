# Phase 1 baseline review: 7c28f19

This record covers an independent review of the library and governing contracts
at commit `7c28f19d812fcf3e7bd5d8a258d783bd395796b0`. It does not establish
production readiness, semantic correctness of generated summaries, physical
power-loss behavior, or scalability.

## Test container verification

The complete 353-path tracked tree was staged in a new test-container directory and
its file contents matched the commit before and after testing. One `cargo test`
run passed 227 unit/integration tests and one compile-fail doctest, with zero
failures or ignored tests. It used Rust 1.99.1 on the test container, not a local compiler.
Extracted permission modes differed by group-write bits; executable bits were
preserved. The separate host-integration demo crate was not built or tested.
See `docs/evidence/2026-10-31-baseline-7c28f19.md` for exact commands,
the retained log and manifest, environment, and limitations. This single run
does not establish portability, repeatability, or benchmark performance.

## Review input and limits

- The review fixture was extracted from the commit's Git archive, including
  `src/`, `tests/`, `examples/`, the Cargo manifests, and relevant contracts;
  it deliberately excludes unrelated host-integration demos and prior report
  files. Its per-file manifest is
  `<private-notes>`
  (SHA-256 `a287d61687d4364b510ce46eab3b92a0b2f7908c097edec7cebbc07d28c76b9f`).
- At fixture staging, the `src/` and `tests/` fixture directories compared
  equal to the then-current working tree using `git diff --no-index --quiet`;
  the working tests have since been modified. The fixture archive's
  SHA-256 was `95e4a03fc5ef01df3e8651894e2d59172bda220d77cf431b9be01bfa3b4e7157`.
- The `judge.first-review` payload gate returned
  `{"ok":true,"gate":"first-review-payload","hits":[]}`. The review sandbox
  `acp-rust-7c28f19-baseline` had tree digest
  `sha256:d40a8154afbb16b94f201495298dbce401679f1ed3f148553e9c627fe7f743f3`
  and no execution presets; Rust execution was restricted to the test container. The
  reviewer therefore could not independently execute Rust behavior under the
  review sandbox, and any behavior-based findings require separate verification.
- The byte-identical `docs/kernel-v2-contract.md` contains historical review
  notes. The independent review cannot be represented as fully blind to that
  embedded history, despite its gated prompt and staged inputs.
- `MUTATION-EVIDENCE.log` is historical evidence for `837bca2`, not a
  current-tree mutation run. No current-tree rollback mutation detection claim
  is made by this record.

## First review result

The first reviewer returned **INCONCLUSIVE**, `coverage_complete: false`,
`ship_decision: null`. The reviewer inspected the four core contracts and
`src/store/host.rs`, `src/store/floor.rs`, `src/identity.rs`,
`src/store/file.rs`, `src/journal.rs`, `src/store/frame.rs`, and
`src/kernel.rs` through line 1186. The reviewer did not cover the remainder of
`src/kernel.rs`, `src/kernel/fold.rs`, `src/store/{codec,crc,stream,mod}.rs`,
the tests, examples, binary entry points, `docs/compression-slice.md`, or
`docs/roadmap.md`. The result is not a pass or a ship decision.

The reviewer reported two observations:

1. **FR-1, medium, uncertain contract interpretation:** recovery validates
   structural state before checking store and incarnation in
   `src/identity.rs:147-158`. A damaged foreign or reused-incarnation state can
   consequently produce `InvalidState` first. The reviewer asked whether
   `docs/recovery-contract-spec.md:172-174` requires identity checks to precede
   structural validation, or only other reference checks. No executable
   reproduction was reviewed. The targeted reviewer concluded that A3 orders
   reference checks, not structural validation, so the code does not violate
   A3 as written; the diagnostic precedence could be clarified in the spec.
2. **FR-2, low, documentation:** `docs/contract.md:236-239` duplicates a
   summary-trust decision entry. This has not been changed as part of the
   pinned baseline.

The reviewer had no current test or mutation evidence and reported no
demonstrated critical or high defect in the inspected surfaces. This is not a
finding that the uninspected surfaces are defect-free. A separate targeted
review was requested for the uncovered surfaces and FR-1 interpretation.

## Targeted follow-up

The follow-up reviewed the remainder of `src/kernel.rs`, `src/kernel/fold.rs`,
`src/store/{codec,crc,stream,mod}.rs`, and the two projection-cost and tail
memory test files. It did not review the other test files or all requested
documentation, and did not execute Rust. It identified two unverified concerns
for further investigation: repeated scans in many-block span lookup and
recursive provenance-cycle checking at potentially large depths. Additional
lower-severity observations concerned codec allocation and count bounds, and
dependencies between block-reference validation and later indexing. These are
observations, not confirmed defects; the reviewer provided no behavioral
execution receipts. A separate test-file review and bounded test-container
investigation were requested. Neither a complete review nor a pass is claimed.

The bounded test-container investigation is recorded in
`docs/evidence/2026-10-31-blockspan-and-acyclic-recursion.md`. In its
single-message, all-active-block workload, instrumentation counted 359,400
binding visits in the 600th prepare and 720,000 during a 600-block render.
Accept-side revalidation dominated prepare time at that size. Measured ordinary
accepted chains reached recursion depth one; this does not establish safety for
arbitrary replayed or hand-built states. No optimization or general scalability
claim follows from these workload-specific experiments.

## Test-file review and triage

A separate read-only reviewer inspected `tests/{conformance,durable,
durable_crash,findings,lifecycle,slice}.rs` and the three core contracts. It
did not inspect implementation or execute the tests. Its concerns include a
missing discriminating test of reference error precedence when multiple fields
are wrong; two focused tests have since been added in `tests/conformance.rs`.
On the test container, a clean full run with this uncommitted test-only delta passed 229
unit/integration tests and one doctest. Two isolated reorder mutations each
made both new tests fail; see
`docs/evidence/2026-10-31-a3-reference-precedence-tests.md` for the
precise mutations and the stale-build incident requiring a clean rebuild. An
independent targeted review of the test delta requested revision. This later tree is
not the pinned baseline. The reviewer's claimed gap at the exact rollback
floor boundary is not borne out: `tests/durable.rs:1479-1485` recovers at
revision 1 with floor 1 and rejects floor 2. This is a test-text observation,
not a physical durability guarantee.

The reviewer also noted that in-process fault injection and process abort do not
establish physical power-loss behavior, and that the trusted-assembler test
records an escape hatch rather than proving forgery resistance. Both remain
limitations. Review of the findings does not convert the partial first review
into a complete whole-artifact review.

### Test-delta review

The targeted reviewer returned REVISE: two assertion messages incorrectly name
the reference errors, and the new precedence matrix does not explicitly use
an old reference after recovery. The labels were corrected and a
recovery-specific test added, without production changes; a separate clean CT
104 run passed 230 unit/integration tests and one doctest. The test and its
independent second-fault control were each discriminated by targeted mutations.
See `docs/evidence/2026-10-31-a3-reference-precedence-revision.md`.
An independent read-only review of the revised test delta identified an
incorrect explanation of why a view was absent after recovery. The test name,
comments and evidence now correctly say it was never committed; the reviewer
rechecked that correction and found the material finding resolved, with no new
material defect in the test code. The corrected test delta passed the full test-container suite again (230 unit/integration tests and one doctest). The review did
not execute Rust or independently verify the remote mutation results. See §9
of the revision evidence for tested-byte hashes and correction details. The
earlier reviewer also flagged
untested later precedence pairs, naming differences between spec and code, and
the already-documented `Kernel::new` default-identity collision limitation.
The existing limitation is not a finding that distinct, correctly assigned
store identities are allowed to alias, nor a reason to change the settled
identity model in this slice. Review execution was unavailable; behavioral
claims were not independently executed by the reviewer.

The test worker reported running `chmod +x <workdir>/*.sh` on the test container, potentially
adding executable permissions to unrelated existing scripts. Their previous
modes were not captured, so they cannot safely be restored from this evidence;
file contents were not changed by that command. The resulting read-only
inventory identifies 106 affected scripts, including 100 not attributable to
that worker, now mode `755`; prior execute bits are unknown. Read/write bits
and contents were unchanged. The full inventory is in §8 of the revision
evidence; no permission restoration was attempted.

## Closure (2026-10-31)

The review proceeded through successive passes, including passes after the
remediation commit `540188a` (child of the frozen baseline `d2de1e8`). Coverage
accounting across the passes:

- Pass 1 (`judge.first-review`, pinned fixture): ~15% by lines — `src/identity.rs`,
  `src/tiers.rs`, both kernel/recovery contracts fully; `src/kernel.rs` partial.
  Confirmed A2/A3 ordering, equal-tier legality, tier saturation.
- Pass 2 (coverage completion): `src/store/*` all files, `src/journal.rs` full,
  `src/kernel.rs` 1-800/860-1339/1785-1967, `tests/findings.rs` full. No Defect.
- Passes 3–4 (test delta + assertions): `tests/conformance.rs` precedence matrix,
  `tests/findings.rs`, contract row mapping; produced the REVISE round that
  landed in `540188a`.
- Pass 5 (C3 focus): confirmed the C3 retrieval gap that drove the remediation.
- Pass 6a (durable/durable_crash, 1-1942/1-244): no contradiction; S49 dir-sync
  claim confirmed against code, mutant record and `CompactDirSync` test.
- Pass 6b (lifecycle/slice/conformance 1250+/projection_cost/tail_memory/demos):
  no Defect.
- Final gap pass: `src/kernel.rs:1520-1584`, `src/retrieval.rs` mapping
  (`kernel-v2-contract.md:455` ↔ test at `src/retrieval.rs:192`, discriminating),
  journal/file-backed sync ordering vs `durable-store.md` §4/§4.1 — consistent.

The C3 test-coverage gap was identified as Medium and remediated in `540188a`;
the subsequent scoped passes reported no outstanding Defect-, High- or
Medium-class findings. Baseline verdict: **PASS with the limitations below**;
this is not a production-readiness or complete blind-review claim. Test outcomes on
`540188a` were verified by a clean test-container run (232 runs, 0 failed); the tracked
tree was verified equal to the commit. slop-gate 0.7.4 was additionally run as
supplementary structural evidence (baseline index clean; one Low `near_clone`
in test scaffolding on the remediation delta).

Residual Low findings at closure, deferred to a follow-up slice (none blocked
this baseline):

1. The new C3 test is one-sided — no unrestored-absence assertion (optional
   strengthening; C3 as written does not require it).
2. `tests/projection_cost.rs` and `tests/tail_memory.rs` have no §6 rows
   (traceability gap only).
3. near-clone test-scaffolding duplication flagged by slop-gate
   (`tests/lifecycle.rs:174` vs `:360`).
4. Evidence-citation staleness: `docs/evidence/2026-10-31-baseline-7c28f19-cargo-test.log`
   cites `7c28f19`; the `540188a` suite was verified separately.
5. Doc clarity: §6 row `kernel-v2-contract.md:455` names its test without a
   runnable path; in-memory `src/journal.rs` is easy to mistake for the store.

Limitations carried forward: the review could not be fully blind (the kernel
contract embeds prior review history); reviewers did not execute Rust; this is
a synthesis of scoped passes, not a single complete blind whole-artifact review;
`durable-store.md` §5 recovery and the full S-claim-to-mutant mapping were not
cross-checked by a dedicated pass (S49 was; the rest are mapped historically in
`MUTATION-EVIDENCE.log`). No claim of physical power-loss behaviour, semantic
correctness beyond the contracts, or scalability is made by this baseline.

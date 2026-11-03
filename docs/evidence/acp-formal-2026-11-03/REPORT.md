# ACP-Rust math-first formalization: evidence and agent handoff

**Date:** 2026-11-03  
**Subject:** `gmnstr/acp-rust`, branch `feat/kernel-reversible-lifecycle`, pinned source commit `a9814799ee5c302bf6725aade7b5577eec46e96b`  
**Scope:** research checkpoint only. No production Rust source, existing ACP contract, or shared OC2 configuration was changed by this campaign.

## Executive finding

An independent, deliberately small Lean 4.19.0 model of ACP-Rust accounting, block provenance, lifecycle transitions and projection was calibrated against real Rust probes. It establishes exact visibility laws, coverage monotonicity, and an inductive **structural exclusion** invariant. A constructive one-commit exclusion proposal (`excludeP`) unfolds every currently rendered block whose transitive provenance includes the target message, explicitly omits the target (`PolicyBudget`), and carries every other message.

The construction has one concrete Rust acceptance probe involving overlapping provenance and a dependency-free generated state-machine test. **Reported run:** 20,000 seeds × 150 steps = 3,000,000 generated steps, with no counterexample in the tested domain. This is strong implementation-correspondence evidence, **not** a proof of universal Rust acceptance. The raw terminal output of the large run is not included; the executable harness and source are retained below.

## Evidence inventory

- `AcpFormal/Model.lean`: descriptive transition model. `commit` models the effect of an accepted proposal, **not** `prepare`/`accept` validation. `prov` is the transitive source set frozen at block creation.
- `AcpFormal/Calibration.lean`: 19 `by decide` examples matching executed Rust behaviors for I6, omitted material, nested unfold, later explicit retain (shared/inert), historical-restore alternative, and partial-coverage explicit-source `Fold`.
- `AcpFormal/Theorems.lean`: theorem groups, `excludeP`, `establish_invariant`, and three further `decide` examples of overlapping provenance.
- `AcpFormal.lean`, `lakefile.toml`, `lake-manifest.json`, `lean-toolchain`: self-contained Lean project, pinned to 4.19.0 with no Mathlib dependency.
- `rust-probes/probes_calibration.rs`: six executable Rust calibration tests against the pinned source.
- `rust-probes/excludep_state_machine.rs`: generated reachable-operation harness, property checks and per-run counts; accepts `ACP_SM_SEEDS` and `ACP_SM_STEPS`.
- `SHA256SUMS`: content hashes for this checkpoint's source/test/config files (not including the report or hash list).

## Findings from the mathematical model

The statements below are **theorems of the abstract Lean definitions**, not unconditional theorems about all Rust execution paths.

1. **Projection membership:** `render_msg` and `render_sum` characterize membership of verbatim-visible messages and emitted summaries. They do **not** prove multiplicity, ordering, text equality, or full `Rendered`-sequence equality.
2. **Coverage monotonicity:** `cover_monotone` and `rendered_monotone` show that, for a pre-existing block, newly acquired covers are impossible under the model's `entry`/`remap` semantics. This even holds for arbitrary abstract proposals because the proof uses no validation predicate. Inert blocks remain nonrendering.
3. **Exact unfold effects:** `unfold_visible` states that a carry-all unfold exposes exactly the block's covered, non-retained messages. `unfold_rendered` removes only that block from the rendered-summary set. Retirement is irreversible in the represented lifecycle.
4. **Restricted range round-trip:** `range_roundtrip_iff` derives when childless `FoldRange` followed by unfold restores verbatim visibility, under the stated `CoversBelow` premise. It is not full projection equality and does not apply unchanged to arbitrary explicit-source `Fold`.
5. **Structural exclusion:** `Safe E S` treats `E` as an **independent** set of exclusion obligations; it is not inferred from the current `omit` flags. `Safe` forbids excluded messages verbatim and forbids rendered blocks whose *declared transitive provenance* intersects `E`. `sound_preserved` and `safe_preserved` provide inductive preservation under explicit hypotheses.
6. **Constructive repeated establishment:** `establish_invariant` proves that, from `Safe ∧ Sound ∧ Bounded`, the modeled `excludeP` establishes exclusion for an additional message while preserving all three properties. The result can be reapplied. It does not prove Rust `prepare`/`accept` always succeeds.

The reported Lean build passed with no `sorry`, no `native_decide`, no `Classical.choice`; author-reported `#print axioms` dependencies are only `propext` and `Quot.sound`. The original proof-execution environment is not included; this archive preserves source and a Lean toolchain pin for independent reruns. LAS reportedly classified the project `accepted_with_extra_trust` because inductives/recursors and unreferenced compiler-generated `_elambda_N` constants were flagged; that LAS output is a **classification limitation**, not an additional dependency proven for the listed theorems.

## Empirical calibration and generated test

**Rust calibration:** six tests reported PASS at `a981479`. The hardest establishment test makes one message part of the provenance of two concurrently rendered summaries, then unfolds both and omits that message in a single accepted transaction. The corresponding Lean construction selects both blocks and produces the same visible items.

**Generated-run evidence** (as reported by the executor; no raw run log is preserved):

| Measure | Count |
|---|---:|
| Seeds × steps | 20,000 × 150 |
| Exclusion proposals committed | 230,292 |
| Exclusion proposals returning `NoOp` | 190,103 |
| Establishments unfolding at least one block | 120,116 |
| Establishments unfolding multiple blocks | 9,603 |
| Rewrite-and-reconcile steps | 180,347 |
| Counterexamples found | 0 |

Following each generated establishment the harness asserts `Committed` or `NoOp`, successful rendering, structural exclusion safety for all previously excluded messages, and equality of **visible-message and rendered-block sets** with the model prediction. It also checks preservation after every generated transition. Deliberately broken constructions were detected: skipping unfolds in 253/300 seeds, and carrying rather than omitting the target in 300/300 seeds. These mutation checks are author-reported and the mutant variations are not preserved as separate files.

**Generated operations:** append, explicit retain/omit, explicit-source `Fold` (including partial coverage and pinned covers), `FoldRange` with nested children, unfold, restore, refold, rewrite/reconcile with re-projection. Only *reachable, currently renderable* states receive establishment attempts. The generator enforces the preservation theorem's hypotheses for other transitions; it does not generate groups or exercise durable-host recovery and identity fencing.

## Existing contract mismatches and semantic decisions

The investigation identified three overstatements in `docs/kernel-v2-contract.md` and surrounding descriptions; **these are findings to review, not silently applied contract edits**.

- **I4:** declared direct block sources need not equal messages actually replaced by a summary. An explicit-source `Fold` may name `m1,m2`, omit `m1`, and cover only `m2`; the block's provenance still contains both. Cover soundness (`cover = b ⇒ m ∈ P(b)`) holds, but the converse does not.
- **I6:** one message may render verbatim and also be represented by a summary (pinned cover); an omitted message may render nowhere. Accounting, provenance and actual projection positions are distinct. Summaries' emitted location and reported transitive anchor also need separate vocabulary.
- **D2:** unfold is not an unrestricted inverse of fold. Carry-all unfold retires the named block and exposes its covered non-retained messages; it does not restore prior omissions, reinstate consumed children's summaries, or reverse later explicit disposition changes. Exact round-trips require narrowly stated preconditions and a chosen observation relation.

**Current-kernel `omit`:** suppresses standalone verbatim rendering. It does **not** guarantee that omitted material cannot influence host-authored summary text when the message is in a block's declared sources. A stronger provenance-based exclusion guarantee is separately modeled as `Safe E S`, and it is not a guarantee automatically provided by the unmodified kernel. The model treats provenance as an inspectable conservative boundary, not proof about arbitrary text's semantic content.

## Reproduction instructions

From the repository root on the branch containing this checkpoint:

```sh
cd docs/evidence/acp-formal-2026-11-03
lake build
cd ../../..
cp docs/evidence/acp-formal-2026-11-03/rust-probes/probes_calibration.rs tests/
cp docs/evidence/acp-formal-2026-11-03/rust-probes/excludep_state_machine.rs tests/
cargo test --test probes_calibration -- --nocapture
ACP_SM_SEEDS=20000 ACP_SM_STEPS=150 cargo test --release --test excludep_state_machine -- --nocapture
# Clean temporary test copies if you don't intend to integrate them:
rm tests/probes_calibration.rs tests/excludep_state_machine.rs
```

`lake build` uses the pinned Lean 4.19.0 toolchain; the Rust harness requires no new Cargo dependencies. Avoid overwriting any locally modified test files when copying. For a shorter smoke run, omit the environment overrides (the harness defaults to 3,000 seeds × 80 steps).

## Outstanding questions for coding agents

1. **Confirm full Rust acceptance correspondence.** The Lean transition `commit` does not model `prepare`, refs, fences, base views, epochs, or final `check_recoverable`. The generated-run result is strong but bounded evidence. If a universal claim is desired, model or prove the remaining acceptance obligations, including grouped messages.
2. **Review contract changes separately.** Propose precise replacements for I4, I6, D2 and clarify normal `omit` versus optional strict exclusion. Keep normative design decisions distinct from descriptive findings. Don't patch kernel semantics merely to force an obsolete prose statement true.
3. **Determine whether strict exclusion is a product requirement.** The proof specifies a new obligation set `E` external to current accounting. A production API would need to own that obligation and enforce transition guards over new blocks' transitive provenance and excluded-message retention. The test harness maintains `E` externally; ACP-Rust currently does not.
4. **Broaden empirical scope if justified.** Grouped histories, failure paths after rewrite before re-projection, durable recovery, crash/fencing, and cross-process host limitations are outside the current property. Preserve the distinction between a test witness and a proof.
5. **Independent verification:** rerun Lean and both Rust harnesses against the pinned tree; inspect Lean theorem assumptions and Rust correspondence before using these findings to authorize production changes. Replay reconstruction from `State.applied` across commits and the abstract-intent commutation law were discussed but **not proved**.

## Guardrails for handoff

- No production implementation change is requested by this checkpoint.
- The source and tests are evidence for the **pinned** `a981479` implementation. Revalidate after rebases or behavioral changes.
- The abstract model intentionally omits major kernel subsystems. Do not promote its theorems to universal Rust correctness claims.
- Do not conflate the LAS result with a failing Lean proof or with a proof of zero additional trust.

# Test container experiment: per-block `block_span` scans and `check_acyclic` recursion depth

Date: 2026-10-31
Object: `acp-rust` at commit `7c28f19d812fcf3e7bd5d8a258d783bd395796b0` (the Phase 1 baseline commit already verified on the test container in `2026-10-31-baseline-7c28f19.md`).
Host: the test container (<test-container>), reached only through the lab host `<lab-host>` with `<in-container> …`.
Purpose: investigate two targeted-review observations about the baseline tree. This is an investigation, not a change: no repository source or test was edited, no optimisation was performed, and no defect is asserted here beyond what the measurements show.

## 1. Environment

| item | value |
| --- | --- |
| OS | Debian 12 (bookworm) in an LXC container |
| cargo | 1.99.1 (5f94df478 2026-08-27) |
| rustc | 1.99.1 (58cf8f9c3 2026-10-13) |
| target | x86_64-unknown-linux-gnu |
| CPUs | 4 |
| profile | `--release` (`cargo build --release`) |
| root fs | `/dev/loop1` 40G, 23G used, 15G free during the runs |

Environment variables used for every cargo invocation in the container:
`CARGO_HOME=<workdir>/.cargo RUSTUP_HOME=<workdir>/.rustup PATH=<workdir>/.cargo/bin:/usr/local/bin:/usr/bin:/bin`.

## 2. Experiment copies

Source material is `git archive` of the baseline commit, extracted into new directories. Nothing pre-existing was modified; the earlier baseline copy `<workdir>/verify-7c28f19-baseline-a` was left untouched.

| directory | contents |
| --- | --- |
| `<workdir>/exp-2026-10-31/a` | baseline crate + `src/bin/exp_blockspan_time.rs`, `src/bin/exp_chain.rs` (uninstrumented) |
| `<workdir>/exp-2026-10-31/b` | baseline crate + `src/bin/exp_blockspan_counts.rs`, `src/bin/exp_chain_counts.rs`, `src/bin/exp_render_counts.rs` + counters |
| `<workdir>/exp-2026-10-31/c` | copy of `b` with the `check_acyclic` seed loop reversed (counterfactual control) |

Transport: local file → `scp` to `<lab-host>:/tmp/…` → `<copy-to-container> /tmp/… <workdir>/…` → `<in-container> …`. The container has no vault mount, so no repository path is visible inside it.

Counters (`b`, and therefore `c`) are a thread-local `Cell` module `src/expcount.rs` added to the isolated copy only, with these single-line insertions, each anchored on text that occurs exactly once in `src/kernel.rs`:

- `src/kernel.rs:1558` `crate::expcount::ts_call();` — first line of `Kernel::transitive_sources`
- `src/kernel.rs:1566` `crate::expcount::span_call();` — first line of `Kernel::block_span`
- `src/kernel.rs:1569` `crate::expcount::span_visit();` — inside `block_span`'s binding loop, before the `sources.contains` test
- `src/kernel.rs:1816` `crate::expcount::depth_enter();` — after `marks.insert(id, Mark::Open);` in `check_acyclic::visit`
- `src/kernel.rs:1820` `crate::expcount::depth_exit();` — before `marks.insert(id, Mark::Done);`
- `src/lib.rs` gains `pub mod expcount;`

`span_visit` counts every `binding.items` element examined, i.e. the work the review observation is about, independently of wall time.

## 3. Observation 1 — `block_span` scanning the binding per block

### 3.1 Code path

`Kernel::block_span` (`src/kernel.rs:1563-1578`) computes `transitive_sources(id)` and then walks the **entire** `self.state.binding.items`, keeping only members of that source set. `Kernel::block_anchor` (`src/kernel.rs:1582-1584`) is `block_span(id).map(|(first, _)| first)`, so it inherits the full scan.

Call sites that make this per-block work:

- `src/kernel/fold.rs:233` — `range_point`, when a range endpoint names a block
- `src/kernel/fold.rs:241` — per declared child in `check_span_blocks`
- `src/kernel/fold.rs:251` — **per active block** in `check_span_blocks`, on every prepare
- `src/kernel/fold.rs:359` — per planned block in `render_plan`
- `src/kernel/fold.rs:381` — per summary in `render_summary` (and `render_summary` additionally rescans the whole binding at `src/kernel/fold.rs:382-389` to rebuild `covers`)
- `src/kernel.rs:837`, `src/kernel.rs:862`; `src/retrieval.rs:103`

The existing cost suite `tests/projection_cost.rs` (183 lines) builds exactly one block over N messages and counts allocations, never blocks × binding visits and never time; the many-block shape below is not covered by it.

### 3.2 Workload

`N` messages `message {i}`; step `i` commits one `Op::FoldRange` folding **only** message `i`:

```
children: vec![], tier: 1, summary: "fold of message {i}"
dispositions: cover(m.id, 0) for j == i, carry(m.id) for j < i, retain(m.id) for j > i
```

Every block stays active, so the active-block count equals the step number and `binding_len` equals `N`.

### 3.3 Exact operation counts (`<workdir>/exp-2026-10-31/b/target/release/exp_blockspan_counts`)

Command: `<workdir>/exp-2026-10-31/b/target/release/exp_blockspan_counts 600 > <workdir>/exp-2026-10-31/blockspan-counts-600.csv` (601 lines: header + 600 steps).

At step `i`: `prepare_span_calls = i-1`, `prepare_ts_calls = i-1`, `prepare_span_visits = (i-1) × binding_len`.

Last line of the N=600 run:

```
600,600,600,599,599,359400
```

(`step, blocks_after, binding_len, span_calls, ts_calls, span_visits`.) So a single prepare costs `active_blocks × binding_len` binding-item comparisons plus one `transitive_sources` per active block, and the whole N-step build is Θ(N³) in visits (`Σ (i-1)·N`).

### 3.4 Timing (`<workdir>/exp-2026-10-31/a/target/release/exp_blockspan_time 600`)

Columns `step,blocks_after,binding_len,prepare_us,accept_us`; retained at `<workdir>/exp-2026-10-31/blockspan-time-600.csv`:

```
step,blocks_after,binding_len,prepare_us,accept_us
1,1,600,166,456
599,599,600,965,21249
600,600,600,963,21469
```

Prepare grows linearly with the block count (599 × 600 = 359 400 visits ≈ 0.96 ms, i.e. ≈ 3 ns per visit); accept grows much faster, because `Kernel::accept` re-runs the whole recoverability check on every commit (`src/kernel.rs:924-927`), which in these runs dominates prepare by an order of magnitude at N=600.

### 3.5 Render (`<workdir>/exp-2026-10-31/b/target/release/exp_render_counts`)

Same N-block history, then one `Kernel::render(&history)`:

```
N=200: RENDER blocks=200 binding=200 rendered_items=200 span_calls=400 ts_calls=400 span_visits=80000 render_us=1329
N=600: RENDER blocks=600 binding=600 rendered_items=600 span_calls=1200 ts_calls=1200 span_visits=720000 render_us=11915
```

`span_calls = 2 × blocks` (one from `render_plan`, one per `render_summary`) and `span_visits = 2 × blocks × binding`: render of a B-block/N-message history is Θ(B·N) in binding visits, and the timing follows the visit count (80 000 → 720 000 visits = 1 329 → 11 915 µs).

### 3.6 Finding for observation 1

The per-block binding scan is real, deterministic and exactly quantifiable: Θ(active × binding) per prepare, Θ(blocks × binding) per render, and Θ(N³) over an N-step build. It is not shown to be the dominant cost in these runs — on the prepare path the accept-side revalidation dominates, and on the render path the same scan is repeated three times per render (plan anchors, summary anchors, `covers` rebuild). No optimisation is proposed here; nothing in these numbers alone justifies changing the code, and any change is outside this investigation.

## 4. Observation 2 — recursion in `check_acyclic::visit`

### 4.1 Code path

`State::validate_provenance` (`src/kernel.rs:1589-1598`) ends in `check_acyclic(&self.blocks)`; `State::check_recoverable` (`src/kernel.rs:1609-1612`) calls it and also runs at the end of **every** `Kernel::accept` (`src/kernel.rs:924-927`). `check_acyclic` (`src/kernel.rs:1799-1824`) seeds a DFS and `visit` recurses once per child link:

```rust
marks.insert(id, Mark::Open);
for c in &blocks[&id].children {
    visit(*c, blocks, marks)?;
}
marks.insert(id, Mark::Done);
```

The tier rule does not bound depth: `check_tier_above_children` (`src/kernel.rs:1471-1486`) rejects only `tier < child.tier`, and `tiers::for_children` saturates at `u8::MAX`, after which the kernel accepts equality. Measured: chains of depth ≥ 256 print `deepest_tier=255` and still commit.

### 4.2 Measured recursion depth in the real code

Instrumented copy `b`, `<workdir>/exp-2026-10-31/b/target/release/exp_chain_counts <D>`:

```
depth 512: BUILT depth=512 blocks=512 deepest_tier=255 elapsed_ms=4038 max_recursion=1
           VALIDATE_OK depth=512 elapsed_ms=0 max_recursion=1
depth 1024: BUILT depth=1024 blocks=1024 deepest_tier=255 elapsed_ms=29337 max_recursion=1
            VALIDATE_OK depth=1024 elapsed_ms=0 max_recursion=1
```

Mechanism, not an accident of the workload: `check_acyclic` iterates `blocks.keys()` in ascending `BlockId` order, and a child is always a block that already existed when the parent was created (children are `BlockId`s resolved against current state; ids are allocated only after the plan is accepted), so **child id < parent id**. When the parent is visited, its child is already `Mark::Done`, and `visit` returns at the first match arm. Depth stays 1 regardless of chain length, and `VALIDATE_OK`/`RECOVERABLE_OK` confirm the chains are accepted.

A `Defect::Cycle` requires at least one edge whose child id is not lower than
its parent id (including a self-edge), which the ordinary accept path cannot
construct under the stated allocation assumptions.

### 4.3 Counterfactual control (copy `c`)

To show the counter is live and to find the frame cost, `c` differs from `b` in exactly one line — the seed loop is reversed:

```rust
for id in blocks.keys().copied().rev().collect::<Vec<_>>() {
```

`<workdir>/exp-2026-10-31/c/src/kernel.rs:1825`; created by `<workdir>/exp-2026-10-31-make-c.sh` (`cp -a b c`, one `sed`, grep-back, `rm -rf c/target`).

```
depth 512 in c: BUILT … max_recursion=512
                VALIDATE_OK depth=512 elapsed_ms=0 max_recursion=512
```

So with a seed order that does not pre-complete children, the recursion really does reach the full chain depth — the instrumentation is measuring `visit`, and the depth-1 result above is caused by ordering.

### 4.4 Stack-limit grid in `c` (`<workdir>/exp-2026-10-31-probe-c.sh`)

Each run is a separate child process with its own `ulimit -s`; stdout and exit code captured.

| stack | depth 256 | depth 512 | depth 1024 |
| --- | --- | --- | --- |
| 32 KiB | EXIT=134 | EXIT=134 | EXIT=134 |
| 64 KiB | EXIT=0, `max_recursion=256` | EXIT=134 | EXIT=134 |
| 128 KiB | EXIT=0, `max_recursion=256` | EXIT=0, `max_recursion=512` | EXIT=134 (output stops after `built 500 of 1024 depth`) |

Failure text is `fatal runtime error: stack overflow, aborting`, exit code 134
(SIGABRT) — a fatal abort, not a catchable panic, so `catch_unwind` offers no
mitigation. These coarse thresholds include stack usage outside `visit`; they
do not establish an exact per-frame cost or predict a production overflow
depth. The ordinary accepted chains measured above did not exceed depth 1.

### 4.5 Finding for observation 2

For valid accepted histories the recursion depth of `check_acyclic::visit` is 1, measured at chain depths 512 and 1024 and explained by the monotone `BlockId` allocation plus ascending DFS seeding. Under the public accept API this is not a reachable failure: no accepted history — however deep in tiers or in child chains — puts a child at a higher id than its parent. The recursion is defensive only; a stack-overflow abort is not reachable through it for accepted state.

## 5. Limits

- One host (the test container), one toolchain (1.99.1), release profile only; no debug-profile or measured-number comparison.
- Counters and the counterfactual are instrumentation added to isolated copies (`b`, `c`); the repository tree and its tests were not modified anywhere.
- Timing includes normal host noise (occasional multi-millisecond accept outliers); the operation counts, not the timings, are the primary evidence.
- The workload uses one message per block, all blocks active, no groups, no retirement. Other shapes (chained blocks, retirement, groups) are not measured here.
- Recursion was measured through `validate_provenance` after ordinary accepts. A state that arrives with edges to non-lower ids — for example through journal replay or a hand-built `State` — was not tested; the depth-1 result does not establish safety for such a state.
- No mutation was run and no mutation-detection claim is made. No optimisation was implemented or proposed.
- The working repository at `<repo>` currently also contains edits by other agents (`tests/conformance.rs`, `tests/findings.rs`, `docs/phase1-baseline-review-7c28f19.md`); they are unrelated to this experiment and were not touched.

## 6. Reproduction

```
# host <lab-host>
<in-container> sh -c 'cd <workdir>/exp-2026-10-31/b && CARGO_HOME=<workdir>/.cargo RUSTUP_HOME=<workdir>/.rustup PATH=<workdir>/.cargo/bin:/usr/local/bin:/usr/bin:/bin cargo build --release --bin exp_blockspan_counts --bin exp_chain_counts --bin exp_render_counts'
<in-container> <workdir>/exp-2026-10-31/b/target/release/exp_blockspan_counts 600
<in-container> <workdir>/exp-2026-10-31/b/target/release/exp_chain_counts 1024
<in-container> <workdir>/exp-2026-10-31/b/target/release/exp_render_counts 600
<in-container> sh <workdir>/exp-2026-10-31-probe-c.sh
```

Retained on the test container: `<workdir>/exp-2026-10-31/a|b|c` (sources and release binaries), `<workdir>/exp-2026-10-31/blockspan-time-600.csv`, `<workdir>/exp-2026-10-31/blockspan-counts-600.csv`, `<workdir>/exp-2026-10-31-make-c.sh`, `<workdir>/exp-2026-10-31-probe-c.sh`. No separate stdout log files were kept beyond those CSV files; the outputs quoted above are the record.

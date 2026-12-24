# Test container run — advisory selection beyond the oldest prefix

Date: 2026-11-01. Host: the test container (reached through `<in-container>` on the lab host
lab host `<lab-host>`). Nothing was committed or pushed; the worktree is left dirty for
review.

This file records the state of `0f51792`. The freshness, source-structure and starvation
work that follows it is in `2026-11-01-selection-freshness.md`, which renames two of the
tests listed under "Discrimination" here and changes which of them refuses first.

## What was added

One library module and one test target. No kernel rule, no contract file and no committed
API changed; `src/policy.rs` is byte-identical to HEAD and `next_fold` is untouched.

- `src/selection.rs` — `select(kernel, history, render_view, &SelectionPolicy)` returns an
  advisory `Selection` over one span that need not start at the head of the projection.
  The span is derived from `history.items()` between the two slot refs, so a message the
  projection hides cannot make the span non-contiguous. The rules — whole groups at both
  edges, no summary inside the span, no already-covered message, `min_covered` messages,
  the last `keep_recent` slots untouched — refuse silently, exactly as `next_fold` returns
  `None`. `Selection` records the render view, epoch and history revision it was planned
  from; `Selection::proposal` renders it as a `ProposalDef` that the kernel still has to
  prepare and accept.
- `tests/policy.rs` — 15 tests: a non-prefix span behind an existing summary, an
  end-to-end middle-span commit, staleness refusal on a moved revision and a moved epoch,
  group cuts at both edges, pinned-material refusal with the pinned message still
  rendering, `NoOp` on an empty selection, determinism, and the coupling evidence that
  `RenderView` ids are not `base_view` material.
- `docs/advisory-selection.md`, plus README pointers (`Modules outside the kernel`,
  `Layout`, intro sentence).

`src/lib.rs` gained exactly one line, `pub mod selection;`.

## Environment

```
tar -czf /tmp/work/acp-select-2.tar.gz --exclude=./target --exclude=./.git \
    -C <repo> .
# sha256 490236663b43dc3e6c24770833308b27daf641edaa07f1612d5593eab1632730
scp -i <ssh-key> /tmp/work/acp-select-2.tar.gz <lab-host>:/tmp/
ssh <lab-host> <copy-to-container> /tmp/acp-select-2.tar.gz <workdir>/acp-select-2.tar.gz
ssh <lab-host> '<in-container> sh -c \
    "mkdir -p <workdir>/acp-select-2 && tar -xzf <workdir>/acp-select-2.tar.gz -C <workdir>/acp-select-2"'
```

Work root `<workdir>/acp-select-2` (tarball root; the crate is at `<workdir>/acp-select-2/Cargo.toml`).
Toolchain: rustc 1.99.1, `CARGO_HOME=<workdir>/.cargo`, `RUSTUP_HOME=<workdir>/.rustup`.

## Command

```
cd <workdir>/acp-select-2
env PATH=<workdir>/.cargo/bin:/usr/bin:/bin CARGO_HOME=<workdir>/.cargo RUSTUP_HOME=<workdir>/.rustup \
    cargo test --offline --locked > <workdir>/acp-select-2.log 2>&1
```

## Tested artefacts (vault == guest sha256)

| file | sha256 |
| --- | --- |
| `src/selection.rs` | `e015cd95f08eeec1384eb20f9d794d4025e9fb3608fa4904500904a8a0c40c1e` |
| `tests/policy.rs` | `547c1f35bbc164b0347f0920ba2d1f26916dc6a88086f416981fcbb648d1bb8c` |
| `src/lib.rs` | `c704a86b5bd179b4685ef9ef5f95206ca5c3a6bf0a07cde75973cf0a271caeb5` |
| `README.md` | `e0a1a4cd911463974d542bfe61f37a0ee90bf0e15b8d2346a4eaffefe4aec8b2` |
| `docs/advisory-selection.md` | `a62ef681bee515554fa0b440f993dee81410dd16222d59807defe852e01f8e3a` |

Hashes were taken on both sides after the run; every row matched.

## Results

| target | passed | failed |
| --- | --- | --- |
| `src/lib.rs` (unit) | 92 | 0 |
| `src/bin/acp-fold-demo.rs` | 0 | 0 |
| `src/bin/acp-lifecycle-demo.rs` | 0 | 0 |
| `tests/conformance.rs` | 67 | 0 |
| `tests/durable.rs` | 51 | 0 |
| `tests/durable_crash.rs` | 2 | 0 |
| `tests/findings.rs` | 12 | 0 |
| `tests/lifecycle.rs` | 30 | 0 |
| `tests/policy.rs` | 15 | 0 |
| `tests/projection_cost.rs` | 4 | 0 |
| `tests/slice.rs` | 29 | 0 |
| `tests/tail_memory.rs` | 1 | 0 |
| doc-tests | 1 | 0 |
| **total** | **304** | **0** |

Zero warnings from `cargo test`. The prior full-suite figure was 289; the difference is
the 15 new tests in `tests/policy.rs` and nothing else — every pre-existing target is
unchanged, which is the evidence that the selection module did not disturb the kernel.

## Lint and format

- `cargo clippy --all-targets --offline --locked` finishes with pre-existing warnings in
  `tests/durable.rs:2015`, `tests/conformance.rs:822` and `tests/lifecycle.rs`; no
  diagnostic names `src/selection.rs`, `tests/policy.rs`, or the one-line `src/lib.rs`
  change.
- `cargo fmt --check` is dirty across 33 files upstream of this slice (it is not a gate in
  this repository; `examples/store_scale.rs` was already reported dirty in
  `2026-11-01-discovery-status.md`). `src/selection.rs` and `tests/policy.rs` are
  written in the surrounding style; no reformat of the repository was performed.

## Discrimination

The negative cases run through the kernel's own rejections rather than asserting this
module's opinion:

- `a_group_cut_by_the_recent_tail_is_not_proposed` /
  `the_kernel_names_a_group_cut_at_the_head` — the policy refuses, and the kernel names
  `RangeError::BoundarySplitsGroup` for the same cut built by hand.
- `a_pinned_message_is_refused_and_still_renders` — a covered-but-retained message stops
  the span; the render still shows it; a span stepping past it commits as a new block.
- `the_committed_plan_cannot_be_accepted_twice` — replaying a committed plan onto the new
  projection is rejected by `RangeError::UnnamedBlockInSpan`, not silently accepted.
- `a_render_view_is_not_a_base_view` — `Defect::UnknownBaseView`, pinning the coupling
  that a `Selection` binds to a projection but a proposal needs a `View`.

`mutants.sh` was not run: it refuses a worktree whose `src/` differs from HEAD, and this
slice is deliberately uncommitted.

## Disk

the test container `/` (`/dev/loop1`, 40G) had 14G available before staging; `<workdir>/acp-select-1` and
`<workdir>/acp-select-2` were both left in place (each a ~2 MB source tree plus the shared
`target/` in its own root).

## What this run does not establish

- No claim about summary quality, compression ratio, or provider token counts; the
  estimator is `src/budget.rs` (chars/4) and remains a threshold signal.
- No claim that the kernel verifies the projection binding a `Selection` records. It does
  not: it revalidates the plan against the history and revisions it stamps at `prepare`.
- No multi-span, rollup, hierarchical, pinning-preserving or budget-aware behaviour; those
  stay deferred, and `docs/advisory-selection.md` says so.
- No concurrency claim: the store's single-writer rule is unchanged and untested here.
- Nothing was committed or pushed; the worktree is left dirty for review.

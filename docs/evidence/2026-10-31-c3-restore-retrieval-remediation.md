# Phase 1 remediation on the test container — C3 restored-material retrieval (F-A) and doc drift

Baseline: commit `d2de1e8` ("Add A3 reference-precedence tests and Phase 1 baseline evidence") on branch
`feat/kernel-reversible-lifecycle`, whose parent chain reaches the reviewed artifact `7c28f19`
(`docs/phase1-baseline-review-7c28f19.md`). The working tree at the start of this round was clean.

Scope of this round, in one sentence: pin contract C3's last clause ("Restored source material remains
retrievable through the host's history interface", `docs/contract.md:71`) with one discriminating
integration test, add its claim-table row, and repair five confirmed documentation drifts. No production
source was edited: `src/kernel.rs` is byte-identical to `d2de1e8`
(`783c91fc1f2e42cb3f38517e0c9155f212f6bf97468630cf2cf222b395266a3c`), as are all other files under `src/`.

## 1. The new test (F-A)

`tests/lifecycle.rs:174` — `a_restored_block_still_returns_every_message_it_stands_for()`, placed with the
other restore tests (after `restore_marks_a_block_without_moving_identity_covers_or_text`), with
`use acp_txn::retrieval::{self, Depth};` added at `tests/lifecycle.rs:17`.

Fixture: five messages; an inner range block over messages 2–3 (`commit_range(…, 1, 1, 2, "the inner pair")`);
then a parent fold over messages 1, 4 and 5 **with the inner block declared as a child**, so the parent
consumes it and stands for all five messages; then `restore` of the parent.

Assertions, each with its discriminating purpose:

| assertion | what it discriminates |
| --- | --- |
| `block_of(&host, parent).restored` | the restore actually landed, so the rest is read from accepted state after a real restore |
| `retrieval::block(&host.kernel, &h, parent, Depth::Full)` is `Some` | C3's last clause: restored material is retrievable |
| `retrieved.block == parent`, `retrieved.tier == 1` | the read names the restored block, not some other block |
| `retrieved.lines == every Message.content in order` | **full depth** returns the consumed child's messages; `Depth::OneTierUp` returns a single line naming the child's summary and fails here |
| `!retrieved.text().contains("the inner pair")` | a summary line is not the material the child stands for — the F-B repair (`expose()` reads `Depth::Full`) cannot regress silently |
| `retrieved.covers == every MsgId` | the read covers the parent's whole declarative coverage |
| `retrieved.text() == material.join("\n")` | the assembled text is exactly the source material |
| `retrieval::block(…, BlockId(99), Depth::Full) == None` | negative control: a block that was never committed has no material |
| `retrieval::block(…, inner, Depth::Full) == None` | negative control: a consumed block is provenance, not projection |

Before this round no test referenced `retrieval::` at all (`grep -rn "retrieval::" tests/` was empty; only
`src/bin/acp-lifecycle-demo.rs:116` and `demo/codex-live/project/src/main.rs:585` call it), which is why C3's
last clause and kernel-v2 §7.4 F-B had no discriminating test.

Claim-table row: `docs/kernel-v2-contract.md:451`.
§7.4 F-B row reworded to pin the exposure at `docs/kernel-v2-contract.md:591`.

## 2. Documentation drift repaired

| file:line | before | after |
| --- | --- | --- |
| `docs/contract.md:243` | "`retrieval::block`, one tier up" | "`retrieval::block`, `Depth::Full`" — matches kernel-v2 D2 (:70-71) and §7.4 F-B |
| `README.md:636-640` | trusted-assembler list omitted `Kernel::state()`, `Host::bootstrap`, `Host::bootstrap_with`, `Record`'s public fields | list completed to match kernel-v2 §5.12 exactly (`Kernel::from_state` over `State`, `Kernel::state()`, `Kernel::with_identity` / `Kernel::new`, `Host::bootstrap`, `Host::bootstrap_with`, `Log`'s mutators with its public `records` field and `Record`'s public fields) |
| `docs/kernel-v2-contract.md:591` | F-B "pinned by retrieval's own tests" | pinned by `tests/lifecycle.rs::a_restored_block_still_returns_every_message_it_stands_for` |
| `docs/durable-store.md:17` | "the existing 142-test suite" | "the existing 231-test suite" (count below) |
| `docs/kernel-v2-contract.md:468-470` | 65 conformance + 28 lifecycle + 11 findings = 227 tests, "228 runs" | 67 conformance + 29 lifecycle + 12 findings = 231 tests, "232 runs" (count below) |
| `docs/roadmap.md:3` | "**Baseline:** `1a17005`" | points at `docs/phase1-baseline-review-7c28f19.md` (artifact `7c28f19`) instead of a stale bare hash |

The 227/228 figures were already stale at `d2de1e8`: that commit added two conformance tests and one
findings test (65→67, 11→12), so the suite was 230 tests + 1 doctest = 231 runs before this round. The new
lifecycle test makes it 231 tests + 1 doctest = 232 runs, which is the number now written down.

## 3. Verification environment

All Rust compilation and test execution happened on **the test container** (Debian 12, `rustc`/`cargo`
1.99.1 at `<workdir>/.cargo/bin`), reached through `ssh <lab-host>` + `<in-container>`. Nothing was
compiled or run on the vault host. Pre-existing `<workdir>/*.sh` on the test container were not touched; this round's scripts
were written as `<workdir>/run-bounded-d.sh`, `<workdir>/run-full-clean-d.sh`, `<workdir>/run-verify-e.sh` and no
`chmod` was run.

Environment prefix used for every cargo invocation inside the container:

```
env -u CARGO_TARGET_DIR CARGO_HOME=<workdir>/.cargo RUSTUP_HOME=<workdir>/.rustup \
    PATH=<workdir>/.cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
```

### 3.1 Byte-verified staging (final tree)

The tree that was verified is the tree committed by this round's commit (see §5): the tracked working tree
of `feat/kernel-reversible-lifecycle` at baseline `d2de1e8` plus the six edited files, packaged from
working-tree bytes with `git ls-files`.

| artifact | sha256 | size / lines |
| --- | --- | --- |
| `acp-rust-remediation-e.tar.gz` | `46fc2d84b155161280c36d7f12277e0ca56d3e6987776424ebea1d528b31436b` | 360 paths |
| `tree-manifest-e.tsv` (per-file `sha256sum`) | `a597bd7a7bee8ed95a2cb8fa702749fc93c2cad93c0d7a84bd983c3fc5ecd458` | 360 lines |
| `run-verify-e.sh` | `5ffd4f06a37692063a51600ce95cc65559043d1beb36d5303f26291613da6726` | — |

Isolation: `<workdir>/verify-slop-remediation-b` was checked absent before creation (`test -e` → exit 1), then
created and extracted from the tarball. Inside it, `sha256sum -c <workdir>/tree-manifest-e.tsv --quiet` returned
exit 0 over all 360 files with no mismatches, and `find . -type f | wc -l` reported 360. `src/kernel.rs`
hashed `783c91fc1f2e42cb3f38517e0c9155f212f6bf97468630cf2cf222b395266a3c` — identical to `d2de1e8`, so no
production source entered the tested tree.

An earlier staging (`<workdir>/verify-slop-remediation-a`, tarball
`3b806b017be033f9ad55fd9679f2d0f9452a73aa97f7cf71b50426e77782b778`, manifest
`a68898e20ea506fe841a5729fc925cd8678618fe0836f7f2b5829f088c1f8598`) held the same code with the pre-count
documentation text and produced the same counts; the numbers below come from the final tree.

### 3.2 Results

Bounded, on the final tree:

```
cargo test --test lifecycle a_restored_block_still_returns_every_message_it_stands_for
test a_restored_block_still_returns_every_message_it_stands_for ... ok
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 28 filtered out
```

Full suite, clean rebuild on the final tree (`cargo clean` then `cargo test`), exit 0:

| target | result |
| --- | --- |
| unittests `src/lib.rs` | 37 passed |
| `src/bin/acp-fold-demo.rs` | 0 |
| `src/bin/acp-lifecycle-demo.rs` | 0 |
| `tests/conformance.rs` | 67 passed |
| `tests/durable.rs` | 50 passed |
| `tests/durable_crash.rs` | 2 passed |
| `tests/findings.rs` | 12 passed |
| `tests/lifecycle.rs` | 29 passed |
| `tests/projection_cost.rs` | 4 passed |
| `tests/slice.rs` | 29 passed |
| `tests/tail_memory.rs` | 1 passed |
| Doc-tests `acp_txn` | 1 passed |

231 tests + 1 doctest = 232 runs, 0 failed. Logs: `<workdir>/rem-bounded-e.log`, `<workdir>/rem-full-e.log`.

## 4. Limitations

- The new test pins C3's retrieval clause at the kernel/host boundary (`retrieval::block` over accepted
  state). It does not exercise an adapter's `expose()`; §7.4 F-B remains pinned at the kernel by this test
  plus the adapter's own checks, not end-to-end, and the F-B row says so.
- Only `Depth::Full` is asserted. `Depth::OneTierUp` is still exercised by `src/bin/acp-lifecycle-demo.rs`
  only; no test pins its one-line rendering.
- The consumed-child negative control relies on `retrieval::block` returning `None` for a retired block. It
  does not separately test a block retired by refold (as opposed to consumption).
- The counts in §3.2 are the test container run of this tree. Any later test addition invalidates them again; the
  claim-table suite line and `docs/durable-store.md:17` would need the same treatment.
- This evidence file is itself untracked while the tree above was staged (`git ls-files` does not list it), so
  it is the only file in the commit that was not part of the byte-verified 360-file tree. It adds no code.
- Another worker's evidence file (`docs/evidence/2026-10-31-slop-gate-baseline-d2de1e8.md`) appeared in
  the working tree during this round and was left untouched and uncommitted by this round.

## 5. What was not done

No production source change, no API change, no behaviour change, no performance work, no host integration.
`docs/phase1-baseline-review-7c28f19.md` and every pre-existing file under `docs/evidence/` were left
unchanged. Nothing was pushed or merged.

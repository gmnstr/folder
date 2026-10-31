# A3 reference-check precedence: discriminating tests (baseline 7c28f19)

Date: 2026-10-31
Workspace: `/mnt/vault/workspaces/acp-rust`
Baseline commit: `7c28f19` ("Clarify roadmap safety and milestone criteria")
Working-tree delta measured here: **uncommitted**, `git diff --stat` = `tests/conformance.rs | 159 +++++++++++++++`, 1 file changed, 159 insertions(+). No production source, contract or evidence file changed; nothing committed.
`tests/conformance.rs` sha256 after edit: `265e4f9c563cd373aa9a2cd709114edd258824f34d8081e074ec875ebcc4f9eb` (2116 lines, was 1957).

## Why

`docs/phase1-baseline-review-7c28f19.md:95` records the open concern: *"missing discriminating test of reference error precedence when multiple fields are wrong"*. The existing suite pinned single-error outcomes only (e.g. `tests/conformance.rs:441-446`), so an implementation that reordered `check_scope`'s two branches, or ran the epoch check before the scope check, would still pass.

Contract (`docs/recovery-contract-spec.md`, A3): the identity check MUST precede every other reference check except ForeignStore, order `store → incarnation → epoch → view → content/order`. Implemented at `src/kernel.rs:776` (`validate_ref`), `src/kernel.rs:810-819` (`check_scope`), `src/kernel.rs:824-849` (`validate_block_ref`).

## What was added

Appended section "Reference error precedence (recovery contract A3)" at `tests/conformance.rs:1959-2116`, two tests:

- `tests/conformance.rs:1970` `fn a_message_reference_reports_the_first_wrong_field()`
- `tests/conformance.rs:2048` `fn a_block_reference_reports_the_first_wrong_field()`

Both build the fixture through the public API only: `hist(4)` → `Kernel::new(&h)` → `issue_view` → `prepare` a `Op::Fold` over `MsgId(1), MsgId(2)` with `cover_with` → `accept`. References under test are the **genuinely issued** ones, never hand-built:

- message: `k.view(v).unwrap().msg_ref(MsgId(1))` (`tests/conformance.rs:1980`)
- block: `k.block_ref(blocks[0])` (`tests/conformance.rs:2059`), the block the commit returned

Per test, the matrix is:

| reference | expected error |
| --- | --- |
| issued, unmodified | `Ok(())` / `Ok(block)` — accepted |
| `store = StoreId(9)` | `WrongStore { expected: store, found: StoreId(9) }` |
| `incarnation = Incarnation(9)` | `WrongIncarnation { expected: incarnation, found: Incarnation(9) }` |
| `epoch = Epoch(2)` | `WrongEpoch { expected: epoch, found: Epoch(2) }` |
| store + incarnation wrong | `WrongStore` ("ForeignKey precedes IdentityReuse") |
| incarnation + epoch wrong | `WrongIncarnation` ("the incarnation check precedes the epoch check") |
| store + incarnation + epoch wrong | `WrongStore` |

`expected` fields are taken from live state (`k.identity()` and `h.epoch()` / `k.state().epoch`), so the assertions pin the reported values, not only the variant.

Non-mutation of accepted state is asserted twice per test against a full `State` clone (`before = snapshot(&k)`, `snapshot` = `k.state().clone()`): once immediately after the valid reference validates, and again after the rejected references — then the original issued reference is re-validated to prove the fixture is still the valid one (`tests/conformance.rs:2044`, `tests/conformance.rs:2115`).

## Where it ran

No Rust compilation or test ran locally. Package: tracked working tree (`git ls-files`, 353 paths) tarred; the four untracked other-worker documents (`docs/evidence/2026-10-31-ct104-baseline-7c28f19*`, `docs/phase1-baseline-review-7c28f19.md`) excluded.

- tarball `/tmp/work/acp-rust-a3-precedence/acp-rust-7c28f19-a3-precedence.tar.gz`, sha256 `5492706a…e8ec18`, 992103 bytes
- manifest `/tmp/work/acp-rust-a3-precedence/tree-manifest.tsv`, sha256 `7e0b7280…db90a`, 353 lines
- target: **new** CT104 (`h1-runner`, Debian 12, `cargo 1.99.1` / `rustc 1.99.1`) checkout `/root/verify-7c28f19-a3-precedence-a`, reached via `ssh -i /mnt/vault/.private/ssh-keys/active/id_ed25519_proxmox root@10.250.250.6` then `pct exec 104`
- absence first: `pct exec 104 -- test -e /root/verify-7c28f19-a3-precedence-a` → exit 1 (absent)
- byte verification after extraction: `sha256sum -c /root/tree-manifest-a3.tsv --quiet` → exit 0; `find . -type f | wc -l` → 353, so every file including the edited `tests/conformance.rs` is byte-identical to the local tree

Every run used
`env -u CARGO_TARGET_DIR CARGO_HOME=/root/.cargo RUSTUP_HOME=/root/.rustup PATH=/root/.cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin`.

## Results

### 1. Bounded run of the added tests (restored tree, first build)

`cargo test --test conformance reference_reports_the_first_wrong_field` → exit 0

```
running 2 tests
test a_block_reference_reports_the_first_wrong_field ... ok
test a_message_reference_reports_the_first_wrong_field ... ok
test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 65 filtered out; finished in 0.00s
```

### 2. Full suite including doctests (clean rebuild of the restored tree)

`cargo clean` then `cargo test` → exit 0. `src/kernel.rs` sha256 at the time: `783c91fc…266a3c` (= manifest line).

| target | result |
| --- | --- |
| `unittests src/lib.rs` | 37 passed |
| `tests/conformance.rs` | 67 passed |
| `tests/durable.rs` | 50 passed |
| `tests/durable_crash.rs` | 2 passed |
| `tests/findings.rs` | 11 passed |
| `tests/lifecycle.rs` | 28 passed |
| `tests/projection_cost.rs` | 4 passed |
| `tests/slice.rs` | 29 passed |
| `tests/tail_memory.rs` | 1 passed |
| `Doc-tests acp_txn` | 1 passed |

230 tests, 0 failed. Binary demo targets contain no tests.

### 3. Mutation experiment (isolated checkout only)

Two mutations, applied to `src/kernel.rs` **inside `/root/verify-7c28f19-a3-precedence-a` only**, each run against the two added tests and then reverted from a backup (`cp -p /root/kernel.rs.a3-orig src/kernel.rs`); restoration verified by `sha256sum src/kernel.rs` matching the manifest line `783c91fc…266a3c`, twice.

**Mutation A** — swap the two branches of `check_scope`, i.e. test `WrongIncarnation` before `WrongStore` (`diff -u` of the applied change shows only that reordering):

```
mutated_test_exit=101
test a_block_reference_reports_the_first_wrong_field ... FAILED
test a_message_reference_reports_the_first_wrong_field ... FAILED
test result: FAILED. 0 passed; 2 failed; 0 ignored; 0 measured; 65 filtered out
panicked at tests/conformance.rs:2015:5: assertion `left == right` failed: ForeignKey precedes IdentityReuse
panicked at tests/conformance.rs:2090:5: assertion `left == right` failed: ForeignKey precedes IdentityReuse
```

**Mutation B** — move the epoch check ahead of `check_scope` in `validate_ref` and in `validate_block_ref` (both functions, per the `diff -u`):

```
mutated_test_exit=101
test a_message_reference_reports_the_first_wrong_field ... FAILED
test a_block_reference_reports_the_first_wrong_field ... FAILED
test result: FAILED. 0 passed; 2 failed; 0 ignored; 0 measured; 65 filtered out
panicked at tests/conformance.rs:2026:5: assertion `left == right` failed: the incarnation check precedes the epoch check
  left: Err(WrongEpoch { expected: Epoch(1), found: Epoch(2) })
panicked at tests/conformance.rs:2099:5: assertion `left == right` failed: the incarnation check precedes the epoch check
  left: Err(WrongEpoch { expected: Epoch(1), found: Epoch(2) })
```

So the tests do detect the two orderings A3 forbids, in both surfaces, and each mutation fails exactly on the combined-error assertion while the single-error controls still hold (the run reports 2 failed of 2 executed, not more).

Limit of this claim: it demonstrates discrimination for these two specific reorderings (store/incarnation within `check_scope`, and epoch before scope). It is not an exhaustive mutation study of the whole error taxonomy.

### Methodological note (worth carrying forward)

A first full `cargo test` after the second restore reported the two new tests as FAILED. Cause: `cp -p` preserves the backup's mtime, which was older than the artifacts built from the mutated source, so cargo considered the target up to date and re-ran the **mutated** binary. `sha256sum src/kernel.rs` was already the pristine `783c91fc…` at that moment. The green full run above is `cargo clean` + `cargo test`, i.e. compiled from the verified-restored source. Any future restore-by-copy in a build checkout must `touch` the restored file or clean the target directory.

## What this does not establish

- No production source, contract text, or roadmap document was changed, so no claim is made that A3 needs implementation work; the current code already satisfies it for these cases.
- No `docs/evidence/` or `docs/phase1-baseline-review-7c28f19.md` file owned by the baseline-review worker was read for content beyond what is quoted above or modified at all.
- Not covered: precedence against `ForeignStore`-shaped failures at recovery time, `RetiredBlock`/`AnchorMoved`/`SummarySuperseded` ordering, and view-level ordering (`tests/conformance.rs:441-460` already pins those individually).
- Not done: commit, staging, branch, PR; CT104 artifacts (`/root/verify-7c28f19-a3-precedence-a`, `/root/a3-*.log`, `/root/kernel.rs.a3-orig`) were left in place.

## Artifacts

Local:
- `/mnt/vault/workspaces/acp-rust/tests/conformance.rs` (edit, uncommitted)
- `/tmp/work/acp-rust-a3-precedence/` — `paths.txt`, `tree-manifest.tsv`, `acp-rust-7c28f19-a3-precedence.tar.gz`, `run-bounded.sh`, `run-full.sh`, `run-full-clean.sh`, `mutate_a.pl`, `mutate_b.pl`, `m-apply.sh`, `m-test.sh`, `m-restore.sh`

CT104:
- `/root/verify-7c28f19-a3-precedence-a` (isolated, byte-verified checkout)
- `/root/tree-manifest-a3.tsv`, `/root/a3-bounded.log`, `/root/a3-full.log` (stale-artifact run), `/root/a3-full-clean.log`, `/root/a3-mutation-a.log`, `/root/a3-mutation-b.log`, `/root/kernel.rs.a3-orig`

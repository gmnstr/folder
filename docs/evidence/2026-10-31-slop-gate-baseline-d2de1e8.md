# Test container slop-gate baseline check — ACP-Rust d2de1e8 (supplementary evidence)

Date: 2026-10-31 (UTC). Host: the test container reached via lab host `<lab-host>` with `<in-container> …`.

Status: supplementary evidence for the Phase 1 baseline. It records what the slop-gate 0.7.4 binary built on the test container reports for the frozen ACP-Rust baseline commit `d2de1e8` against its own unchanged working tree. It is **not** a review verdict, not a semantic judgement, and not a substitute for a reviewer reading the code.

## 1. Inputs

| repo | HEAD | tree | branch | tracked files | working tree |
| --- | --- | --- | --- | --- | --- |
| `<repo>` | `d2de1e84ec64cc21e1be84313c30d9e3707c3654` | `92c830f7fbc0b22b71aad0116e108778e452f329` | `feat/kernel-reversible-lifecycle` | 360 (305 under `demo/`) | clean |
| `<private-notes>` | `66ab9f9fa60e25004fbf0c2bbb8def15fa99b1e9` | — (see note) | `feat/ts-rule-improvements` | 382 files on disk | **dirty** |

slop-gate's working tree carried uncommitted modifications at staging time: `calibration/typescript/rule-improvements-2026-10-30/{README.md,replay-evaluation.json,replay-evaluation.md}`, `docs/TS-RULE-IMPROVEMENTS.md`, `docs/user/configuration.md`, `src/analysis/{artifact,extract,mask,model,python,typescript}.rs`, `src/config.rs`, `src/gate.rs`. The binary was therefore built from that working tree, not from commit `66ab9f9` alone; the authoritative provenance of the built source is the worktree tarball hash in §2, and the vault working tree was not modified in any way.

## 2. Staging

ACP-Rust must be staged as a real Git repository because `slop-gate index` and `slop-gate check` resolve revisions through `.git`. It was cloned locally (no hardlinks) at the frozen commit and packed together with `.git`:

```
git clone --quiet --no-hardlinks <repo> \
    /tmp/work/acp-rust-slopgate-2026-10-31/acp-rust-d2de1e8
git -C /tmp/work/acp-rust-slopgate-2026-10-31/acp-rust-d2de1e8 \
    switch --detach --quiet d2de1e84ec64cc21e1be84313c30d9e3707c3654
tar -C /tmp/work/acp-rust-slopgate-2026-10-31/acp-rust-d2de1e8 \
    -czf /tmp/work/acp-rust-slopgate-2026-10-31/acp-rust-d2de1e8.tar.gz .
tar -C <private-notes> --exclude=.git --exclude=target \
    -czf /tmp/work/acp-rust-slopgate-2026-10-31/slop-gate-worktree.tar.gz .
```

| artifact | bytes | sha256 |
| --- | --- | --- |
| `acp-rust-d2de1e8.tar.gz` | 6 230 094 | `d398bd44e771960b542c85a952f9225df15be991dda1d5254157efe432ff8104` |
| `slop-gate-worktree.tar.gz` | 649 140 | `2cb324b536c79efdd449af31183ec55ce4d4064990d7686247c7b11f7ff8e20c` |
| `slop-gate-local.manifest` (382 lines, `sha256 <relpath>` for every file outside `.git`/`target`) | — | `ae69d97f8f02d1695c8add51ede20892318d0b905551310f622b7b49fcb4af1a` |

Transport: `scp` to `<lab-host>:/tmp/`, host-side `sha256sum` matched all three exactly; `<copy-to-container>` into `<workdir>/verify-acp-rust-d2de1e8-a.tar.gz` and `<workdir>/verify-slopgate-0.7.4-a.tar.gz`; `<workdir>/extract-slopgate.sh` created the two fresh directories, extracted, and removed the in-container tarballs (`EXTRACT_OK`).

Extraction preserved the vault's numeric owner, which made Git refuse the checkout with `fatal: detected dubious ownership in repository at '<workdir>/verify-acp-rust-d2de1e8-a'`. Fixed by `<in-container> chown -R root:root` on the two newly created directories only — chosen over `git config --global --add safe.directory` so that no global Git state was altered.

### Staging verification

- ACP-Rust, per tracked path `sha256sum <file>` vs `sha256sum` of `git cat-file blob "HEAD:<path>"`:
  `HEAD=d2de1e84ec64cc21e1be84313c30d9e3707c3654`, `TREE=92c830f7fbc0b22b71aad0116e108778e452f329`, `BRANCH=HEAD` (detached), `STATUS_LINES=0`, `TRACKED=360`, `TOTAL=360 MISMATCH=0 MISSING=0`, `DOTFILES=3`.
- slop-gate, container-side manifest of the extracted worktree compared to the local manifest: `CT_FILES=382`, `LOCAL_FILES=382`, `MANIFEST_MATCH`.

## 3. Environment

| item | value |
| --- | --- |
| host | the test container (Debian GNU/Linux 12 (bookworm) |
| kernel / arch | `7.0.14-14-pve` / `x86_64` |
| vCPU | 4 |
| rustc | `rustc 1.99.1 (58cf8f9c3 2026-10-13)` |
| cargo | `cargo 1.99.1 (5f94df478 2026-08-27)` |
| git | `git version 2.39.5` |
| env per command | `CARGO_HOME=<workdir>/.cargo RUSTUP_HOME=<workdir>/.rustup PATH=<workdir>/.cargo/bin:/usr/local/bin:/usr/bin:/bin` |
| timestamp | `2026-10-31T22:13:31Z` |

Crate registry cache `<workdir>/.cargo/registry` was already warm; a network probe to `https://static.crates.io/` returns `403` from this host (normal for the bare container, not an error), and the build needed no fresh fetch beyond the cache. `/` had 11 GB free before staging.

## 4. Build

```
cd <workdir>/verify-slopgate-0.7.4-a
CARGO_HOME=<workdir>/.cargo RUSTUP_HOME=<workdir>/.rustup \
  PATH=<workdir>/.cargo/bin:/usr/local/bin:/usr/bin:/bin \
  cargo build --release
```

Tail of the build: `Compiling slop-gate v0.7.4 (<workdir>/verify-slopgate-0.7.4-a)` … `Finished \`release\` profile [optimized] target(s) in 34.02s`. No warnings were emitted.

| artifact | bytes | sha256 |
| --- | --- | --- |
| `target/release/slop-gate` | 8 831 976 | `6948de98072c324782377127c657b40403d0889cca3cf169c0f7c54497c1054d` |

`slop-gate --version` → `slop-gate 0.7.4`.

## 5. Baseline index

Run in the ACP-Rust checkout at `d2de1e8`, with the binary above:

```
cd <workdir>/verify-acp-rust-d2de1e8-a
<workdir>/verify-slopgate-0.7.4-a/target/release/slop-gate index \
    --ref d2de1e8 --output <workdir>/verify-slopgate-evidence/acp-rust-d2de1e8.json
```

`INDEX_EXIT=0`, `INDEX_MS=624`, empty stdout and empty stderr. `git status --porcelain -uall` still reported 0 lines afterwards, so the index run wrote nothing into the checkout.

| artifact | bytes | sha256 |
| --- | --- | --- |
| `<workdir>/verify-slopgate-evidence/acp-rust-d2de1e8.json` | 6 368 545 | `7deefa38b349d855b2f1c37ce522e6925cb9554daf55d49f7e9d0aea232e05b0` |

Artifact contents (structural summary): `artifact_version` 8, `tool_version` `0.7.4`, `analyzer_fingerprint` `4f9c0f70a135e4cf5173f0af07e17453ff72c024203c782e80b70acf873e2891`, `repository_commit` `d2de1e84ec64cc21e1be84313c30d9e3707c3654`; **38 analysed files** (31 Rust, 7 TypeScript) with **953 functions**, each carrying `content_hash`, `identity`, `start_line`, `end_line`, `normalized_hash`, `ast_hash`, `ast_node_count`, `token_count`, `sloc`, `cc`, `mass` and `shingle_hashes`. The trailing summary block reports `maximum_function_cc` 21 and `maximum_function_mass` 147.3363498937041, with the top contributors `src/kernel.rs` `Kernel::reconcile` (line 1116, cc 18, mass 147.3363498937041), `src/store/stream.rs` `probe` (line 309, cc 20, mass 142.82856857085702) and `src/store/file.rs` `Journal::compact` (line 242, cc 15, mass 139.10427743243557).

## 6. Check against the unchanged working tree

Same checkout, `--base` and `--head` both `d2de1e8` (no changed functions by construction):

```
<workdir>/verify-slopgate-0.7.4-a/target/release/slop-gate check \
    --base d2de1e8 --head d2de1e8 \
    --index <workdir>/verify-slopgate-evidence/acp-rust-d2de1e8.json \
    --format {human,json,sarif}
```

| format | exit | ms | bytes | sha256 of stdout |
| --- | --- | --- | --- | --- |
| human | 0 | 668 | 23 | `6598373a605a8a00e8b9a310596d1d3e35bf92b558fcebd48ee9547f705b6b4f` |
| json | 0 | 679 | 21 | `8aa973100a15bf817985395637131e838cf84e427be4792583def923f020f5fa` |
| sarif | 0 | 671 | 312 | `99a3fb82d7f04eaff8680d428ba2e9efd7a65ff3ef24eacd83abcb87b9277b9f` |

Full stdout, verbatim.

`--format human`:

```
slop-gate: no findings
```

`--format json`:

```json
{
  "findings": []
}
```

`--format sarif`:

```json
{
  "$schema": "https://json.schemastore.org/sarif-2.1.0.json",
  "runs": [
    {
      "results": [],
      "tool": {
        "driver": {
          "informationUri": "https://github.com/mrorigo/slop-gate",
          "name": "slop-gate",
          "rules": []
        }
      }
    }
  ],
  "version": "2.1.0"
}
```

All three formats wrote nothing to stderr; `git status --porcelain -uall` was 0 lines after the three runs.

Findings by rule: **none — zero findings of every rule** (`function_mass`, `near_clone`, `lint_suppression`, `unsafe_surface`, `dependency_surface`, `structural_erosion`), consistent with there being no changed function between base and head. This shows the index and the check agree on an unchanged tree; it says nothing about whether the rules would fire on a real change.

## 7. Policy in effect

`.slop-gate.toml` at the repository root (1776 B, sha256 `7f141fa428479da7499defd164698030cbc292274b39571d79818666791916e6`): `version = 1`; all six rules at `severity = "error"`; `structural_erosion.erosion_limit = 0.50`; two exact-location suppressions of `dependency-surface-growth` in `demo/codex-live/project/Cargo.toml` at lines 14 (path dependency on the workspace's own kernel crate) and 15 (`serde_json` NDJSON codec, resolved from the committed `project/Cargo.lock` as 1.0.149). No policy file was created, modified or overridden for this run.

## 8. Reproduction

1. Clone ACP-Rust at `d2de1e8` with `.git`, tar it, and tar the slop-gate worktree excluding `.git` and `target` (§2).
2. `scp` both to the lab host, verify `sha256sum`, copy into the test container with `<copy-to-container>`, extract into fresh `<workdir>/verify-*` directories, `chown -R root:root` them.
3. Verify the ACP-Rust tree against commit blobs and the slop-gate tree against the local manifest (§2).
4. `cargo build --release` in `<workdir>/verify-slopgate-0.7.4-a` (§4).
5. `slop-gate index --ref d2de1e8 --output …` in `<workdir>/verify-acp-rust-d2de1e8-a` (§5).
6. `slop-gate check --base d2de1e8 --head d2de1e8 --index … --format {human,json,sarif}` (§6).

## 9. Retained artifacts on the test container

- `<workdir>/verify-acp-rust-d2de1e8-a` — staged repository at `d2de1e8` (`.git` included), root-owned, clean.
- `<workdir>/verify-slopgate-0.7.4-a` — staged slop-gate worktree plus `target/release/slop-gate`.
- `<workdir>/verify-slopgate-evidence/` — `acp-rust-d2de1e8.json`, `index.out` (empty), `index.err` (empty), `check.human.out`, `check.human.err` (empty), `check.json.out`, `check.sarif.out`.
- `<workdir>/{extract-slopgate.sh,verify-acp.sh,make-manifest.sh,verify-slopgate.sh,run-index.sh,run-check.sh,env-and-artifact.sh,artifact-stats.sh,artifact-stats2.sh}`, `<workdir>/verify-acp-rust-d2de1e8-a-files.txt`, `<workdir>/slop-gate-ct.manifest`, `<workdir>/slop-gate-local.manifest`.
- Local script and tarball sources: `/tmp/work/acp-rust-slopgate-2026-10-31/`.

Pre-existing container state — other `<workdir>/*.sh`, `<workdir>/verify-7c28f19-baseline-a`, `<workdir>/exp-2026-10-31/` — was left untouched. No experiment or build process was left running.

## 10. Limitations

- **One snapshot, no diff.** Base and head are the same commit, so there are zero changed functions by construction. The run exercises the artifact pipeline and proves index/check consistency; it does not demonstrate detection behaviour on a real change, and a zero-finding result is not evidence that a diff would be clean.
- **Dirty tool source.** slop-gate was built from a working tree with uncommitted modifications (§1); the tarball hash is the provenance, not commit `66ab9f9`.
- **Structural metrics only.** `mass`, `cc`, clone and dependency signals are computed from syntax and hashes; they do not judge semantics, intent or correctness, and a clean report is not a code review.
- **Not calibrated for this repository.** Except for `structural_erosion.erosion_limit = 0.50`, thresholds are slop-gate's upstream defaults, as the policy file itself states.
- **Coverage is partial.** 38 of 360 tracked files are analysed (Rust and TypeScript sources); Markdown, shell scripts, TypeScript non-source assets and the `demo/` documents are outside the artifact.
- **Single host, single run.** Timings are one release-mode run on a 4-vCPU LXC whose kernel is the lab host kernel (`7.0.14-14-pve`); no repeat runs, no variance measurement, no other toolchain.
- **Derived data, not committed.** The artifact is build output and was intentionally kept outside the repository; nothing was added to Git and no CI wiring was evaluated.
- **Not a verdict.** This report says what the tool emitted; it neither endorses nor refutes any reviewer finding.

## 11. Deviations from the requested procedure

- `cargo build --release` was used, not `cargo install --path . --locked`; the resulting binary is identical source and is recorded by hash.
- The extracted tree needed `chown -R root:root` before Git would read it (tar preserved the vault owner); only the two newly created directories were affected.
- Each helper script had to be copied into the container with `<copy-to-container>` before `<in-container>` could run it.

---

# Delta run — `540188a` against baseline `d2de1e8` (2026-10-31)

Appended section; everything above is unchanged. This is the first run with an actual diff: the same release binary and the same baseline index artifact were reused, and the head tree was staged fresh on the same host.

## 12. Revisions under test

| item | value |
| --- | --- |
| base commit (and artifact) | `d2de1e84ec64cc21e1be84313c30d9e3707c3654` |
| base tree | `92c830f7fbc0b22b71aad0116e108778e452f329` |
| head commit | `540188a08627ec3079dde4eb43e99f57d576d8e1` |
| head tree | `3a7de199bac991521f8913f582f44bf90e38c7db` |
| head parent | `d2de1e84ec64cc21e1be84313c30d9e3707c3654` |
| head subject | `Pin contract C3's restored-material retrieval and repair Phase 1 doc drift` |

`git diff --stat d2de1e8 540188a` → 7 files changed, 211 insertions(+), 10 deletions(-):

```
 README.md                                          |   7 +-
 docs/contract.md                                   |   2 +-
 docs/durable-store.md                              |   2 +-
 ...10-31-c3-restore-retrieval-remediation.md | 146 +++++++++++++++++++++
 docs/kernel-v2-contract.md                         |   9 +-
 docs/roadmap.md                                    |   4 +-
 tests/lifecycle.rs                                 |  51 +++++++
```

Changed functions: exactly one — the new test `a_restored_block_still_returns_every_message_it_stands_for`, `tests/lifecycle.rs:174` in the head tree. The `tests/lifecycle.rs` diff is pure addition: one `use` line at head line 17 (`use acp_txn::retrieval::{self, Depth};`) and 50 lines inserted after head line 171. No pre-existing function was modified, and no other analysed file changed. `slop-gate check` itself prints no changed-function count (`check --help` exposes only `--base`, `--head`, `--index`, `--format`, `--coverage`), so this count comes from the commit diff, not from tool output.

## 13. Index artifact reused (not rebuilt)

`<workdir>/verify-slopgate-evidence/acp-rust-d2de1e8.json` — `-rw-r--r-- root root 6368545 2026-10-31 22:12`, `sha256sum` `7deefa38b349d855b2f1c37ce522e6925cb9554daf55d49f7e9d0aea232e05b0`, identical to §5. No re-index was run and none was needed.

## 14. Staging and byte verification of the head tree

```
git clone --quiet --no-hardlinks <repo> /tmp/work/acp-rust-slopgate-2026-10-31/acp-rust-540188a
git -C /tmp/work/acp-rust-slopgate-2026-10-31/acp-rust-540188a switch --detach --quiet 540188a08627ec3079dde4eb43e99f57d576d8e1
tar -C /tmp/work/acp-rust-slopgate-2026-10-31/acp-rust-540188a -czf /tmp/work/acp-rust-slopgate-2026-10-31/acp-rust-540188a.tar.gz .
```

- Local `rev-parse`: `HEAD=540188a08627ec3079dde4eb43e99f57d576d8e1`, tree `3a7de199bac991521f8913f582f44bf90e38c7db`.
- Tarball `acp-rust-540188a.tar.gz`: 6 326 191 B, sha256 `e182104b497ffdc9b86300beea04f20336205aa342d9a50612e27cf0c8801730`; after `scp` the host's `sha256sum /tmp/acp-rust-540188a.tar.gz` printed the same value.
- `<copy-to-container> /tmp/acp-rust-540188a.tar.gz <workdir>/verify-acp-rust-540188a-a.tar.gz`; `<workdir>/extract-540188a.sh` extracted into the previously absent `<workdir>/verify-acp-rust-540188a-a`, printed `EXTRACT_OK`, and deleted the in-container tarball.
- `<in-container> chown -R root:root <workdir>/verify-acp-rust-540188a-a` — required for Git to read the tree, same cause as §11 (the tar preserved the vault owner).

Tree verification (`<workdir>/verify-acp-540188a.sh`: per path, `sha256sum <path>` against `git cat-file blob "HEAD:<path>" | sha256sum`, with dotfiles counted separately):

```
HEAD=540188a08627ec3079dde4eb43e99f57d576d8e1
TREE=3a7de199bac991521f8913f582f44bf90e38c7db
BRANCH=HEAD
STATUS_LINES=0
TRACKED=361
TOTAL=361 MISMATCH=0 MISSING=0 DOTFILES=3
```

361 tracked paths = the 360 of `d2de1e8` plus the new `docs/evidence/2026-10-31-c3-restore-retrieval-remediation.md`; every one matched its commit blob, including the three dotfiles.

## 15. Commands and outputs

Working directory `<workdir>/verify-acp-rust-540188a-a`, artifact as in §13, binary `<workdir>/verify-slopgate-0.7.4-a/target/release/slop-gate` (`slop-gate 0.7.4`, sha256 `6948de98…`, §4):

```
slop-gate check --base d2de1e8 --head 540188a --index <workdir>/verify-slopgate-evidence/acp-rust-d2de1e8.json --format human
slop-gate check --base d2de1e8 --head 540188a --index <workdir>/verify-slopgate-evidence/acp-rust-d2de1e8.json --format json
```

### 15.1 `--format human` (verbatim, 110 B)

```
tests/lifecycle.rs:174: error[near-clone]: block of ~25 statements duplicated at tests/lifecycle.rs:360 [low]
```

`DELTA_human_EXIT=1`, `DELTA_human_MS=784`, stderr 0 B, sha256 `09edff161826c20bbb6d2247a921bd0dca4466bcf52e38d87a18d023d0cd95fa`.

### 15.2 `--format json` (verbatim, 1040 B)

```json
{
  "findings": [
    {
      "rule_id": "near-clone",
      "severity": "error",
      "message": "block of ~25 statements duplicated at tests/lifecycle.rs:360 [low]",
      "location": {
        "path": "tests/lifecycle.rs",
        "line": 174
      },
      "base_location": {
        "path": "tests/lifecycle.rs",
        "line": 360
      },
      "base_mass": null,
      "head_mass": null,
      "delta": null,
      "threshold": 0.85,
      "similarity": 0.9482288828337875,
      "properties": {
        "clone_context": "low-risk-role",
        "clone_risk": "low",
        "clone_scope": "block",
        "identical_siblings": "0",
        "island_ast_similarity": "0.948229",
        "island_coverage": "0.605010",
        "island_lines": "25",
        "island_shingles": "314",
        "left_role": "test",
        "left_start_line": "174",
        "right_role": "test",
        "right_start_line": "360",
        "same_file": "true",
        "shape_siblings": "0",
        "token_containment": "1.000000"
      }
    }
  ]
}
```

`DELTA_json_EXIT=1`, `DELTA_json_MS=791`, stderr 0 B, sha256 `59be24a6409e7870bb8be176bbf2cd8d6faf1b694208f5273f8a4663b72bcbbb`.

`git status --porcelain -uall` in the staged head tree reported 0 lines after both runs: `check` wrote nothing into the checkout. Process exit code 1 accompanies a non-empty findings list; it is not a build or staging failure. No `--format sarif` run was made in this delta pass.

## 16. Findings by rule

| rule | findings |
| --- | --- |
| `function_mass` | 0 |
| `near_clone` | 1 |
| `lint_suppression` | 0 |
| `unsafe_surface` | 0 |
| `dependency_surface` | 0 |
| `structural_erosion` | 0 |

Flagged locations as emitted:

- `tests/lifecycle.rs:174` — in the head tree this is `fn a_restored_block_still_returns_every_message_it_stands_for()`, the function this commit adds.
- `tests/lifecycle.rs:360` — in the head tree this is `fn a_nested_fold_retires_the_child_and_redirects_its_covers()`; both `left_role` and `right_role` are `test`, `same_file` is `true`, `clone_scope` is `block`, `island_lines` is 25, `island_shingles` is 314, `token_containment` is 1.000000, `island_coverage` is 0.605010, `similarity` is 0.9482288828337875 against `threshold` 0.85.

Coordinate caveat, recorded as emitted rather than resolved: the JSON's `base_location` is also `tests/lifecycle.rs:360`, but in base `d2de1e8` line 360 falls inside `fn a_declared_child_must_lie_inside_the_range()` (that function begins at base line 358 and at head line 409). Line numbers below the insertion shift by +51 between the two revisions (one `use` line near the top, 50 lines after line 171), so the pair should be read as a head-side duplicate located at 360, not as a claim about base content at that line. Whether the duplicated block also exists in the base revision at the corresponding shifted location was not determined.

## 17. Limitations of this delta run

- **Single diff, single run.** One head revision, one base, one release build, one host; no repeat and no variance measurement.
- **Thresholds are upstream defaults** for the rule that fired (`near_clone` similarity threshold 0.85, measured 0.9482288828337875). Only `structural_erosion.erosion_limit = 0.50` is repository policy (§7). The tool's own risk classification for this finding is `clone_risk: "low"`, `clone_context: "low-risk-role"`, `identical_siblings: 0`, `shape_siblings: 0`; `severity` is `error` because `.slop-gate.toml` sets every rule to `error`.
- **Structural, not semantic.** The report compares statement blocks by AST and shingle similarity; it does not judge whether the duplication is acceptable, nor whether the new test is correct.
- **Coverage is partial and unchanged.** 38 of 361 tracked files are analysed (Rust and TypeScript sources); of the seven files in this diff only `tests/lifecycle.rs` is Rust, and Markdown changes are outside the artifact's scope entirely.
- **Changed-function count is derived, not emitted.** `check` has no flag that reports it; the count of one rests on the `git diff` in §12.
- **No interpretation.** This section records what the tool emitted and the coordinates it named; it does not adjudicate the finding and does not authorise any change.

## 18. Retained artifacts added by this run

- `<workdir>/verify-acp-rust-540188a-a` — staged head tree at `540188a` (`.git` included), root-owned, clean, 361 verified paths.
- `<workdir>/verify-acp-rust-540188a-a.tar.gz` — removed after extraction; the host copy `/tmp/acp-rust-540188a.tar.gz` (sha256 `e182104b…`) is retained.
- `<workdir>/verify-slopgate-evidence/delta-check.human.out` (+ `.err`, empty), `delta-check.json.out` (+ `.err`, empty).
- Scripts and listings: `<workdir>/extract-540188a.sh`, `<workdir>/verify-acp-540188a.sh`, `<workdir>/run-check-delta.sh`, `<workdir>/verify-acp-rust-540188a-files.txt`.
- Local sources: `/tmp/work/acp-rust-slopgate-2026-10-31/{acp-rust-540188a,acp-rust-540188a.tar.gz,extract-540188a.sh,verify-acp-540188a.sh,run-check-delta.sh}`.

Nothing in the §9 inventory was modified; no pre-existing `<workdir>/*.sh` was touched; no process was left running.

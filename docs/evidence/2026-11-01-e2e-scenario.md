# Test container evidence — end-to-end library scenario

Date: 2026-11-01. Host: the test container (`<in-container>` from the lab host `<lab-host>`).
Toolchain: `rustc 1.99.1 (58cf8f9c3 2026-10-13)`, `cargo 1.99.1 (5f94df478 2026-08-27)`.

The crate has no dependencies, so `cargo test --offline --locked` performs no network
access.

Source under test: commit `6698cb0c92294d1b5065e27399e003d508281f62` (tree
`de44d26a889133c291a465f9d7c2b84159f21d56`), plus the one file this round adds,
`tests/scenario.rs` (sha256 `be050a45ee9c52f864dbed274dec654c8e0b3acfe8c89a1dfcbcad28c66ec664`,
545 lines). Nothing else in the working tree differs from that commit.

## The finding

The layers this branch built have each been tested on their own: the kernel in
`tests/conformance.rs` and `tests/lifecycle.rs`, the advisory selector in
`tests/policy.rs`, discovery in `tests/findings.rs`, durability in `tests/durable.rs`.
What had never been tested is the composition a library is meant to perform in one
session: search, inspect, choose a non-prefix span, commit it, roll two blocks up a
tier, rewrite the history, reconcile, and read the material back afterwards.

`tests/scenario.rs` is that composition, in one chained test
(`the_library_scenario_end_to_end`), driven only through the public surfaces a host
would use: `Kernel::prepare`/`accept`/`issue_view`/`issue_render_view`, the
`selection` module, `discovery`, `retrieval` and `History::rewrite`. It found no
defect in production code. It did find four wrong expectations of mine — each one a
place where the test, not the code, was wrong, and each is recorded under
"Discrimination" because the distinction is the interesting part.

### Where the test lives, and why a new file

A new integration-test binary rather than a section of `tests/policy.rs`: the
scenario needs the discovery and retrieval surfaces, which `policy.rs` does not
import, and it asserts across eleven stages in one fixture, which would have changed
the meaning of `policy.rs`'s file-level fixture (`hist`, `summarized_host`). The
helpers the two files share — `hist`, `def`, `range_op`, `commit_range` — are copied,
not imported: test binaries cannot share items, and factorising them into the library
would have added a test-only public surface to production code.

## What changed

| File | Change |
| --- | --- |
| `tests/scenario.rs` | New. One chained test, eleven stages, four test-only helpers beyond the shared fixture helpers. |

No production file changed. `git diff --stat HEAD -- src/` is empty, and
`git status --porcelain` reports exactly `?? tests/scenario.rs`.

## The scenario

| Stage | What it exercises | Surface |
| --- | --- | --- |
| 1 | A virgin library: two `Current` hits, provenance `None`; `Scope::Retired` is refused before state is read | `discovery::search` |
| 2 | Recheck of a message hit, before anything is compressed | `discovery::recheck` |
| 3 | A non-prefix span chosen by the advisory selector, its release floor (refused one token above, proposed exactly at), and the commit | `selection::select_with`, `Selection::proposal`, `Kernel::prepare`/`accept` |
| 4 | Reading the original material back, by block and by slot | `retrieval::block`, `retrieval::at_slot` |
| 5 | A third independent block from a separate commit | `Kernel::prepare`/`accept` |
| 6 | After compression: the visible search finds the summary text only; `inspect` reports `Shown`; a behind-summary query returns `Status::Source`; `status` counts three shown blocks and one tier | `discovery::search`/`inspect`/`status` |
| 7 | A covered message rechecks as `DisclosedDifferently(Summarised(..))`; the block hit stays `Fresh` | `discovery::recheck` |
| 8 | Two rollups, one per tier: `SUMMARY` children → `ROLLUP`, then `ROLLUP` + `SUMMARY` → `ARCHIVE` | `selection::rollup`, `Rollup::proposal` |
| 9 | The top block reads back all eight messages at `Full`, its two children' summaries at `OneTierUp`, and a consumed child reads back as `None` | `retrieval::block` |
| 10 | A rewrite that drops the tail: every block's sources are still provable, nothing is invalidated, every pre-rewrite view is gone, a pre-rewrite hit is stale, the top block still reads, the dropped messages are invisible | `History::rewrite`, `Kernel::reconcile`, `discovery::recheck` |
| 11 | A rewrite the tree cannot survive: the blocks are invalidated, the tree falls with its top block, and the kernel refuses to render rather than omitting silently | `Kernel::reconcile`, `discovery::status` |

The two rewrite stages are deliberately different. Stage 10 is a rewrite the blocks
survive, and it is what a library consumer will meet most of the time. Stage 11 is
the destructive case, and its expected outcome is *invalidation*, not a repair:
`reconcile` drops the blocks whose proof is gone, and the accounting that cannot be
carried leaves `MsgId(1)` unaccounted, so `render` fails with
`ProjectionError::Unaccounted(MsgId(1))` and `discovery::status` surfaces it as
`Error::Unrenderable`. That refusal is the contract, not a defect: the comment in
`Kernel::reconcile` says an unaccounted message requires explicit re-projection rather
than silent omission.

## Transfer, and that the bytes tested are the bytes under review

The tree was tarred from the working directory (excluding `./target`, `./target2`,
`./.git`) and carried drop by drop, hash checked at each hop:

| Hop | sha256 |
| --- | --- |
| another container `/tmp/work/acp-e2e.tar` | `60ce2bbab63dabd58a87b7a21ff004eff9eec86d6611706242a81609d9ae75a1` |
| node `<lab-host>` `/tmp/acp-e2e.tar` | `60ce2bbab63dabd58a87b7a21ff004eff9eec86d6611706242a81609d9ae75a1` |
| guest `<workdir>/acp-e2e.tar` | `60ce2bbab63dabd58a87b7a21ff004eff9eec86d6611706242a81609d9ae75a1` |

That tarball carried the first draft of the scenario. The file was then corrected on
the guest run by run, and each correction was re-synced by content (`cat` over
`<in-container>`) rather than by re-tarring, so the tarball hash above does not describe the
final file. The final file does: `sha256sum tests/scenario.rs` is
`be050a45ee9c52f864dbed274dec654c8e0b3acfe8c89a1dfcbcad28c66ec664` on another container and the
same value on the guest, and every number below was measured with that file in place.

## Measured

Full suite, `cargo test --offline --locked` in a fresh target directory on the guest:

| Target | Result | Time |
| --- | --- | --- |
| `unittests src/lib.rs` (`acp_txn-a082ab3465c0b49a`) | 95 passed | 0.14s |
| `src/bin/acp-fold-demo.rs` | 0 passed | 0.00s |
| `src/bin/acp-lifecycle-demo.rs` | 0 passed | 0.00s |
| `tests/conformance.rs` | 67 passed | 0.02s |
| `tests/durable.rs` | 51 passed | 8.03s |
| `tests/durable_crash.rs` | 2 passed | 0.05s |
| `tests/findings.rs` | 12 passed | 0.00s |
| `tests/lifecycle.rs` | 30 passed | 0.00s |
| `tests/policy.rs` | 47 passed | 0.11s |
| `tests/projection_cost.rs` | 4 passed | 0.05s |
| `tests/scenario.rs` | 1 passed | 0.00s |
| `tests/slice.rs` | 29 passed | 0.00s |
| `tests/tail_memory.rs` | 1 passed | 1.22s |
| `Doc-tests acp_txn` | 1 passed | 0.03s |

340 passed, 0 failed, 0 warnings, `CARGO_EXIT=0` (previous round: 339, so the
scenario is the only addition). Log: `2026-11-01-e2e-scenario-full.log`.

The scenario itself costs nothing measurable: the whole suite's slow targets are the
crash and tail-memory tests, unchanged from the last round.

## Discrimination, honestly stated

Four mutants, each applied to a pristine copy on the guest, each restored and
hash-checked afterwards (`61b6a629…` kernel, `8d370cec…` selection, `c13a0135…`
retrieval before and after). Log: `2026-11-01-e2e-scenario-mutations.log`.

| Mutant | Expected catch | Result |
| --- | --- | --- |
| `src/kernel.rs:1163` — leave `state.views` populated across `reconcile` | the pre-rewrite view must be gone | failed at `tests/scenario.rs:491` |
| `src/selection.rs:888` — compute a rollup's tier as `tiers::SUMMARY` regardless of children | the second rollup must be `ARCHIVE` | failed at `tests/scenario.rs:428` (`left: 2, right: 3`) |
| `src/retrieval.rs:59` — serve retired blocks (`if false && !b.is_active()`) | a consumed child must read back as `None` | failed at `tests/scenario.rs:464` |
| `src/selection.rs:729` — bypass the `min_release` gate (`if false && …`) | a span below the caller's floor must not be proposed | failed at `tests/scenario.rs:245` |

The fourth mutant is why stage 3 carries the floor assertions. In the first draft the
scenario compressed with `min_release: 0`, the default, so bypassing the gate was
invisible to it — the mutant survived. That is exactly the failure mode a scenario is
supposed to avoid: it exercised the selector but not the feature this branch adds to
it. The floor, its boundary and the empty-selection convention were then added in
stage 3, and the mutant is caught.

Four expectations of mine were wrong before the tree was green, and each was a test
bug rather than a production bug:

- After a commit, slot 1 of the render view is the *block*, not a message — the
  scenario had asserted a message slot. Fixed to read the block's material at `Full`
  and to check a real message slot (`None`) separately.
- The `commit_range` helper initially restated `Disposition::retain` for messages
  outside its span. A later commit then withdrew the coverage the earlier one had
  taken: the first block became `NotDisclosed` and the messages it stood for came
  back as current text. Fixed to `Disposition::carry`. This is the documented library
  hazard — a commit must describe what it changes, not what it does not.
- `recheck` of a *block* hit stays `Fresh` while the projection still prints that
  block; it is a *message* hit that becomes `DisclosedDifferently(Summarised(..))`
  once a block covers it. The scenario had the two the wrong way round.
- `reconcile` `kept` after the stage-11 rewrite is empty, not the leaves: a child is
  retired by its consumer, so dropping the top block drops the tree. The scenario had
  expected the leaves to survive.

## What was not done

- No production change. The kernel, tiers, discovery, retrieval and the selector are
  byte-untouched (`git diff --stat HEAD -- src/` empty).
- No git operation of any kind: no commit, no branch movement.
- No new policy feature and no new kernel behaviour: the scenario composes what
  exists.
- No repair path in this scenario. Stage 11 asserts the refusal; it does not go on to
  demonstrate recovery from it. A host that meets this state must re-project, and
  that step is not exercised here.

## Review follow-ups

The independent static review of this evidence returned accept-with-findings with two
Low documentation findings. Both are closed here.

- Mutation log provenance (F1). The log records each mutated line; the originals they
  replaced are: `src/kernel.rs:1163` is `self.state.views.clear();` and
  `src/selection.rs:888` is
  `let tier = tiers::for_children_checked(&tiers_of_children).ok_or(SelectionError::TierExhausted)?;`.
  The other two mutants replaced whole guarded blocks and are quoted in the log.
- Chain of custody (F2). The tarball hash `60ce2bbab…` in the table above describes
  the first draft; the shipped `tests/scenario.rs` (`be050a45…`) was verified
  content-identical at both ends after the later corrections. The committed tree is
  additionally verified by a post-commit the test container run of the commit itself; the
  final tarball hash for that run is recorded in the dispatcher's review record
  (`system/Meta/reports/acp-rust-e2e-review-20261101/`), outside the repo, so that
  recording it here does not change the hash it records.

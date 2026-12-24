# Test container evidence — a replaceable estimator and a gross-release floor

Date: 2026-11-01. Host: the test container (`<in-container>` from the lab host `<lab-host>`).
Toolchain: `rustc 1.99.1 (58cf8f9c3 2026-10-13)`, `cargo 1.99.1 (5f94df478 2026-08-27)`.
The crate has no dependencies, so `cargo test --offline --locked` performs no network
access.

## The finding

The advisory layer had one size rule — `chars / 4`, ceiling — written in `src/budget.rs`
and re-invoked from `src/selection.rs`. A host could not replace it, and no caller could
say "do not bother with a fold that frees almost nothing".

This slice makes the rule a value the caller supplies (`budget::Estimator`, default
`budget::CharsPerToken`) and gives `SelectionPolicy` a `min_release` floor on estimated
**gross** release. It adds no candidate enumeration, no ranking of spans against each
other and no new tie-break: the floor removes candidates, it never reorders them.

The kernel is untouched. `Kernel::prepare`, `Kernel::accept` and `Kernel::issue_view`
still take no cost, and `ProposalDef` and `Op` still carry no cost field — D8,
`docs/kernel-v2-contract.md:206-215`.

## What changed

| file | change |
| --- | --- |
| `src/budget.rs` | `pub trait Estimator { fn tokens(&self, text: &str) -> u64; }`; `pub struct CharsPerToken` as the only implementation of the existing rule; `estimate_tokens` re-expressed as `CharsPerToken.tokens(text)` so there is one source of truth; module doc states the estimator is advisory. After review, `view_tokens`, `headroom` and `over_budget` also take the estimator as a parameter (see "After review" below). |
| `src/selection.rs` | `SelectionPolicy { keep_recent, min_covered, min_release }` with `min_release: 0` in `Default`; new `pub fn select_with(..., estimator: &dyn Estimator)`; `select` is now `select_with(..., &budget::CharsPerToken)`; `estimated_release` computed from the threaded estimator; `if estimated_release < ctx.policy.min_release { return None; }` next to the other silent refusals. |
| `tests/policy.rs` | five integration tests (below) plus the tie test added after review; the five existing `SelectionPolicy { .. }` literals gained `..SelectionPolicy::default()`. |
| `src/bin/acp-lifecycle-demo.rs` | passes `&CharsPerToken` to the three budget helpers after they became estimator-parameterised. |
| `docs/advisory-selection.md` | new "Cost: the estimator, the floor and the deficit" section; rule-table row for the floor; the stale "no budget-aware selection" non-claim replaced. |

`Cargo.toml` is unchanged (`bd0ded61a4923e517baaf46f158f50c5b4d50c6d192181add97d053f0eb74f09`
before and after).

## Transfer, and that the bytes tested are the bytes under review

The worktree was tarred at HEAD `c4d75dd0db28c68dcdc3cf62eb7725c5e0757792` with
`--exclude=./target --exclude=./target2 --exclude=./.git`, scp'd to the node and pushed
with `<copy-to-container>` (a direct copy from another container fails). One tarball, three hashes,
identical:

| artifact | sha256 |
| --- | --- |
| `/tmp/work/acp-est.tar` (another container) | `fa79b792434466961f769f08aa53ce52234ddf2e302d02f50a4e5a058cbbbc51` |
| `<workdir>/acp-est.tar` (node <lab-host>) | `fa79b792434466961f769f08aa53ce52234ddf2e302d02f50a4e5a058cbbbc51` |
| `<workdir>/acp-est.tar` (guest the test container) | `fa79b792434466961f769f08aa53ce52234ddf2e302d02f50a4e5a058cbbbc51` |

The guest copy was extracted to a fresh `<workdir>/acp-est-1`, `chown`ed, and every file
`touch`ed to defeat mtimes before building. The changed files hash the same on another container and
in the guest after the run, so nothing was tested that is not in this tree:

| file | sha256 |
| --- | --- |
| `src/budget.rs` | `6ac4f3cdb1360576d630fbea762e827836e467fae3054d79168db248d28f09ec` |
| `src/selection.rs` | `8d370cecf1b21576014c8a3e9b79ef35992f14ce00b6e02d934be136bfed1be7` |
| `tests/policy.rs` | `13a0af2332e6f6f9cfe90ef41080667aa833b6e29a2912e69848c202ce7255f5` |
| `Cargo.toml` (unchanged) | `bd0ded61a4923e517baaf46f158f50c5b4d50c6d192181add97d053f0eb74f09` |

`git diff --stat HEAD -- src/kernel.rs src/kernel/ src/tiers.rs` is empty: the kernel,
its fold module and the tier table are byte-untouched.

## Measured

`cargo test --offline --locked` in `<workdir>/acp-est-1`, exit code 0. Full log:
`2026-11-01-estimator-min-release-full.log`.

| target | tests | time |
| --- | --- | --- |
| `acp_txn` (lib, includes `src/budget.rs` unit tests) | 94 passed | 0.02 s |
| `conformance` | 67 passed | 0.02 s |
| `durable` | 51 passed | 8.01 s |
| `durable_crash` | 2 passed | 0.04 s |
| `findings` | 12 passed | 0.00 s |
| `lifecycle` | 30 passed | 0.00 s |
| `policy` | 46 passed | 0.11 s |
| `projection_cost` | 4 passed | 0.05 s |
| `slice` | 29 passed | 0.00 s |
| `tail_memory` | 1 passed | 1.23 s |
| doc-tests | 1 passed | 0.03 s |
| `acp_fold_demo`, `acp_lifecycle_demo` | 0 | 0.00 s |

337 tests, 0 failed.

These are the numbers of the first round, on the tree as it stood then. An independent
blind review produced four findings; the remediated tree was measured again and is
recorded in "After review: the second round" below (339 tests, exit 0).

## The deficit, precisely

At `c4d75dd` the tree contained no deficit symbol at all: `grep -rn "deficit" src/ docs/
tests/` returned nothing. The two budget functions are already correct and were left
alone:

- `headroom(view, limit, estimator) = limit.saturating_sub(view_tokens(view, estimator))` —
  saturates at zero, so `limit < usage` yields `0` rather than wrapping. The doc comment is
  explicit: "being over budget is not a negative headroom, it is no headroom".
- `over_budget(view, limit, estimator) = view_tokens(view, estimator) > limit` — strict. At
  `usage == limit` there is zero headroom **and** `over_budget` is false. That intentional
  conflation ("exactly fits" is not "over") is preserved.

Because `headroom` saturates, it cannot be subtracted to learn the shortfall; a host
computes `budget::view_tokens(&view, &estimator).saturating_sub(limit)` itself. This slice adds
no deficit function to the selector and does not redefine `headroom`. Two tests pin the
arithmetic now: `budget::tests::the_deficit_saturates_at_zero_and_never_wraps` (unit, in
`src/budget.rs`) and `a_budget_deficit_is_never_negative` (integration, in
`tests/policy.rs`, which also asserts the host-side `saturating_sub`). Neither pins a
`limit == u64::MAX` case for `headroom`; the wrap-adjacent case each fixes is
`headroom(&view, u64::MAX - used) == u64::MAX - used - used` in the unit test and
`!over_budget(&view, u64::MAX)` in the integration test.

## Gross, net, and the rounding that is not a bug

`estimated_release` is the sum of `estimator.tokens` over the covered message contents.
It is **gross**:

- the summary the host will write is not subtracted (it does not exist yet at selection
  time, and `select` never sees it), and
- retained residue — a covered message that a disposition keeps in the projection — is
  not subtracted either.

So net savings are unknown when a span is chosen, and `min_release` is a floor on gross
release only. It does not promise that accepting the span brings any projection inside any
budget; `docs/advisory-selection.md` says so in those words.

The estimate is rounded **per message**, not on the joined source text, and that is
deliberate: what leaves the projection is the messages, not the `\n`-joined string. The
existing pin at `tests/policy.rs:138-145` is unchanged — four `message {i}` messages of
nine characters each release `4 × 3 = 12` estimated tokens, while the same text joined
measures `ceil(39 / 4) = 10`.

The refactor itself changes no number: `estimate_tokens` was
`(text.chars().count() as u64).div_ceil(4)` and is now exactly that expression inside
`CharsPerToken::tokens`. `budget::tests::the_default_estimator_is_one_rule` asserts
equality over ASCII, multi-byte and newline-bearing inputs, plus the absolute values
`""→0`, `"a"→1`, `"abcd"→1`, `"abcde"→2`, and `"åäö"→1` — characters, not bytes, which a
byte rule would have made 2.

## Discrimination, honestly stated

The new tests are:

- `the_callers_estimator_decides_the_release_and_so_the_floor` — an injected `OnePerChar`
  estimator (`text.chars().count()`) raises the same span from 18 to 54 estimated tokens;
  `min_release: 30` refuses it under the default estimator and proposes it under the
  caller's. Proves the figure is not hard-coded in `src/selection.rs`.
- `a_span_below_the_release_floor_is_simply_not_proposed` — `min_release: 19` against an
  18-token span: `is_empty()`, `span == None`, and the proposal is the conventional empty
  one (`ops.is_empty()`, accepted as `AcceptOutcome::NoOp`) rather than an error.
- `a_span_at_exactly_the_release_floor_is_proposed` — `min_release: 18` proposes the same
  span: the comparison is `<`, not `<=`.
- `the_floor_removes_candidates_and_never_reorders_them` — the restored-block fixture
  (span `[2,3,4,5]`, 12 tokens) is byte-for-byte identical field for field with
  `min_release: 12`, and with `min_release: 13` the selection is empty. First fit is
  preserved; the floor only removes.
- `a_budget_deficit_is_never_negative` — the integral deficit arithmetic (above).
- `a_tie_between_equal_release_windows_keeps_the_earlier_one` — added after review: two
  equal-release candidate runs (12 tokens each, one before a summary slot and one after it)
  prove first fit wins a tie; see "After review" below.
- plus the three `src/budget.rs` unit tests named earlier or below.

Four mutations were applied to the verified tree in place, tested, and restored; the log
is `2026-11-01-estimator-min-release-mutations.log`. Baseline in the same run:
lib 94 passed, policy 46 passed.

| mutation | result |
| --- | --- |
| `src/selection.rs:729` `if estimated_release < ctx.policy.min_release {` → `if false && …` (gate bypassed) | policy `FAILED. 43 passed; 3 failed`: `a_span_below_the_release_floor_is_simply_not_proposed`, `the_callers_estimator_decides_the_release_and_so_the_floor`, `the_floor_removes_candidates_and_never_reorders_them`; lib still 94 passed (the gate is the selector's, not the kernel's) |
| `src/selection.rs:729` `<` → `<=` | policy `FAILED. 44 passed; 2 failed`: `a_span_at_exactly_the_release_floor_is_proposed`, `the_floor_removes_candidates_and_never_reorders_them` (the 12-token boundary) |
| `src/selection.rs:728` `ctx.estimator.tokens(&m.content)` → `budget::estimate_tokens(&m.content)` (estimator not threaded) | policy `FAILED. 45 passed; 1 failed`: `the_callers_estimator_decides_the_release_and_so_the_floor` |
| `src/budget.rs:61` `div_ceil(CHARS_PER_TOKEN)` → `/ CHARS_PER_TOKEN` (default rounds down) | lib `FAILED. 93 passed; 1 failed`: `budget::tests::the_default_estimator_is_one_rule` |

After restore, lib 94 and policy 46 are green again and `src/selection.rs` /
`src/budget.rs` hash back to the values in the table above.

What this does not prove: that `min_release` makes a budget fit (it cannot — see gross vs
net), that the estimator is accurate (it is a threshold signal by construction), or that
some other host path calls `select_with` (none does yet; the crate has no production
caller of `select`, only tests and the demo binaries, which use `select` and are
unaffected).

One convention was learned the hard way: the first draft of the below-floor test asserted
`Selection::proposal(..).is_err()` and failed at `tests/policy.rs:1560`. An empty selection
is not an error in this codebase — `tests/policy.rs:221` (`an_empty_selection_proposes_nothing`)
establishes that an empty selection yields a proposal with no ops, accepted as
`AcceptOutcome::NoOp`. The test was corrected to that convention; the behaviour was not
changed.

## Scaling

The floor adds one look-up per candidate call: a `&dyn Estimator` virtual call per covered
message, plus a comparison. No new search, no new allocation, no change to the window loop.
Measured with `date +%s%N` around the test binary (the guest has no `/usr/bin/time`), three
runs each, log `2026-11-01-estimator-min-release-sparse.log`:

| measurement | runs |
| --- | --- |
| `policy-f2099fa9d68ed8dc --exact a_sparse_projection_has_no_span` (2000 messages, every even one omitted) | 109 ms, 109 ms, 110 ms (harness: 0.11 s, 45 filtered out) |
| whole `policy` suite | 112 ms, 113 ms, 112 ms |
| `acp_txn` lib suite | 21 ms, 8 ms, 8 ms |

The same sparse test measured 99 ms (`real 0m0.099s`) in the indexed round
(`2026-11-01-selection-index.md`) and 11.69 s before the index. The ~10 ms spread is
run-to-run noise on this guest, not a regression: the estimator call is linear in the
covered messages of a candidate that already walked them. Nothing was optimised for this
slice, and none was expected.

## After review: the second round

A blind review returned PASS with four findings. All four were remediated and the whole
tree was transferred and measured again.

- **F1 (Medium) — the budget helpers were not estimator-parameterised.** `select_with` took
  an estimator, but `view_tokens` measured with `estimate_tokens`, so a host that chose
  another model got `CharsPerToken` budget numbers back with nothing to flag the mismatch.
  `view_tokens(view, estimator)`, `headroom(view, limit, estimator)` and
  `over_budget(view, limit, estimator)` now take `&dyn Estimator`; `estimate_tokens` stays as
  the default-rule shorthand for callers with no estimator of their own. Callers updated:
  `src/bin/acp-lifecycle-demo.rs` and every test. New unit test
  `the_budget_helpers_measure_with_the_estimator_they_are_given` pins it: one `abcd` message
  is 1 token under `CharsPerToken` and 8 under a doubling estimator, which flips both
  `headroom` and `over_budget` at the same limit.
- **F2 (Low) — a false claim about `u64::MAX`.** Both documents said the arithmetic was
  pinned "including `limit == u64::MAX`". It was not: the pins are
  `headroom(&view, u64::MAX - used) == u64::MAX - used - used` in `src/budget.rs` and
  `!over_budget(&view, u64::MAX)` in `tests/policy.rs`. The wording in
  `docs/advisory-selection.md` and here now states exactly those cases.
- **F3 (Low) — the "never reorders" test could not see a tie-break.** Its fixture had one
  candidate, so an implementation that preferred a later window of equal release would have
  passed. `a_tie_between_equal_release_windows_keeps_the_earlier_one` adds a second candidate
  run of exactly the same release on the far side of a summary slot and requires the earlier
  one; the mutation below shows it discriminates.
- **F4 (Low) — a wrong number in a comment.** "Four times what `CharsPerToken` reports" for a
  nine-character message is three times (9 vs 3). Corrected.

Transfer: `tar` with the same exclusions, one hash, three places — another container
`/tmp/work/acp-est2.tar`, node `<workdir>/acp-est2.tar`, guest `<workdir>/acp-est2.tar` all
`3f8fce311321186878093f3d32a99b99badb57cbf475e43352207fd7bcaf6427`; extracted into a fresh
`<workdir>/acp-est-2`, `chown`ed, files `touch`ed.

| file | sha256 |
| --- | --- |
| `src/budget.rs` | `38036b25cab77f6189a2249932a4539237489c1a06ed8bdd6995c2dc8e8fed22` |
| `src/selection.rs` | `8d370cecf1b21576014c8a3e9b79ef35992f14ce00b6e02d934be136bfed1be7` (unchanged by the review) |
| `tests/policy.rs` | `06f0561fb55bd18d424a2884aa5336fc0c4d712d0792cde933cfabee21f561d0` |
| `src/bin/acp-lifecycle-demo.rs` | `c4a105dac86593f5c762b81d781790ef800d62352d38bdea7c2497d5b593414d` |
| `Cargo.toml` (unchanged) | `bd0ded61a4923e517baaf46f158f50c5b4d50c6d192181add97d053f0eb74f09` |

`cargo test --offline --locked` in `<workdir>/acp-est-2`, exit code 0, zero `warning` lines;
full log `2026-11-01-estimator-min-release-round2-full.log`.

| target | tests | time |
| --- | --- | --- |
| `acp_txn` (lib) | 95 passed | 0.22 s |
| `conformance` | 67 passed | 0.02 s |
| `durable` | 51 passed | 8.06 s |
| `durable_crash` | 2 passed | 0.03 s |
| `findings` | 12 passed | 0.00 s |
| `lifecycle` | 30 passed | 0.00 s |
| `policy` | 47 passed | 0.11 s |
| `projection_cost` | 4 passed | 0.05 s |
| `slice` | 29 passed | 0.00 s |
| `tail_memory` | 1 passed | 1.21 s |
| doc-tests | 1 passed | 0.03 s |
| `acp_fold_demo`, `acp_lifecycle_demo` | 0 | 0.00 s |

339 tests, 0 failed — the 337 of the first round plus `the_budget_helpers_measure_with_the_estimator_they_are_given`
(lib) and `a_tie_between_equal_release_windows_keeps_the_earlier_one` (policy).

The F3 mutation, log `2026-11-01-estimator-min-release-round2-mutations.log`: the
summary arm and the trailing run were both made tie-aware so that a later run of an equal
release replaces the earlier one (mutant `src/selection.rs` sha256
`409a1caeffdec88d319f78baa80bf0776007920f05c6192b62e7d48d51c9a848`). Result: lib `ok. 95
passed`, policy `FAILED. 46 passed; 1 failed` — the single failure exactly
`a_tie_between_equal_release_windows_keeps_the_earlier_one`, `CARGO_EXIT=101`. Restored from
`<workdir>/sel.orig`, `src/selection.rs` hashes back to `8d370cec…`, `--test policy` is `ok. 47
passed`.

The first attempt at that mutation changed only the summary arm and **no test failed**:
removing the `break` there is invisible because the trailing run is only evaluated when no
candidate has been found yet. Recorded because it is the difference between a mutation that
looks like a reorder and one that is one.

Scaling after the parameterisation, same fixture, three runs each (log
`2026-11-01-estimator-min-release-round2-sparse.log`):

| measurement | runs |
| --- | --- |
| `policy-… --exact a_sparse_projection_has_no_span` | 109 ms, 108 ms, 108 ms |
| whole `policy` suite | 131 ms, 131 ms, 130 ms |
| `acp_txn` lib suite | 32 ms cold, then 27 ms, 28 ms |

Against 99 ms indexed / 11.69 s pre-index for the sparse case: unchanged within this guest's
run-to-run noise, as expected — the parameter is a reference passed down, not a new pass over
the data.

`git diff --stat HEAD -- src/kernel.rs src/kernel/ src/tiers.rs` is still empty.

## Doc drift found, not fixed

`docs/kernel-v2-contract.md:206-215` (D8) reads "Token estimation is `chars / 4` with an
explicit `Estimator` value so a host can swap it; nothing in the kernel's correctness path
depends on it." Two things are worth noting against the code:

- "`chars / 4`" reads as a floor; the implementation has always been `div_ceil` — a ceiling.
  The difference shows only at character counts that are not multiples of four.
- "an explicit `Estimator` value so a host can swap it" is exactly what this slice
  implements; until now the phrase had no counterpart in the code.

`docs/kernel-v2-contract.md` is **pinned**, not part of this slice's editable surface: its
header reads "Status: **binding for this branch** (`feat/kernel-reversible-lifecycle`)",
`README.md:218` and its own `:622` call it "the pinned `kernel-v2-contract.md`", and its hash
`eac3836566c504bf41d3dace5b1958f41e0e0e6d177343c324aa4e440cc3c907` is recorded in
`2026-11-01-cleanup-540188a.md`. The review asked for D8 to be updated to the actual
parameterisation; that edit was **not** made, and the drift is reported here instead. The
discrepancy is recorded so the next contract revision can fix the phrasing.

## What was not done

No candidate enumeration, no ranking of spans, no tie-break that changes which span is
picked, no net-savings API, no deficit function in the selector, no change to the meaning of
`headroom` or `over_budget` (only to the estimator they measure with), no kernel or tier
change, no host integration change, no edit to the pinned `docs/kernel-v2-contract.md`, and
no `rustfmt` sweep (the tree is not rustfmt-clean at HEAD — `cargo fmt --check` reports
hundreds of pre-existing hunks in files this slice does not touch — so formatting is not a
gate here and the new code follows the surrounding style).

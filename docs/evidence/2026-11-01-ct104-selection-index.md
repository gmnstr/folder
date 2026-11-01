# CT 104 evidence — selection cost: one run index instead of a history scan per window

Date: 2026-11-01. Host: CT 104 (`pct exec 104` from the Proxmox node `10.250.250.6`).
Toolchain: `rustc 1.99.1 (58cf8f9c3 2026-10-13)`, `cargo 1.99.1 (5f94df478 2026-08-27)`.
The crate has no dependencies, so `cargo test --offline --locked` performs no network access.
Nothing in this round was built or run anywhere else; `/mnt/vault/workspaces/acp-rust` has a
stale `target/` that was not used.

## The finding

Targeted review of the previous snapshot named `src/selection.rs` (the window search in
`run_candidate` / `candidate`) as worst case **O(R²·H)**: every candidate window rebuilt its
span by filtering the whole history (`items().iter().filter(|m| m.seq in range)`), and every
touched group re-scanned the history through `history.members(group)`. A run that has no legal
span — a sparse projection, where consecutive slots are far apart in the history — therefore
paid a full history read per window before answering "nothing".

## What changed

`src/selection.rs` only, plus two tests and documentation. No kernel file, no public API, no
new dependency.

- `RunIndex<'a>` is built once per run, before the first window is tried: `items` (the history),
  `pos` (the history position of each slot, or `None` when the projection hides it) and
  `groups` (each group's first and last history position). The slot walk is a single forward
  pass, so building it is linear in the run plus one pass over the history.
- `RunIndex::window(start, len)` answers whether a window is a *stretch of the history* by
  contiguity of its two ends (`last + 1 - first == len`), which is what the old per-slot id
  loop proved by brute force. An omission makes neighbouring slots far apart in the history,
  so the omission is caught by the same arithmetic.
- `whole_groups` asks `index.groups` instead of `history.members(group)`: a span is clean when
  every group touching it lies inside it, and the index already knows each group's extent.
- The search order is unchanged: every contiguous window, longest first, leftmost first within
  a length. The set of windows tried and the span chosen are identical to the previous
  implementation; only the cost of refusing a window changed.

## Measured

Same test file, same guest checkout, two sources: the **pre-index intermediate** — the previous
round's implementation, which searched every window but rebuilt each window's stretch of the
history from scratch — and the indexed source. The pre-index column is *not* `0f51792`: the
baseline has neither the window search nor these tests, so it cannot run this fixture, and no
number here is attributed to it. `hist(2000)` with every even message omitted, default policy —
a projection with no legal span at all, so the search runs to exhaustion.

| source | command | result |
| --- | --- | --- |
| pre-index intermediate (`src/selection.rs` sha256 `8e88fb10…`) | `./target/debug/deps/policy-f2099fa9d68ed8dc --exact a_sparse_projection_has_no_span` | `ok. 1 passed … finished in 11.69s`, `real 0m11.691s` |
| pre-index intermediate, whole target | `cargo test --test policy` | `ok. 27 passed; 0 failed … finished in 11.72s` |
| indexed (sha256 `eb5bf03c…`) | same binary, same test | `ok. 1 passed … finished in 0.10s`, `real 0m0.099s` |

≈118× on that fixture. The raw runs are beside this file:
`2026-11-01-ct104-selection-index-old-sparse.log`, `…-old-policy.log`, `…-new-sparse.log`,
`…-full.log`. These are wall-clock readings of one fixture on an otherwise idle guest, not a
benchmark: they say what changed on this shape of input, and nothing more.

## Discrimination, honestly stated

Both new tests pass against the **pre-index intermediate** as well — they discriminate on cost,
not on behaviour, because the rewrite was meant to preserve behaviour exactly. The test file
asserts behaviour only; the timings above were taken by running the *same* test against both
sources, so no test asserts a duration.

- `a_window_that_spans_a_hidden_message_is_refused` is behavioural: with message three omitted,
  the span proposed is messages four to six, never one that reaches across the omission.
- `a_sparse_projection_has_no_span` asserts that no span exists at two thousand messages. Its
  runtime was ~12 s on the pre-index intermediate and ~0.1 s afterwards; the test's name and
  comment do not claim either number, because a duration assertion fails on a loaded machine
  instead of on a defect.

## After review: every slot has to be located

A review of this snapshot found that `RunIndex::window` proved contiguity from the two endpoints
alone. That is not enough, and the comment said otherwise. A slot the history does not hold has
no position, so it shifts neither end: a window could pass the screen while a slot between its
ends named a message the history never had. For an issued view the case is unreachable — the
kernel renders from the same history, so every message slot it emits is one it holds — but
`select` takes a projection and is responsible for the question it asks, so the screen now asks
it in full.

`RunIndex` keeps one more vector, `located`, where `located[i]` is how many of the first `i`
slots were found in the history. The window screen is then two constant-time questions: the
located count across the window has to equal its length, and the first and last positions have
to be exactly `len - 1` apart. No history scan, no allocation per window.

`a_window_is_not_proved_by_its_endpoints_alone` is the guard: it clones an issued view, renames
the middle slot to `MsgId(99)` while keeping its order token, and asks for a selection. With the
count in place the answer is messages three to six; without it the whole six-slot window passes
and messages one to six are proposed, message two included.

Mutation, on CT 104 in the same guest directory (log
`2026-11-01-ct104-selection-located-mutation.log`): `if self.located.get(end + 1)? - self.located.get(start)? != len {`
replaced by `if false {`, then `cargo test --test policy` — `test result: FAILED. 27 passed; 1
failed`, the failure being `a_window_is_not_proved_by_its_endpoints_alone`, plus the compiler's
own `warning: field 'located' is never read`. The file was restored afterwards and its sha256
checked against the verified tree.

## Verification of the whole suite

`cargo test --offline --locked` on the final tree (guest `/root/acp-select-impl/review4`, log
`2026-11-01-ct104-selection-located-full.log`): `EXIT 0`, `grep -cE "^warning"` = 0, targets
`92, 0, 0, 67, 51, 2, 12, 30, 28, 4, 29, 1` = **316 passed, 0 failed**, plus one doc-test
(**317 in all**). Policy is 28 tests; the earlier run of this round, before the located count,
was 316 in all with policy 27. The baseline at `0f51792` was 304.

## Environment note

CT 104's root filesystem had **4.9 G free of 40 G (87 % used)** at the time of this round. No new
checkout and no new `target/` were created: the existing `/root/acp-select-impl/review4` build
directory was reused and only two small tarballs (one file each — `tests/policy.rs`, then
`src/selection.rs`) were extracted over it. No other workload's artifacts were touched or
removed.

## Hashes

| file | sha256 |
| --- | --- |
| `src/selection.rs` (final, with the located count) | `b4af3f80c4f5867b2cfd9783be2e5594d061b81db9e1c443f80fbd7ad697817f` |
| `src/selection.rs` (indexed, as timed — before the located count) | `eb5bf03c26af4938d0420232bd9d985aa42d97b6b0eda07e01745d5567e83085` |
| `src/selection.rs` (pre-index, saved as `/root/selection-pre-index.rs`) | `8e88fb1065c87abc48de2ad0343429897057150dbf7efe3a0ad6486c8951a903` |
| `tests/policy.rs` (final) | `d64230e192d407796a082cd743bd147993ba45c2175ef1a97dc0b09f50f1edce` |
| `tests/policy.rs` (as timed) | `a0a68fb6cb8c5f80a5122cd525219950ad459ad540dd8429f303ee018ea75cf1` |
| `docs/evidence/2026-11-01-ct104-selection-located-full.log` | `157d89142640821dfb7da7f50e82d801aee8242ecc3dfbbf84dc3e9f1a03527e` |
| `docs/evidence/2026-11-01-ct104-selection-located-mutation.log` | `2e470a20b8bf9657dcd0b0e2c08a64bb63973aff9cf6946c0944624cf2a9bbca` |
| `docs/evidence/2026-11-01-ct104-selection-index-full.log` | `199e87a40949f561c13cc3a7149b9bc5c86958721ae5dd29a11bfead439d3bd4` |
| `…-new-sparse.log` | `12463b83b6d7574df63f4e96ec3b1e64b6041777916ed51f42df9f45f57e1bf4` |
| `…-old-policy.log` | `52d717c28f2fc4b233a99edc8995cdb22be91ed701456f038b93736999f66698` |
| `…-old-sparse.log` | `db130bb10baf560d1aa4930e0fd51b1ecaeaf7da01ddbbcafd4b5ba067a8b8c0` |

## What was not done

- No commit, no push, no branch, no worktree. The checkout is still at
  `0f51792 phase3: advisory selection beyond the oldest contiguous prefix` with uncommitted
  changes only.
- No unrelated optimisation: the run index is scoped to one run of one `select` call, and the
  search still tries every window rather than pruning by a heuristic. The counts, exactly: the
  search examines O(R²) windows; each window is decided by a constant-time contiguity question;
  a window that passes it is then read once over its own length (groups, coverage, the summary)
  and once over the live blocks (a block-extent scan), so a run whose every window passes that
  question and yields no span costs O(R³ + R²·B) in run length R and block count B. What the
  index removed is the history factor H from behind each window — the `items().iter().filter`
  scan and the `members(group)` scans — not the run-length factors, which are the deliberate
  price of a local refusal. The sparse fixture is the cheap case: its windows are refused by the
  contiguity question alone, so it costs the window count.
- `clippy` and `fmt` were not re-run: neither is a gate in this repository, and the previous
  slice's `clippy` named only pre-existing warnings in `tests/durable.rs`,
  `tests/conformance.rs` and `tests/lifecycle.rs`.
- Partial overlap of a restored block is still left to the kernel, and restating a pin as a
  pinned cover is still deferred; both are unchanged by this round.

## What follows

`2026-11-01-ct104-selection-stale-view.md` comes next: it adds one per-message refusal in
`candidate` for material the accounting has already dropped, which a view issued before an
omission can still show, and corrects the independent-commit fixture to carry rather than
restate. Where the two disagree about the selector's refusals, that document is current.

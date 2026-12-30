# folder

`folder` is a transactional, crash-recoverable context kernel for LLM hosts: a `std`-only,
zero-dependency Rust library (`folder-core`) that owns history epochs, bounded views, scoped
capabilities, reversible block lifecycles, leading-zone summary rendering, and durable
file-backed journaling. [folder-oc2](https://github.com/gmnstr/folder-oc2) is its working
OpenCode 2 client. Provenance and attribution are in [Credits](#credits).

## What it is

`folder-core` is a `std`-only Rust library with no dependencies (the `[dependencies]` table
in `Cargo.toml` is empty). It keeps an authoritative history and the views a model was
shown. A host proposes that a run of messages be replaced by a summary; the kernel accepts
only if every message in the run is still accounted for. Accepted changes are committed
transactionally to a journal that can be recovered after a crash. The kernel calls no model
and no provider, and it never generates summaries. The host writes the summaries and chooses
when to fold. The advisory modules — selection, rollups, discovery, retrieval, budgeting
and settings — are pure: they propose, they do not accept.

## Status

**Experimental / pre-1.0, verification-first.** Core transactional semantics, file-backed
persistence, and reversible lifecycles are implemented and tested; public API hardening,
multi-writer store locking, and automatic journal checkpointing remain open.

`v0.1.0` is a library only: there is no service and no wire protocol in this crate. The
public API may change before 1.0.

## Core ideas

- **Epochs.** A history belongs to an epoch. A rewrite opens a new epoch, and a reference
  from an older epoch never binds again. Capabilities (`MsgRef` / `BlockRef`) are scoped
  to `(store, incarnation, epoch)`: a reference minted elsewhere never binds here.
- **Views.** A view is the ordered set of messages presented to a model, bound to the epoch
  and history revision it was cut from. References name messages in a view. Display
  labels such as `m00001` are never references. The presentation lease is bounded:
  at most `MAX_RETAINED_VIEWS = 8` views are retained, oldest first.
- **Commits.** `prepare` is pure: it checks a proposal as a candidate and changes nothing.
  `accept` then revalidates that exact candidate against the history and revisions it
  claims and commits it atomically, at most once — so a host cannot commit bytes the
  kernel did not produce.
- **Blocks.** `Op::FoldRange` replaces a declared range with one summary block (rollup
  folds child blocks the same way). Each covered message is retained, covered by a block,
  or omitted with a reason. A block's lifecycle is reversible: `Op::Restore` (after the
  host has exposed the full-depth material), `Op::Refold`, `Op::Unfold`, and
  `Op::Decompose` (atomically replacing one block with caller-named parts, with an
  optional `copy_of` source), plus structural `Op::Exclude` for a single message.
- **Leading-zone rendering.** `Kernel::render` emits summaries in one leading,
  append-ordered zone (ascending `BlockId` / commit order) ahead of all unfolded verbatim
  messages — see the example below. A block's `at` is provenance metadata naming the
  earliest message it currently covers, not its render position.
- **Recall.** Original messages stay in the history. Reading a summary back
  (`retrieval::block`) shows what it stands for without changing accepted state.

## Example

The program below compiles against v0.1.0 and prints the output after it.

```rust
use folder_core::history::History;
use folder_core::journal::Host;
use folder_core::kernel::{AcceptOutcome, Disposition, FoldRange, Op, ProposalDef, Rendered};
use folder_core::tiers::SUMMARY;
use folder_core::{MsgId, ProposalId};

fn main() {
    // 1. The authoritative history: five messages, in order.
    let mut history = History::new();
    for i in 1..=5 {
        history.append(format!("message {i}"));
    }

    // 2. A host wraps the history, the kernel and an in-memory journal (the in-memory reference host).
    let mut host = Host::bootstrap(history).expect("bootstrap");

    // 3. The view is the ordered set of messages the model was shown.
    let view_id = host.kernel.issue_view(&host.history).expect("view");
    let view = host.kernel.view(view_id).expect("view");
    let start = view.msg_ref_at(1).expect("message 2").into();
    let end = view.msg_ref_at(3).expect("message 4").into();

    // 4. Propose one summary for messages 2 to 4; messages 1 and 5 stay verbatim.
    let ids: Vec<MsgId> = host.history.items().iter().map(|m| m.id).collect();
    let dispositions = ids
        .iter()
        .enumerate()
        .map(|(at, &id)| if (1..=3).contains(&at) { Disposition::cover(id, 0) } else { Disposition::retain(id) })
        .collect();
    let proposal = ProposalDef {
        id: ProposalId(1),
        base_view: view_id,
        ops: vec![Op::FoldRange {
            range: FoldRange { start, end },
            children: vec![],
            summary: "messages 2 to 4, summarised by the host".to_string(),
            tier: SUMMARY,
        }],
        dispositions,
    };

    // 5. Prepare checks the proposal and changes nothing; accept commits it atomically.
    let prepared = host.kernel.prepare(&host.history, proposal).expect("prepare");
    let (outcome, durable) = host.accept(&prepared).expect("accept");
    assert!(matches!(outcome, AcceptOutcome::Committed { .. }));
    println!("committed, durable at {durable:?}");

    // 6. The model-visible rendering of the committed state.
    for item in host.kernel.render(&host.history).expect("render") {
        match item {
            Rendered::Message { content, .. } => println!("verbatim: {content}"),
            Rendered::Summary { summary, covers, .. } => {
                println!("summary of {} messages: {summary}", covers.len())
            }
        }
    }
}
```

Output:

```text
committed, durable at Some(CommitRev(1))
summary of 3 messages: messages 2 to 4, summarised by the host
verbatim: message 1
verbatim: message 5
```

## Using it

`folder` is not on crates.io. Depend on the git tag:

```toml
[dependencies]
folder-core = { git = "https://github.com/gmnstr/folder", tag = "v0.1.0" }
```

Build and test with the plain Cargo commands:

```sh
cargo test
```

`cargo test` runs the unit tests, integration suites and doctests, with no network access,
extra tool or environment variable. Test counts quoted in prose elsewhere are not the
gate — run the commands. The full verification, including Lean and the container run, is
in [docs/verification.md](docs/verification.md).

## Formal model

`docs/evidence/acp-formal-2026-11-03` holds a Lean 4 formalization of the abstract
block/frontier/reconciliation transitions, including acceptance, reconciliation and
decomposition. Its recorded axiom audit allows only `propext` and `Quot.sound`. It does
not cover `prepare`, views, epochs (including epochs as recovery uses them), or the disk
store, nor reference fences, base views, `check_recoverable`, or the presentation lease;
tests check those. Its cost theorems bound work per decomposition, not time. It proves facts about the
model, not about the Rust code. The Lean toolchain (`lake`) is not installed on every
verification host; [docs/verification.md](docs/verification.md) records where it runs.

## Module map

| Module | What it does |
| --- | --- |
| `history` | Authoritative history: append, grouped append, rewrite |
| `kernel` | Views, references, prepare/accept/reconcile, accounting, render |
| `identity` | Store and incarnation identity, recovery fencing |
| `journal` | Typed log, recovery, and the `Host` commit boundary |
| `store` | File-backed store: canonical codec, CRC frames, rollback floor. Its on-disk magic tags (`ACPTXNLG`, `ACPF`, `ACPTXNFL`) are frozen wire/disk compatibility tags, not active product names; see [docs/durable-store.md](docs/durable-store.md) |
| `policy`, `selection`, `economic` | Advisory choice of what to fold (pure) |
| `budget`, `tiers`, `settings` | Token estimates (`CharsPerToken` at `div_ceil(4)`), tier arithmetic, and typed host settings. The kernel has no built-in policy defaults: a caller constructs the whole `Settings` value — there is no `Settings::default()` |
| `retrieval`, `discovery` | Read-only views of what a summary stands for and what is disclosed. `Scope::Retired` discovery is deferred and refused (`Error::Unsupported`) |
| `reestablish` | Re-establish a detached fold after the history has been appended to |

Each module is described, with the tests that pin its rules, in [docs/api.md](docs/api.md).

## Limits

- **No semantic summary verification.** Summaries are untrusted host/model-authored data;
  the kernel checks structure and provenance only. It generates no summary, and token
  estimates are advisory (`Estimator` / `CharsPerToken`) — they never decide acceptance.
- A view is a binding to the messages presented, not a copy of the bytes the model saw.
- **Host-owned obligations.** Recovery writes nothing. The host must mint a fresh
  incarnation on restart (view ids do not survive a restart as capabilities), advance the
  external rollback floor only after a commit is durable, and expose `Depth::Full`
  material before recording `Op::Restore`.
- **Single-writer store, no authentication.** `folder` assumes one writer per journal.
  The file store takes an advisory `flock` on a sidecar file: that covers one host and one
  mount, and it does not stop a writer that opens the journal directly. CRC-32 and
  structural equality detect corruption and drift, not a malicious writer — there is no
  cryptographic authentication.
- **Trusted-assembler surface.** `State`, `Host`, and `Log` expose public
  fields/constructors for testing and assembly; fencing closes accidental reuse, not
  deliberate forgery.
- **Honest durability boundary.** Crash safety is established by real-filesystem
  truncation/abort tests and injected write/sync faults, not hardware power-loss testing
  (`dm-flakey` / power cuts).
- Store identity is caller-supplied. `Kernel::new` and `Host::bootstrap` use fixed identities,
  so two stores made that way can exchange references.
- **Deferred.** `Scope::Retired` discovery (refused, above), multi-span selection in one
  call, pinned-cover restatement, multi-writer store locking, and automatic store
  compaction. Journal checkpointing is manual (`Journal::compact`).

The full list, with the reasons, is in [docs/api.md](docs/api.md#explicit-limits).

## Credits

`folder` was formerly named `acp-rust`. Its design comes from
[billion-context](https://github.com/ranxianglei/billion-context) and its kernel,
[acp-kernel](https://github.com/ranxianglei/acp-kernel). The contract in
[docs/contract.md](docs/contract.md) was derived from the behaviour of `acp-kernel` 0.0.170.
No TypeScript source is translated or copied. `acp-kernel` is MIT-licensed with an
additional attribution term requiring visible attribution, with a link to
[billion-context](https://github.com/ranxianglei/billion-context), on product surfaces —
this Credits section is that attribution for `folder`. `folder`'s [NOTICE](NOTICE) carries
only `Copyright 2026 Daniel Lindqvist`; for the MIT License and Additional Term text, see
upstream [billion-context](https://github.com/ranxianglei/billion-context) (or
`folder-oc2/NOTICE` in the OpenCode 2 client repository) and check that licence if you
build on both.

## Contributing and licence

Open an issue before a pull request, and see [CONTRIBUTING.md](CONTRIBUTING.md).
Report security problems privately, as described in [SECURITY.md](SECURITY.md).

Apache License 2.0. See [LICENSE](LICENSE) and [NOTICE](NOTICE).

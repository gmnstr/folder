# folder

folder is a transactional context kernel. [folder-oc2](https://github.com/gmnstr/folder-oc2) is its working
OpenCode 2 client. The design was battle-tested in the
billion-context fork.

## What it is

`folder-core` is a Rust library with no dependencies. It keeps an authoritative history and the
views a model was shown. A host proposes that a run of messages be replaced by a summary;
the kernel accepts only if every message in the run is still accounted for. Accepted
changes go to a log that can be recovered. The kernel calls no model and no provider. The
host writes the summaries and chooses when to fold.

## Status

v0.1.0 is the first public release. It is a library only: there is no service, no wire
protocol and no general ACP claim. The API may change before 1.0.

## Core ideas

- **Epochs.** A history belongs to an epoch. A rewrite opens a new epoch, and a reference
  from an older epoch never binds again.
- **Views.** A view is the ordered set of messages presented to a model, bound to the epoch
  and history revision it was cut from. References name messages in a view. Display
  labels such as `m00001` are never references.
- **Commits.** A proposal is prepared, which checks it and changes nothing, and then
  accepted atomically. Acceptance re-derives the change from the history, so a host cannot
  commit bytes the kernel did not produce.
- **Blocks.** A fold replaces a declared range with one summary block. Each covered message
  is retained, covered by a block, or omitted with a reason. Blocks can be restored,
  refolded, unfolded, and rolled up one tier.
- **Recall.** Original messages stay in the history. Reading a summary back (`retrieval`)
  shows what it stands for without changing accepted state.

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

    // 2. A host wraps the history, the kernel and an in-memory durable log.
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
verbatim: message 1
summary of 3 messages: messages 2 to 4, summarised by the host
verbatim: message 5
```

## Using it

folder is not on crates.io. Depend on the git tag:

```toml
[dependencies]
folder-core = { git = "https://github.com/gmnstr/folder", tag = "v0.1.0" }
```

Build and test with the plain Cargo commands:

```sh
cargo test
```

`cargo test` runs the unit tests, integration suites and doctests, with no network access,
extra tool or environment variable. The full verification, including Lean and the
container run, is in [docs/verification.md](docs/verification.md).

## Formal model

`docs/evidence/acp-formal-2026-11-03` holds a Lean 4 formalization of the kernel transitions,
including acceptance, reconciliation and decomposition. Its recorded axiom audit allows
only `propext` and `Quot.sound`. It does not cover `prepare`, reference fences, base views,
epochs as recovery uses them, `check_recoverable`, or the presentation lease; tests check
those. Its cost theorems bound work per decomposition, not time. It proves facts about the
model, not about the Rust code. [REPORT.md](REPORT.md) lists which claim is discharged by which test or theorem.

## Module map

| Module | What it does |
| --- | --- |
| `history` | Authoritative history: append, grouped append, rewrite |
| `kernel` | Views, references, prepare/accept/reconcile, accounting, render |
| `identity` | Store and incarnation identity, recovery fencing |
| `journal` | Typed log, recovery, and the `Host` commit boundary |
| `store` | File-backed store: canonical codec, CRC frames, rollback floor |
| `policy`, `selection`, `economic` | Advisory choice of what to fold (pure) |
| `budget`, `tiers`, `settings` | Token estimates, tier arithmetic, and host settings with no defaults |
| `retrieval`, `discovery` | Read-only views of what a summary stands for and what is disclosed |
| `reestablish` | Re-establish a detached fold after the history has been appended to |

Each module is described, with the tests that pin its rules, in [docs/api.md](docs/api.md).

## Limits

- The kernel stores metadata and summaries that the host writes. It generates no summary
  and counts no tokens for the model.
- A view is a binding to the messages presented, not a copy of the bytes the model saw.
- Recovery writes nothing, and the host must supply a fresh incarnation on restart. View
  ids do not survive a restart as capabilities.
- The file store takes an advisory `flock` on a sidecar file. That covers one host and one
  mount, and it does not stop a writer that opens the journal directly. There is no
  authentication: CRC-32 detects damage, it does not stop a forged history.
- Power-loss behaviour is argued from the write ordering, not measured. Failed writes are
  tested with injected faults.
- Store identity is caller-supplied. `Kernel::new` and `Host::bootstrap` use fixed identities,
  so two stores made that way can exchange references. Compaction is manual.

The full list, with the reasons, is in [docs/api.md](docs/api.md#explicit-limits).

## Credits

folder was formerly named acp-rust. Its design comes from
[billion-context](https://github.com/ranxianglei/billion-context) and its kernel,
[acp-kernel](https://github.com/ranxianglei/acp-kernel). The contract in `docs/contract.md` was derived from the behaviour of acp-kernel 0.0.170. No
TypeScript source is translated or copied. acp-kernel is MIT-licensed with an extra
attribution term; check that licence if you build on both.

## Contributing and licence

Open an issue before a pull request, and see [CONTRIBUTING.md](CONTRIBUTING.md). The
roadmap is in [docs/roadmap.md](docs/roadmap.md).
Report security problems privately, as described in [SECURITY.md](SECURITY.md).

Apache License 2.0. See [LICENSE](LICENSE) and [NOTICE](NOTICE).

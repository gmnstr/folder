//! Retrieval of a block that holds both child summaries and direct messages.
//!
//! The shape: eight messages. Two leaf children, `A` over messages 2-3 and `B` over
//! messages 5-6, are folded into one parent. Messages 1, 4, 7 and 8 are direct
//! sources of the parent, so the parent's material interleaves its direct messages
//! with its children: one before the first child, one between the children, and two
//! after the second.
//!
//! `Depth::OneTierUp` shows direct messages verbatim and each child as one summary
//! line at the child's position. `Depth::Full` shows every message the parent
//! stands for, in sequence order, with no summary lines.

use folder_core::history::History;
use folder_core::kernel::{AcceptOutcome, Disposition, FoldRange, Kernel, Op, ProposalDef};
use folder_core::retrieval::{self, Depth, Retrieved};
use folder_core::tiers;
use folder_core::{BlockId, MsgId, ProposalId};

const CONTENT: [&str; 8] = [
    "one direct before",
    "two inside alpha",
    "three inside alpha",
    "four direct between",
    "five inside bravo",
    "six inside bravo",
    "seven direct after",
    "eight direct after",
];

const ALPHA: &str = "alpha leaf summary";
const BRAVO: &str = "bravo leaf summary";
const PARENT: &str = "mixed parent summary";

fn hist() -> History {
    let mut h = History::new();
    for content in CONTENT {
        h.append(content.to_string());
    }
    h
}

/// Commit a leaf over the inclusive message positions `first..=last`, carrying every
/// other message, and return the new block.
fn commit_leaf(kernel: &mut Kernel, h: &History, proposal: u64, first: usize, last: usize, summary: &str) -> BlockId {
    let v = kernel.issue_view(h).expect("view");
    let view = kernel.view(v).expect("view");
    let op = Op::FoldRange {
        range: FoldRange {
            start: view.msg_ref_at(first).expect("start").into(),
            end: view.msg_ref_at(last).expect("end").into(),
        },
        children: vec![],
        summary: summary.to_string(),
        tier: tiers::SUMMARY,
    };
    let dispositions = h
        .items()
        .iter()
        .enumerate()
        .map(|(i, m)| if (first..=last).contains(&i) { Disposition::cover(m.id, 0) } else { Disposition::carry(m.id) })
        .collect();
    let def = ProposalDef { id: ProposalId(proposal), base_view: v, ops: vec![op], dispositions };
    let prepared = kernel.prepare(h, def).expect("leaf prepared");
    match kernel.accept(h, &prepared).expect("leaf accepted") {
        AcceptOutcome::Committed { blocks, .. } => blocks[0],
        other => panic!("expected a commit, got {other:?}"),
    }
}

/// The parent: direct sources at positions 0, 3, 6, 7, children `alpha` and `bravo`
/// consumed in place. Messages under the children carry their accepted coverage.
fn commit_parent(kernel: &mut Kernel, h: &History, alpha: BlockId, bravo: BlockId) -> BlockId {
    let v = kernel.issue_view(h).expect("view");
    let view = kernel.view(v).expect("view");
    let direct = [0usize, 3, 6, 7];
    let sources = direct.iter().map(|i| view.msg_ref_at(*i).expect("direct ref")).collect();
    let op = Op::Fold { sources, children: vec![alpha, bravo], summary: PARENT.to_string(), tier: tiers::ROLLUP };
    let dispositions = h
        .items()
        .iter()
        .enumerate()
        .map(|(i, m)| if direct.contains(&i) { Disposition::cover(m.id, 0) } else { Disposition::carry(m.id) })
        .collect();
    let def = ProposalDef { id: ProposalId(3), base_view: v, ops: vec![op], dispositions };
    let prepared = kernel.prepare(h, def).expect("parent prepared");
    match kernel.accept(h, &prepared).expect("parent accepted") {
        AcceptOutcome::Committed { blocks, .. } => blocks[0],
        other => panic!("expected a commit, got {other:?}"),
    }
}

/// A kernel whose only accepted block is the mixed parent, with its two children
/// retired into it.
fn fixture() -> (Kernel, History, BlockId, BlockId, BlockId) {
    let h = hist();
    let mut kernel = Kernel::new(&h);
    let alpha = commit_leaf(&mut kernel, &h, 1, 1, 2, ALPHA);
    let bravo = commit_leaf(&mut kernel, &h, 2, 4, 5, BRAVO);
    let parent = commit_parent(&mut kernel, &h, alpha, bravo);
    (kernel, h, alpha, bravo, parent)
}

fn ids(positions: &[usize]) -> Vec<MsgId> {
    let h = hist();
    positions.iter().map(|i| h.items()[*i].id).collect()
}

#[test]
fn one_tier_up_interleaves_direct_messages_and_child_summaries_in_position() {
    let (kernel, h, alpha, bravo, parent) = fixture();
    let got: Retrieved = retrieval::block(&kernel, &h, parent, Depth::OneTierUp).expect("the parent is active");

    assert_eq!(got.block, parent);
    assert_eq!(got.tier, tiers::ROLLUP);
    assert_eq!(
        got.lines,
        vec![
            CONTENT[0].to_string(),
            format!("{}: {}", alpha.0, ALPHA),
            CONTENT[3].to_string(),
            format!("{}: {}", bravo.0, BRAVO),
            CONTENT[6].to_string(),
            CONTENT[7].to_string(),
        ],
        "a direct message before a child, between two children and after both, \
         each child as one line at its own position"
    );
    assert_eq!(got.covers, ids(&[0, 1, 2, 3, 4, 5, 6, 7]), "every message the parent stands for, in order");
}

#[test]
fn full_reads_every_message_in_sequence_order_with_no_summary_lines() {
    let (kernel, h, _alpha, _bravo, parent) = fixture();
    let got = retrieval::block(&kernel, &h, parent, Depth::Full).expect("the parent is active");

    assert_eq!(got.tier, tiers::ROLLUP);
    assert_eq!(got.lines, CONTENT.iter().map(|c| c.to_string()).collect::<Vec<_>>());
    assert_eq!(got.covers, ids(&[0, 1, 2, 3, 4, 5, 6, 7]));
}

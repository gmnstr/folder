//! Rust-side calibration for the v1 checkpoint of AcpFormal (acp-rust `feat/kernel-reversible-lifecycle` @ a981479).
//! This is a historical baseline: the calibration target for v2 and later is the snapshot hashed in
//! REPORT.md §*Executed Rust correspondence*, not this commit.
//! Copy into acp-rust/tests/ and run `cargo test --test probes_calibration`.
//! Message n in AcpFormal is `message n+1` here.

use acp_txn::history::History;
use acp_txn::identity::{recover, RecoveryPoint};
use acp_txn::journal::{Host, RecoverError};
use acp_txn::kernel::{OmitReason, 
    AcceptOutcome, Block, BlockStatus, Defect, Disposition, Fault, FoldRange, Op, ProposalDef, RangeError,
    RefError, Rendered, Retirement, View,
};
use acp_txn::retrieval::{self, Depth};
use acp_txn::{BlockId, Incarnation, MsgId, ProposalId, RollbackSeq, Seq, StoreId, ViewId};

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

fn hist(n: usize) -> History {
    let mut h = History::new();
    for i in 0..n {
        h.append(format!("message {}", i + 1));
    }
    h
}

fn def(id: u64, base: ViewId, ops: Vec<Op>, dispositions: Vec<Disposition>) -> ProposalDef {
    ProposalDef { id: ProposalId(id), base_view: base, ops, dispositions }
}

fn carry_all(h: &History) -> Vec<Disposition> {
    h.items().iter().map(|m| Disposition::carry(m.id)).collect()
}

fn retain_all(h: &History) -> Vec<Disposition> {
    h.items().iter().map(|m| Disposition::retain(m.id)).collect()
}

fn cover_with(h: &History, covered: &[MsgId]) -> Vec<Disposition> {
    h.items()
        .iter()
        .map(|m| if covered.contains(&m.id) { Disposition::cover(m.id, 0) } else { Disposition::retain(m.id) })
        .collect()
}

fn range_op(view: &View, start: usize, end: usize, summary: &str, tier: u8) -> Op {
    Op::FoldRange {
        range: FoldRange {
            start: view.msg_ref_at(start).expect("start ref").into(),
            end: view.msg_ref_at(end).expect("end ref").into(),
        },
        children: vec![],
        summary: summary.to_string(),
        tier,
    }
}

/// Fold one view span, covering exactly the messages it names.
fn commit_range(host: &mut Host, h: &History, proposal: u64, start: usize, end: usize, summary: &str) -> BlockId {
    let covered: Vec<MsgId> = h.items()[start..=end].iter().map(|m| m.id).collect();
    let view = host.kernel.issue_view(h).expect("view");
    let op = range_op(host.kernel.view(view).expect("view"), start, end, summary, 1);
    let p = host.kernel.prepare(h, def(proposal, view, vec![op], cover_with(h, &covered))).expect("prepared");
    match host.kernel.accept(h, &p).expect("accepted") {
        AcceptOutcome::Committed { blocks, .. } => blocks[0],
        other => panic!("expected a commit, got {other:?}"),
    }
}

/// Folds one parent that declares `inner` as its child, around the child's
/// material: messages 0, 3 and 4 are direct sources and 1..=2 are the child's,
/// carried to the parent. Returns the parent.
fn fold_around_child(host: &mut Host, h: &History, proposal: u64, inner: BlockId, summary: &str) -> BlockId {
    let view = host.kernel.issue_view(h).expect("view");
    let refs: Vec<_> =
        [0usize, 3, 4].iter().map(|&i| host.kernel.view(view).unwrap().msg_ref_at(i).unwrap()).collect();
    let dispositions: Vec<Disposition> = h
        .items()
        .iter()
        .enumerate()
        .map(|(i, m)| if (1..=2).contains(&i) { Disposition::carry(m.id) } else { Disposition::cover(m.id, 0) })
        .collect();
    let op = Op::Fold { sources: refs, children: vec![inner], summary: summary.to_string(), tier: 1 };
    let p = host.kernel.prepare(h, def(proposal, view, vec![op], dispositions)).expect("prepared");
    let AcceptOutcome::Committed { blocks, .. } = host.kernel.accept(h, &p).expect("accepted") else { panic!("commit") };
    blocks[0]
}

/// Commit a block-action proposal that keeps every current disposition.
fn commit_action(host: &mut Host, h: &History, proposal: u64, op: Op) -> Result<AcceptOutcome, Fault> {
    let view = host.kernel.issue_view(h).expect("view");
    let p = host.kernel.prepare(h, def(proposal, view, vec![op], carry_all(h)))?;
    host.kernel.accept(h, &p)
}

fn restore_op(host: &Host, block: BlockId) -> Op {
    Op::Restore { block: host.kernel.block_ref(block).expect("live block") }
}

fn unfold_op(host: &Host, block: BlockId) -> Op {
    Op::Unfold { block: host.kernel.block_ref(block).expect("live block") }
}

fn refold_op(host: &Host, block: BlockId, summary: &str, tier: Option<u8>) -> Op {
    Op::Refold { block: host.kernel.block_ref(block).expect("live block"), summary: summary.to_string(), tier }
}

fn restore(host: &mut Host, h: &History, proposal: u64, block: BlockId) -> Result<AcceptOutcome, Fault> {
    let r = host.kernel.block_ref(block).expect("live block");
    commit_action(host, h, proposal, Op::Restore { block: r })
}

fn unfold(host: &mut Host, h: &History, proposal: u64, block: BlockId) -> Result<AcceptOutcome, Fault> {
    let r = host.kernel.block_ref(block).expect("live block");
    commit_action(host, h, proposal, Op::Unfold { block: r })
}

fn refold(host: &mut Host, h: &History, proposal: u64, block: BlockId, summary: &str, tier: Option<u8>) -> Result<AcceptOutcome, Fault> {
    let r = host.kernel.block_ref(block).expect("live block");
    commit_action(host, h, proposal, Op::Refold { block: r, summary: summary.to_string(), tier })
}

fn block_of(host: &Host, id: BlockId) -> Block {
    host.kernel.state().blocks.get(&id).expect("block").clone()
}

fn covers_of(host: &Host, block: BlockId) -> Vec<MsgId> {
    let mut out: Vec<MsgId> =
        host.kernel.state().accounting.iter().filter(|(_, a)| a.cover == Some(block)).map(|(m, _)| *m).collect();
    out.sort();
    out
}

fn text(host: &Host, h: &History) -> String {
    host.kernel
        .render(h)
        .expect("legal projection")
        .iter()
        .map(|r| match r {
            Rendered::Message { content, .. } => content.clone(),
            Rendered::Summary { summary, .. } => summary.clone(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn summaries(host: &Host, h: &History) -> Vec<BlockId> {
    host.kernel
        .render(h)
        .expect("legal projection")
        .iter()
        .filter_map(|r| match r {
            Rendered::Summary { block, .. } => Some(*block),
            Rendered::Message { .. } => None,
        })
        .collect()
}

// ---------------------------------------------------------------------------
// restore and refold

fn commit_d(host: &mut Host, h: &History, proposal: u64, ops: Vec<Op>, d: Vec<Disposition>) -> AcceptOutcome {
    let view = host.kernel.issue_view(h).expect("view");
    let p = host.kernel.prepare(h, def(proposal, view, ops, d)).expect("prepared");
    host.kernel.accept(h, &p).expect("accepted")
}

fn ids(h: &History) -> Vec<MsgId> {
    h.items().iter().map(|m| m.id).collect()
}

fn with(h: &History, set: &[(usize, Disposition)]) -> Vec<Disposition> {
    let ids = ids(h);
    ids.iter()
        .enumerate()
        .map(|(i, &m)| set.iter().find(|(j, _)| *j == i).map(|(_, d)| d.clone()).unwrap_or(Disposition::carry(m)))
        .collect()
}

#[test]
fn case0_i6_two_positions_and_none() {
    let h = hist(3);
    let i = ids(&h);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let view = host.kernel.issue_view(&h).unwrap();
    let op = range_op(host.kernel.view(view).unwrap(), 0, 1, "pair", 1);
    let d = vec![Disposition::pinned_cover(i[0], 0), Disposition::cover(i[1], 0), Disposition::omit(i[2], OmitReason::PolicyBudget)];
    let p = host.kernel.prepare(&h, def(1, view, vec![op], d)).unwrap();
    host.kernel.accept(&h, &p).unwrap();
    assert_eq!(text(&host, &h), "message 1\npair");
}

#[test]
fn case1_omit_fold_unfold_exposes() {
    let h = hist(3);
    let i = ids(&h);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    commit_d(&mut host, &h, 1, vec![], with(&h, &[(0, Disposition::omit(i[0], OmitReason::PolicyBudget)), (1, Disposition::retain(i[1])), (2, Disposition::retain(i[2]))]));
    assert_eq!(text(&host, &h), "message 2\nmessage 3");
    let b = commit_range(&mut host, &h, 2, 0, 1, "pair");
    assert_eq!(text(&host, &h), "pair\nmessage 3");
    unfold(&mut host, &h, 3, b).unwrap();
    assert_eq!(text(&host, &h), "message 1\nmessage 2\nmessage 3");
}

#[test]
fn case2_nested_unfold_does_not_restore_child() {
    let h = hist(5);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let child = commit_range(&mut host, &h, 1, 1, 2, "inner");
    assert_eq!(text(&host, &h), "message 1\ninner\nmessage 4\nmessage 5");
    let parent = fold_around_child(&mut host, &h, 2, child, "outer");
    assert_eq!(text(&host, &h), "outer");
    unfold(&mut host, &h, 3, parent).unwrap();
    assert_eq!(text(&host, &h), "message 1\nmessage 2\nmessage 3\nmessage 4\nmessage 5");
}

fn case3(span_end: usize) -> (String, String) {
    let h = hist(3);
    let i = ids(&h);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    commit_d(&mut host, &h, 1, vec![], with(&h, &[(0, Disposition::omit(i[0], OmitReason::PolicyBudget)), (1, Disposition::retain(i[1])), (2, Disposition::retain(i[2]))]));
    let b = commit_range(&mut host, &h, 2, 0, span_end, "s");
    commit_d(&mut host, &h, 3, vec![], with(&h, &[(0, Disposition::retain(i[0]))]));
    let before = text(&host, &h);
    unfold(&mut host, &h, 4, b).unwrap();
    (before, text(&host, &h))
}

#[test]
fn case3_explicit_retain_survives_unfold() {
    assert_eq!(case3(1), ("message 1\ns\nmessage 3".into(), "message 1\nmessage 2\nmessage 3".into()));
    assert_eq!(case3(0), ("message 1\nmessage 2\nmessage 3".into(), "message 1\nmessage 2\nmessage 3".into()));
}

#[test]
fn case4_fold_admits_partial_coverage() {
    let h = hist(2);
    let i = ids(&h);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let view = host.kernel.issue_view(&h).unwrap();
    let refs: Vec<_> = (0..2).map(|k| host.kernel.view(view).unwrap().msg_ref_at(k).unwrap()).collect();
    let op = Op::Fold { sources: refs, children: vec![], summary: "pair".into(), tier: 1 };
    let d = vec![Disposition::omit(i[0], OmitReason::PolicyBudget), Disposition::cover(i[1], 0)];
    let p = host.kernel.prepare(&h, def(1, view, vec![op], d)).unwrap();
    let AcceptOutcome::Committed { blocks, .. } = host.kernel.accept(&h, &p).unwrap() else { panic!() };
    assert_eq!(block_of(&host, blocks[0]).sources.len(), 2);
    assert_eq!(text(&host, &h), "pair");
    unfold(&mut host, &h, 2, blocks[0]).unwrap();
    assert_eq!(text(&host, &h), "message 2");
}

#[test]
fn case5_establishment_construction_is_accepted() {
    let h = hist(4);
    let i = ids(&h);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let b1 = commit_range(&mut host, &h, 1, 0, 1, "first");
    commit_d(&mut host, &h, 2, vec![], with(&h, &[(1, Disposition::retain(i[1]))]));
    let view = host.kernel.issue_view(&h).unwrap();
    let op = range_op(host.kernel.view(view).unwrap(), 1, 2, "second", 1);
    let p = host.kernel.prepare(&h, def(3, view, vec![op], with(&h, &[(1, Disposition::cover(i[1], 0)), (2, Disposition::cover(i[2], 0))]))).unwrap();
    let AcceptOutcome::Committed { blocks, .. } = host.kernel.accept(&h, &p).unwrap() else { panic!() };
    let b2 = blocks[0];
    assert_eq!(text(&host, &h), "first\nsecond\nmessage 4");
    let ops = vec![unfold_op(&host, b1), unfold_op(&host, b2)];
    commit_d(&mut host, &h, 4, ops, with(&h, &[(1, Disposition::omit(i[1], OmitReason::PolicyBudget))]));
    assert_eq!(text(&host, &h), "message 1\nmessage 3\nmessage 4");
}

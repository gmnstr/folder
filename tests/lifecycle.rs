//! Reversible lifecycle: restore, refold, unfold, nested consumption, coverage
//! carry-over, and the identity contract a restart must satisfy.
//!
//! These tests are the ones that decide whether the kernel is *reversible*: they
//! pin lifecycle transitions without moving block identity, that a block
//! which has been replaced by a better summary still answers the same reference,
//! that sequential independent folds keep earlier coverage, and that a recovered
//! host cannot hand a dead instruction back to a live model.

use folder_core::history::History;
use folder_core::identity::{recover, RecoveryPoint};
use folder_core::journal::{Host, RecoverError};
use folder_core::kernel::{
    AcceptOutcome, Block, BlockStatus, Defect, Disposition, Fault, FoldRange, OmitReason, Op, ProposalDef, RangeError,
    ProjectionError, RefError, Rendered, Retirement, View,
};
use folder_core::retrieval::{self, Depth};
use folder_core::{BlockId, Incarnation, MsgId, ProposalId, RollbackSeq, Seq, StoreId, ViewId};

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

#[test]
fn exclusion_is_atomic_and_blocks_verbatim_and_declared_provenance() {
    let h = hist(3);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let excluded = h.items()[0].id;
    let block = commit_range(&mut host, &h, 1, 0, 1, "old summary");
    let view = host.kernel.issue_view(&h).unwrap();
    let message = host.kernel.view(view).unwrap().msg_ref_at(0).unwrap();
    let exclude = Op::Exclude { message: message.clone() };
    let dispositions: Vec<_> = h.items().iter().map(|m| {
        if m.id == excluded { Disposition::omit(m.id, OmitReason::PolicyBudget) } else { Disposition::carry(m.id) }
    }).collect();
    let invalid = host.kernel.prepare(&h, def(2, view, vec![exclude.clone()], dispositions.clone())).unwrap();
    let before = host.kernel.state().clone();
    assert!(matches!(host.kernel.accept(&h, &invalid), Err(Fault::Projection(ProjectionError::ExcludedProvenance { block: b, msg })) if b == block && msg == excluded));
    assert_eq!(*host.kernel.state(), before, "rejection must roll back the entire transaction");

    let unfold = unfold_op(&host, block);
    let valid = host.kernel.prepare(&h, def(3, view, vec![exclude, unfold], dispositions)).unwrap();
    assert!(matches!(host.kernel.accept(&h, &valid), Ok(AcceptOutcome::Committed { .. })));
    assert!(host.kernel.state().excluded.contains(&excluded));
    assert!(!text(&host, &h).contains("message 1"));
    assert!(!text(&host, &h).contains("old summary"));

    let view = host.kernel.issue_view(&h).unwrap();
    let retain = host.kernel.prepare(&h, def(4, view, vec![], retain_all(&h))).unwrap();
    let before = host.kernel.state().clone();
    assert_eq!(host.kernel.accept(&h, &retain), Err(Fault::Projection(ProjectionError::ExcludedMessage(excluded))));
    assert_eq!(*host.kernel.state(), before);

    let refs = vec![host.kernel.view(view).unwrap().msg_ref_at(0).unwrap(), host.kernel.view(view).unwrap().msg_ref_at(1).unwrap()];
    let fold = Op::Fold { sources: refs, children: vec![], summary: "new summary".into(), tier: 1 };
    let dispositions = vec![Disposition::omit(excluded, OmitReason::PolicyBudget), Disposition::cover(h.items()[1].id, 0), Disposition::retain(h.items()[2].id)];
    let candidate = host.kernel.prepare(&h, def(5, view, vec![fold], dispositions)).unwrap();
    let before = host.kernel.state().clone();
    assert!(matches!(host.kernel.accept(&h, &candidate), Err(Fault::Projection(ProjectionError::ExcludedProvenance { msg, .. })) if msg == excluded));
    assert_eq!(*host.kernel.state(), before);
}

#[test]
fn exclusion_recovery_refuses_missing_or_unsafe_ledger() {
    let h = hist(2);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let excluded = h.items()[0].id;
    let view = host.kernel.issue_view(&h).unwrap();
    let message = host.kernel.view(view).unwrap().msg_ref_at(0).unwrap();
    let dispositions = vec![Disposition::omit(excluded, OmitReason::PolicyBudget), Disposition::retain(h.items()[1].id)];
    let candidate = host.kernel.prepare(&h, def(1, view, vec![Op::Exclude { message }], dispositions)).unwrap();
    host.kernel.accept(&h, &candidate).unwrap();
    let bytes = folder_core::store::encode_state(host.kernel.state());
    // The last nine bytes are the next identity. Without them the body is one from before it was kept,
    // and the exclusion is still in it.
    let older = bytes.len() - 9;
    for cut in (0..bytes.len()).filter(|cut| *cut != older) {
        assert!(folder_core::store::decode_state(&bytes[..cut]).is_err(), "truncated exclusion state decoded at {cut}");
    }
    let read = folder_core::store::decode_state(&bytes[..older]).unwrap();
    assert_eq!((read.binding.next_id, &read.excluded), (None, &host.kernel.state().excluded));
    let decoded = folder_core::store::decode_state(&bytes).unwrap();
    assert_eq!(decoded, *host.kernel.state());
    let mut trailing = bytes.clone();
    trailing.push(0);
    assert!(matches!(folder_core::store::decode_state(&trailing), Err(folder_core::store::CodecError::TrailingBytes { .. })));
    assert!(folder_core::kernel::Kernel::from_state(decoded.clone()).is_ok());
    let mut missing = decoded.clone();
    missing.excluded.clear();
    assert_eq!(folder_core::store::decode_state(&folder_core::store::encode_state(&missing)), Err(folder_core::store::CodecError::ExclusionLedgerMismatch));
    assert!(matches!(folder_core::kernel::Kernel::from_state(missing), Err(Fault::Defect(Defect::ExclusionLedgerMismatch))));
    let mut unsafe_state = decoded;
    unsafe_state.accounting.insert(excluded, folder_core::kernel::Accounted { retain: true, cover: None, omit: None });
    assert!(matches!(folder_core::kernel::Kernel::from_state(unsafe_state), Err(Fault::Projection(ProjectionError::ExcludedMessage(id))) if id == excluded));
}

#[test]
fn exclusion_survives_rewrite_and_removal_of_the_identity() {
    let mut h = hist(2);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let excluded = h.items()[0].id;
    let view = host.kernel.issue_view(&h).unwrap();
    let message = host.kernel.view(view).unwrap().msg_ref_at(0).unwrap();
    let dispositions = vec![Disposition::omit(excluded, OmitReason::PolicyBudget), Disposition::retain(h.items()[1].id)];
    let candidate = host.kernel.prepare(&h, def(1, view, vec![Op::Exclude { message }], dispositions)).unwrap();
    host.kernel.accept(&h, &candidate).unwrap();
    h.rewrite(&h.carry_all()).unwrap();
    assert!(matches!(host.kernel.reconcile(&h), folder_core::kernel::Reconciliation::Reconciled { .. }));
    assert!(host.kernel.state().excluded.contains(&excluded));
    assert!(!text(&host, &h).contains("message 1"));
    let mut authored = h.carry_all();
    authored.remove(0);
    h.rewrite(&authored).unwrap();
    assert!(matches!(host.kernel.reconcile(&h), folder_core::kernel::Reconciliation::Reconciled { .. }));
    assert!(host.kernel.state().excluded.contains(&excluded));
    assert!(folder_core::kernel::Kernel::from_state(host.kernel.state().clone()).is_ok());
}

#[test]
fn exclusion_checks_transitive_child_provenance() {
    let h = hist(5);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let child = commit_range(&mut host, &h, 1, 1, 2, "child");
    let parent = fold_around_child(&mut host, &h, 2, child, "parent");
    let excluded = h.items()[1].id;
    let view = host.kernel.issue_view(&h).unwrap();
    let message = host.kernel.view(view).unwrap().msg_ref_at(1).unwrap();
    let dispositions: Vec<_> = h.items().iter().map(|m| {
        if m.id == excluded { Disposition::omit(m.id, OmitReason::PolicyBudget) } else { Disposition::carry(m.id) }
    }).collect();
    let candidate = host.kernel.prepare(&h, def(3, view, vec![Op::Exclude { message }], dispositions)).unwrap();
    assert!(matches!(host.kernel.accept(&h, &candidate), Err(Fault::Projection(ProjectionError::ExcludedProvenance { block, msg })) if block == parent && msg == excluded));
    assert!(!host.kernel.state().excluded.contains(&excluded));
}

#[test]
fn exclusion_of_already_omitted_message_is_not_a_noop() {
    let h = hist(2);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let excluded = h.items()[0].id;
    let view = host.kernel.issue_view(&h).unwrap();
    let omitted = vec![Disposition::omit(excluded, OmitReason::PolicyBudget), Disposition::retain(h.items()[1].id)];
    let candidate = host.kernel.prepare(&h, def(1, view, vec![], omitted)).unwrap();
    host.kernel.accept(&h, &candidate).unwrap();
    let view = host.kernel.issue_view(&h).unwrap();
    let message = host.kernel.view(view).unwrap().msg_ref_at(0).unwrap();
    let candidate = host.kernel.prepare(&h, def(2, view, vec![Op::Exclude { message }], carry_all(&h))).unwrap();
    assert!(matches!(host.kernel.accept(&h, &candidate), Ok(AcceptOutcome::Committed { .. })));
    assert!(host.kernel.state().excluded.contains(&excluded));
}

// Concrete correspondence cases for AcpFormal.Calibration. These are tests of
// Rust behavior, not a proof that all Rust transitions refine the Lean model.
#[test]
fn pinned_cover_and_omission_have_distinct_projection_membership() {
    let h = hist(3);
    let ids: Vec<_> = h.items().iter().map(|m| m.id).collect();
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let view = host.kernel.issue_view(&h).unwrap();
    let op = range_op(host.kernel.view(view).unwrap(), 0, 1, "pair", 1);
    let d = vec![Disposition::pinned_cover(ids[0], 0), Disposition::cover(ids[1], 0), Disposition::omit(ids[2], OmitReason::PolicyBudget)];
    let p = host.kernel.prepare(&h, def(1, view, vec![op], d)).unwrap();
    host.kernel.accept(&h, &p).unwrap();
    assert_eq!(text(&host, &h), "pair\nmessage 1");
}

#[test]
fn partial_fold_provenance_and_unfold_are_not_inverses() {
    let h = hist(2);
    let ids: Vec<_> = h.items().iter().map(|m| m.id).collect();
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let view = host.kernel.issue_view(&h).unwrap();
    let sources = (0..2).map(|i| host.kernel.view(view).unwrap().msg_ref_at(i).unwrap()).collect();
    let op = Op::Fold { sources, children: vec![], summary: "pair".into(), tier: 1 };
    let d = vec![Disposition::omit(ids[0], OmitReason::PolicyBudget), Disposition::cover(ids[1], 0)];
    let p = host.kernel.prepare(&h, def(1, view, vec![op], d)).unwrap();
    let AcceptOutcome::Committed { blocks, .. } = host.kernel.accept(&h, &p).unwrap() else { panic!("commit") };
    let block = blocks[0];
    assert_eq!(block_of(&host, block).sources.len(), 2);
    assert_eq!(covers_of(&host, block), vec![ids[1]]);
    assert_eq!(text(&host, &h), "pair");
    unfold(&mut host, &h, 2, block).unwrap();
    assert_eq!(text(&host, &h), "message 2");
}

#[test]
fn carry_unfold_exposes_previously_omitted_source_after_range_fold() {
    let h = hist(3);
    let ids: Vec<_> = h.items().iter().map(|m| m.id).collect();
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let view = host.kernel.issue_view(&h).unwrap();
    let d = vec![Disposition::omit(ids[0], OmitReason::PolicyBudget), Disposition::retain(ids[1]), Disposition::retain(ids[2])];
    let p = host.kernel.prepare(&h, def(1, view, vec![], d)).unwrap();
    host.kernel.accept(&h, &p).unwrap();
    assert_eq!(text(&host, &h), "message 2\nmessage 3");
    let block = commit_range(&mut host, &h, 2, 0, 1, "pair");
    unfold(&mut host, &h, 3, block).unwrap();
    assert_eq!(text(&host, &h), "message 1\nmessage 2\nmessage 3");
}

#[test]
fn unfolding_parent_does_not_reinstate_consumed_child_summary() {
    let h = hist(5);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let child = commit_range(&mut host, &h, 1, 1, 2, "inner");
    let parent = fold_around_child(&mut host, &h, 2, child, "outer");
    unfold(&mut host, &h, 3, parent).unwrap();
    assert_eq!(text(&host, &h), "message 1\nmessage 2\nmessage 3\nmessage 4\nmessage 5");
    assert_eq!(block_of(&host, child).status, BlockStatus::Retired(Retirement::Consumed(parent)));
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
// ---------------------------------------------------------------------------

#[test]
fn restore_marks_a_block_without_moving_identity_covers_or_text() {
    // Discriminates: restoration is a *transition*, not a re-projection. The block
    // keeps its id, its anchor and every cover, and the model still sees the
    // summary — only the eligibility flag changes.
    let h = hist(5);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let block = commit_range(&mut host, &h, 1, 0, 1, "the opening pair");
    let before_ref = host.kernel.block_ref(block).expect("ref");
    let before_text = text(&host, &h);
    let before_covers = covers_of(&host, block);

    let frozen = host.kernel.issue_render_view(&h).expect("render view");
    assert_eq!(frozen.slots.len(), 4, "five messages, one pair folded");

    restore(&mut host, &h, 2, block).expect("restored");
    let after = block_of(&host, block);
    assert!(after.restored, "the block is now eligible for refolding");
    assert_eq!(host.kernel.block_ref(block), Some(before_ref), "identity and anchor survive restoration");
    assert_eq!(text(&host, &h), before_text, "restoration does not change what the model sees");
    assert_eq!(covers_of(&host, block), before_covers, "carry keeps every cover in place");
    assert_eq!(host.kernel.validate_block_ref(&before_ref), Ok(block), "the capability still resolves");
}

#[test]
fn a_restored_block_still_returns_every_message_it_stands_for() {
    // Discriminates: contract C3's last clause — restored source material remains
    // retrievable through the host's history interface. Restoration is only an
    // eligibility flag, so the material has to be readable from accepted state
    // alone, at full depth: a parent that consumed a child stands for the child's
    // messages, and a line naming the child's summary is not that material.
    let h = hist(5);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let inner = commit_range(&mut host, &h, 1, 1, 2, "the inner pair");
    let parent = fold_around_child(&mut host, &h, 2, inner, "the whole conversation");

    restore(&mut host, &h, 3, parent).expect("restored");
    assert!(block_of(&host, parent).restored, "the host surfaced this block");

    let retrieved = retrieval::block(&host.kernel, &h, parent, Depth::Full).expect("a restored block stays readable");
    let material: Vec<String> = h.items().iter().map(|m| m.content.clone()).collect();
    assert_eq!(retrieved.block, parent);
    assert_eq!(retrieved.tier, 1);
    assert_eq!(retrieved.lines, material, "full depth returns the consumed child's messages, not a line naming it");
    assert!(!retrieved.text().contains("the inner pair"), "a summary line is not the material the child stands for");
    let expected_covers: Vec<MsgId> = h.items().iter().map(|m| m.id).collect();
    assert_eq!(retrieved.covers, expected_covers, "the read covers every message the parent stands for");
    assert_eq!(retrieved.text(), material.join("\n"));

    assert_eq!(
        retrieval::block(&host.kernel, &h, BlockId(99), Depth::Full),
        None,
        "a block that was never committed has no material"
    );
    assert_eq!(
        retrieval::block(&host.kernel, &h, inner, Depth::Full),
        None,
        "a consumed block is provenance, not projection"
    );
}

#[test]
fn restoration_gates_the_refold_licence_and_not_the_material() {
    // Discriminates: the two halves of C3 that restoration divides. What is absent
    // before the host surfaces the block is the licence to refold — a refold is
    // refused. What is *not* absent is the material: the same full-depth read
    // succeeds before the restore and returns the same block, tier, lines and
    // covers afterwards, which is what lets a host read the material back before
    // it records the restoration (`docs/contract.md:241-245`, which resolves §8
    // item 4). A kernel that
    // keyed retrieval on the eligibility flag would fail the first read; one that
    // granted the licence before the host showed the block would fail the last.
    let h = hist(5);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let inner = commit_range(&mut host, &h, 1, 1, 2, "the inner pair");
    let parent = fold_around_child(&mut host, &h, 2, inner, "the whole conversation");
    let material: Vec<String> = h.items().iter().map(|m| m.content.clone()).collect();

    assert!(!block_of(&host, parent).restored, "nothing has surfaced this block yet");
    let before = retrieval::block(&host.kernel, &h, parent, Depth::Full)
        .expect("a live block's material is readable whether or not it was surfaced");
    assert_eq!(before.lines, material, "the read returns the material, not the summary");

    let err = refold(&mut host, &h, 3, parent, "the whole conversation, tightened", None)
        .expect_err("the licence to refold is absent until the block is surfaced");
    assert!(matches!(err, Fault::Ref { err: RefError::NotRestored(b), .. } if b == parent), "got {err:?}");
    assert_eq!(
        retrieval::block(&host.kernel, &h, parent, Depth::Full),
        Some(before.clone()),
        "a refused refold leaves the material where it was"
    );

    restore(&mut host, &h, 4, parent).expect("restored");
    assert!(block_of(&host, parent).restored, "the host surfaced this block");
    assert_eq!(
        retrieval::block(&host.kernel, &h, parent, Depth::Full),
        Some(before),
        "restoration changes what may be refolded, not what may be read"
    );

    refold(&mut host, &h, 5, parent, "the whole conversation, tightened", None).expect("a surfaced block may be refolded");
    let after = block_of(&host, parent);
    assert_eq!(after.refolds, 1);
    assert!(!after.restored, "a refold spends the licence it used");
}

#[test]
fn refold_requires_the_block_to_be_restored_first() {
    // Discriminates: a better summary cannot be written for material the host has
    // not shown inline. Refolding what was never restored would silently rewrite a
    // summary the model never re-read.
    let h = hist(3);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let block = commit_range(&mut host, &h, 1, 0, 1, "the opening pair");
    let err = refold(&mut host, &h, 2, block, "tighter", None).expect_err("refold without restore");
    assert!(matches!(err, Fault::Ref { err: RefError::NotRestored(b), .. } if b == block), "got {err:?}");
}

#[test]
fn refold_replaces_the_summary_in_place_and_supersedes_the_old_capability() {
    // Discriminates: the block identity survives fold -> restored -> refold, but the
    // capability that authorized the *old* summary does not. The anchor names the span,
    // not the text, so holding a BlockRef across a refold would let a host act on a
    // summary it never saw.
    let h = hist(4);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let block = commit_range(&mut host, &h, 1, 0, 1, "the opening pair");
    let ref_before = host.kernel.block_ref(block).expect("ref");
    restore(&mut host, &h, 2, block).expect("restored");
    refold(&mut host, &h, 3, block, "the opening exchange, tightened", None).expect("refolded");

    let after = block_of(&host, block);
    assert_eq!(after.refolds, 1, "the refold is counted");
    assert!(!after.restored, "a fresh summary has not been shown inline");
    let now = host.kernel.block_ref(block).expect("the block is still live");
    assert_eq!(
        (now.store, now.incarnation, now.epoch, now.block, now.anchor),
        (
            ref_before.store,
            ref_before.incarnation,
            ref_before.epoch,
            ref_before.block,
            ref_before.anchor
        ),
        "identity and span survive the refold"
    );
    assert!(
        now.summary_version > ref_before.summary_version,
        "the summary generation advanced"
    );
    assert!(
        matches!(
            host.kernel.validate_block_ref(&ref_before),
            Err(RefError::SummarySuperseded { .. })
        ),
        "the pre-refold capability is not a capability now: {:?}",
        host.kernel.validate_block_ref(&ref_before)
    );
    assert_eq!(
        host.kernel.validate_block_ref(&now),
        Ok(block),
        "a freshly minted capability names the new summary"
    );
    let out = text(&host, &h);
    assert!(out.contains("tightened"), "the model sees the new summary");
    assert!(!out.contains("the opening pair"), "the old summary is gone");
    assert_eq!(covers_of(&host, block), vec![h.items()[0].id, h.items()[1].id], "coverage is untouched");
}

#[test]
fn refold_cannot_regress_the_tier() {
    // Discriminates: a refold may abstract further but may not claim to restore
    // detail that was already dropped — tier is a promise about the summary's
    // granularity, so lowering it would be a silent content upgrade.
    let h = hist(3);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let view = host.kernel.issue_view(&h).unwrap();
    let op = range_op(host.kernel.view(view).unwrap(), 0, 1, "pair", 2);
    let covered: Vec<MsgId> = h.items()[..2].iter().map(|m| m.id).collect();
    let p = host.kernel.prepare(&h, def(1, view, vec![op], cover_with(&h, &covered))).unwrap();
    let AcceptOutcome::Committed { blocks, .. } = host.kernel.accept(&h, &p).unwrap() else { panic!("commit") };
    let block = blocks[0];
    restore(&mut host, &h, 2, block).expect("restored");
    let err = refold(&mut host, &h, 3, block, "more detail", Some(1)).expect_err("tier regression");
    assert_eq!(err, Fault::Defect(Defect::TierRegression { block, from: 2, to: 1 }));
}

#[test]
fn refold_rejects_a_summary_that_is_the_source_text() {
    // Discriminates: refolding is not an escape hatch around the rule that a
    // summary must actually summarise.
    let h = hist(3);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let block = commit_range(&mut host, &h, 1, 0, 1, "pair");
    restore(&mut host, &h, 2, block).expect("restored");
    let joined = format!("{}\n{}", h.items()[0].content, h.items()[1].content);
    let err = refold(&mut host, &h, 3, block, &joined, None).expect_err("summary is the source");
    assert_eq!(err, Fault::Range { op: 0, err: RangeError::SummaryIsSourceText });
}

// ---------------------------------------------------------------------------
// unfold
// ---------------------------------------------------------------------------

#[test]
fn unfold_retires_the_block_and_stands_its_messages_again() {
    // Discriminates: unfolding is the irreversible direction, and it must still be
    // lossless. The block identity is retired — never recycled — and every message
    // it covered is standing verbatim again.
    let h = hist(4);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let block = commit_range(&mut host, &h, 1, 0, 1, "the opening pair");
    let stale = host.kernel.block_ref(block).expect("ref");
    unfold(&mut host, &h, 2, block).expect("unfolded");

    assert_eq!(host.kernel.block_ref(block), None, "a retired block issues no capability");
    assert_eq!(host.kernel.validate_block_ref(&stale), Err(RefError::RetiredBlock(block)));
    let out = text(&host, &h);
    assert!(out.contains("message 1") && out.contains("message 2"), "the sources stand again");
    assert!(!out.contains("the opening pair"), "the summary is withdrawn");
    assert!(matches!(block_of(&host, block).status, BlockStatus::Retired(Retirement::Unfolded)));
    assert_eq!(covers_of(&host, block), Vec::<MsgId>::new(), "an unfolded block owns nothing");
}

#[test]
fn a_fold_cannot_reuse_a_retired_block_id() {
    // Discriminates: identity is allocated once. Unfolding frees the *coverage*, not
    // the id, so the next fold allocates a fresh block instead of resurrecting an id
    // a host may still be holding.
    let h = hist(4);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let block = commit_range(&mut host, &h, 1, 0, 1, "the opening pair");
    unfold(&mut host, &h, 2, block).expect("unfolded");
    let again = commit_range(&mut host, &h, 3, 0, 1, "the opening pair, folded again");
    assert_ne!(again, block);
    assert!(again.0 > block.0, "the allocator never walks backwards");
}

// ---------------------------------------------------------------------------
// nested lifecycle
// ---------------------------------------------------------------------------

#[test]
fn a_nested_fold_retires_the_child_and_redirects_its_covers() {
    // Discriminates: nesting is declared, not inferred. The parent names the child,
    // the child stops being a projection unit, and every message the child covered
    // is now accounted for by the parent — one position, one summary.
    let h = hist(5);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let inner = commit_range(&mut host, &h, 1, 1, 2, "the inner pair");
    let parent = fold_around_child(&mut host, &h, 2, inner, "the whole conversation");

    assert!(matches!(block_of(&host, inner).status, BlockStatus::Retired(Retirement::Consumed(b)) if b == parent));
    for m in &h.items()[1..=2] {
        assert_eq!(host.kernel.state().accounting[&m.id].cover, Some(parent), "the child's covers moved to the parent");
    }
    let expected: std::collections::BTreeSet<MsgId> = h.items().iter().map(|m| m.id).collect();
    assert_eq!(host.kernel.transitive_sources(parent), expected);

    let out = host.kernel.render(&h).expect("legal");
    assert_eq!(out.len(), 1, "the whole history is one position now");
    assert!(!out.iter().any(|r| matches!(r, Rendered::Summary { block, .. } if *block == inner)));
}

#[test]
fn a_range_that_spans_a_block_must_declare_it() {
    // Discriminates: silent nesting. Folding across a block without naming it would
    // produce a summary that duplicates covering already in force, so the range is
    // rejected by name instead of being widened or narrowed automatically.
    let h = hist(5);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let inner = commit_range(&mut host, &h, 1, 1, 2, "the inner pair");
    let view = host.kernel.issue_view(&h).unwrap();
    let op = range_op(host.kernel.view(view).unwrap(), 0, 4, "everything", 1);
    let covered: Vec<MsgId> = h.items().iter().map(|m| m.id).collect();
    let err = host.kernel.prepare(&h, def(2, view, vec![op], cover_with(&h, &covered))).unwrap_err();
    assert_eq!(err, Fault::Range { op: 0, err: RangeError::UnnamedBlockInSpan { block: inner } });
}

#[test]
fn a_declared_child_must_lie_inside_the_range() {
    // Discriminates: a child declared outside the span is not a nesting, it is a
    // claim that the range covers material it does not name.
    let h = hist(6);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let inner = commit_range(&mut host, &h, 1, 0, 1, "the opening pair");
    let view = host.kernel.issue_view(&h).unwrap();
    let v = host.kernel.view(view).unwrap();
    let op = Op::FoldRange {
        range: FoldRange { start: v.msg_ref_at(3).unwrap().into(), end: v.msg_ref_at(4).unwrap().into() },
        children: vec![inner],
        summary: "the tail".to_string(),
        tier: 1,
    };
    let covered: Vec<MsgId> = h.items()[3..=4].iter().map(|m| m.id).collect();
    let err = host.kernel.prepare(&h, def(2, view, vec![op], cover_with(&h, &covered))).unwrap_err();
    assert_eq!(err, Fault::Range { op: 0, err: RangeError::BlockOutsideSpan { block: inner } });
}

#[test]
fn consuming_one_block_twice_is_rejected() {
    // Discriminates: a block is consumed at most once. Two ops naming the same child
    // would give it two parents and make provenance undecidable.
    let h = hist(6);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let inner = commit_range(&mut host, &h, 1, 1, 2, "the inner pair");
    let view = host.kernel.issue_view(&h).unwrap();
    let v = host.kernel.view(view).unwrap();
    let fold = |sources: &[usize], summary: &str| Op::Fold {
        sources: sources.iter().map(|&i| v.msg_ref_at(i).unwrap()).collect(),
        children: vec![inner],
        summary: summary.to_string(),
        tier: 1,
    };
    let ops = vec![fold(&[0, 3], "first"), fold(&[4, 5], "second")];
    let dispositions: Vec<Disposition> = h
        .items()
        .iter()
        .enumerate()
        .map(|(i, m)| match i {
            1 | 2 => Disposition::carry(m.id),
            0 | 3 => Disposition::cover(m.id, 0),
            _ => Disposition::cover(m.id, 1),
        })
        .collect();
    let err = host.kernel.prepare(&h, def(2, view, ops, dispositions)).unwrap_err();
    assert_eq!(err, Fault::Defect(Defect::DuplicateChild { op: 1, block: inner }));
}

#[test]
fn restoring_and_unfolding_one_block_in_one_proposal_is_rejected() {
    // Discriminates: contradictory block actions in a single plan. Acceptance is
    // all-or-nothing, so the two must not be silently ordered by op index.
    let h = hist(4);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let block = commit_range(&mut host, &h, 1, 0, 1, "the opening pair");
    let r = host.kernel.block_ref(block).unwrap();
    let view = host.kernel.issue_view(&h).unwrap();
    let err = host.kernel.prepare(&h, def(2, view, vec![Op::Restore { block: r }, Op::Unfold { block: r }], carry_all(&h))).unwrap_err();
    assert_eq!(err, Fault::Defect(Defect::ConflictingBlockOps(block)));
}

#[test]
fn consuming_and_acting_on_one_block_in_one_proposal_is_rejected() {
    // Discriminates: a block consumed by another block in this proposal is already
    // part of that parent's material; restoring it in the same plan would be two
    // instructions for one block, and acceptance must not pick whichever comes first.
    let h = hist(6);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let child = commit_range(&mut host, &h, 1, 1, 2, "the opening pair");
    let r = host.kernel.block_ref(child).expect("live");
    let view = host.kernel.issue_view(&h).expect("view");
    let v = host.kernel.view(view).expect("view exists");
    let op = Op::FoldRange {
        range: FoldRange { start: v.msg_ref_at(0).unwrap().into(), end: v.msg_ref_at(3).unwrap().into() },
        children: vec![child],
        summary: "the opening four turns".to_string(),
        tier: 2,
    };
    let dispositions: Vec<Disposition> = h
        .items()
        .iter()
        .map(|m| if m.id.0 == 1 || m.id.0 == 4 { Disposition::cover(m.id, 0) } else { Disposition::carry(m.id) })
        .collect();
    let err = host
        .kernel
        .prepare(&h, def(2, view, vec![op, Op::Restore { block: r }], dispositions))
        .unwrap_err();
    assert_eq!(err, Fault::Defect(Defect::ConflictingBlockOps(child)));
}

// ---------------------------------------------------------------------------
// coverage across sequential commits
// ---------------------------------------------------------------------------

#[test]
fn carry_preserves_earlier_coverage_across_independent_folds() {
    // Discriminates: the property this phase exists for. Two independent folds over
    // disjoint spans, committed one after the other; the first summary survives the
    // second commit because the host carried the dispositions it did not restate.
    let h = hist(6);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let first = commit_range(&mut host, &h, 1, 0, 1, "the opening pair");

    let view = host.kernel.issue_view(&h).expect("view");
    let covered: Vec<MsgId> = h.items()[4..=5].iter().map(|m| m.id).collect();
    let dispositions: Vec<Disposition> = h
        .items()
        .iter()
        .map(|m| if covered.contains(&m.id) { Disposition::cover(m.id, 0) } else { Disposition::carry(m.id) })
        .collect();
    let op = range_op(host.kernel.view(view).unwrap(), 4, 5, "the closing pair", 1);
    let p = host.kernel.prepare(&h, def(2, view, vec![op], dispositions)).expect("prepared");
    let AcceptOutcome::Committed { blocks, .. } = host.kernel.accept(&h, &p).expect("accepted") else { panic!("commit") };
    let second = blocks[0];

    assert_eq!(summaries(&host, &h), vec![first, second], "both summaries stand, in order");
    for m in &h.items()[0..2] {
        assert_eq!(host.kernel.state().accounting[&m.id].cover, Some(first), "earlier coverage was not dropped");
    }
    assert_eq!(text(&host, &h).lines().count(), 4, "two summaries and two retained messages");
}

#[test]
fn an_explicit_retain_withdraws_coverage_but_never_content() {
    // Discriminates: the documented meaning of an explicit retain. It is an
    // authoritative restatement, so the block stops being projected — and the
    // messages it covered stand verbatim instead. Nothing is lost and nothing is
    // duplicated.
    let h = hist(5);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let block = commit_range(&mut host, &h, 1, 1, 2, "the middle pair");
    let view = host.kernel.issue_view(&h).unwrap();
    let p = host.kernel.prepare(&h, def(2, view, vec![], retain_all(&h))).unwrap();
    host.kernel.accept(&h, &p).expect("retain-all is a legal commit");

    let out = text(&host, &h);
    assert!(!out.contains("the middle pair"), "the summary is withdrawn");
    assert!(out.contains("message 2") && out.contains("message 3"), "the content stands");
    assert_eq!(covers_of(&host, block), Vec::<MsgId>::new());
}

#[test]
fn carry_without_prior_state_defaults_to_retain() {
    // Discriminates: carry means "whatever stands now", and at the beginning what
    // stands is retention — never omission, and never an unaccounted message.
    let h = hist(4);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let view = host.kernel.issue_view(&h).unwrap();
    let p = host.kernel.prepare(&h, def(1, view, vec![], carry_all(&h))).unwrap();
    assert_eq!(host.kernel.accept(&h, &p).unwrap(), AcceptOutcome::NoOp, "nothing changed, so nothing is written");
    assert!(host.kernel.state().accounting.is_empty(), "a no-op writes no accounting");
}

#[test]
fn a_carry_disposition_cannot_also_carry_flags() {
    // Discriminates: two answers to one question. Either the message keeps the
    // accepted disposition or it is restated; both at once is ambiguous.
    let h = hist(2);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let view = host.kernel.issue_view(&h).unwrap();
    let mut d = Disposition::carry(MsgId(1));
    d.retain = true;
    let err = host.kernel.prepare(&h, def(1, view, vec![], vec![d, Disposition::retain(MsgId(2))])).unwrap_err();
    assert_eq!(err, Fault::Defect(Defect::CarryWithDisposition(MsgId(1))));
}

#[test]
fn a_fold_nothing_covers_is_rejected_at_plan_time() {
    // Discriminates: the kernel refuses to create a summary the projection would
    // never show. (A block orphaned *later* by an explicit retain is legal; a block
    // born uncovered is not.)
    let h = hist(3);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let view = host.kernel.issue_view(&h).unwrap();
    let v = host.kernel.view(view).unwrap();
    let op = Op::Fold {
        sources: vec![v.msg_ref_at(0).unwrap(), v.msg_ref_at(1).unwrap()],
        children: vec![],
        summary: "pair".to_string(),
        tier: 1,
    };
    let err = host.kernel.prepare(&h, def(1, view, vec![op], retain_all(&h))).unwrap_err();
    assert_eq!(err, Fault::Defect(Defect::UncoveredBlock { index: 0 }));
}

// ---------------------------------------------------------------------------
// identity and recovery
// ---------------------------------------------------------------------------

fn host_with_identity() -> (History, Host) {
    let h = hist(4);
    let host = Host::bootstrap_with(StoreId::new(7), h.clone(), Incarnation::new(11)).expect("host");
    (h, host)
}

/// Fold one view span through the durability gate, so the journal holds it.
fn commit_durable(host: &mut Host, h: &History, proposal: u64, start: usize, end: usize, summary: &str) -> BlockId {
    let covered: Vec<MsgId> = h.items()[start..=end].iter().map(|m| m.id).collect();
    let view = host.kernel.issue_view(h).expect("view");
    let op = range_op(host.kernel.view(view).expect("view"), start, end, summary, 1);
    let p = host.kernel.prepare(h, def(proposal, view, vec![op], cover_with(h, &covered))).expect("prepared");
    match host.accept(&p).expect("accepted durably") {
        (AcceptOutcome::Committed { blocks, .. }, Some(_)) => blocks[0],
        other => panic!("expected a durable commit, got {other:?}"),
    }
}

#[test]
fn recovery_adopts_the_store_and_a_fresh_incarnation() {
    // Discriminates: the split between what must be restored and what must not.
    // Blocks, accounting and the binding survive a restart, and so do the durable
    // views (recovery spec I10). Every capability the dead lifetime issued does not:
    // the views stay loadable so a host can still read what the model was shown, but
    // their refs fail. The view allocator never walks backwards.
    let (h, mut host) = host_with_identity();
    // Issued before the commit, so the view itself is part of the durable state.
    let view_before = host.kernel.issue_view(&h).unwrap();
    let ref_before = host.kernel.view(view_before).unwrap().msg_ref_at(0).unwrap();
    let block = commit_durable(&mut host, &h, 1, 0, 1, "the opening pair");
    let point = host.recovery_point();
    assert_eq!(point.store, StoreId::new(7));
    assert_eq!(point.rollback_floor, Some(RollbackSeq(host.kernel.state().commit_rev.0)), "the floor is the durable position");
    let log = host.log.clone();

    let mut recovered = Host::recover(point, h.clone(), log, Incarnation::new(12)).expect("recovered");
    assert_eq!(recovered.kernel.identity(), (StoreId::new(7), Incarnation::new(12)));
    assert_eq!(recovered.kernel.state().accounting, host.kernel.state().accounting, "accepted accounting survives");
    assert!(recovered.kernel.state().blocks.contains_key(&block), "accepted blocks survive");
    let after = recovered.kernel.block_ref(block).expect("block ref");
    assert_eq!(
        (after.store, after.epoch, after.block, after.anchor),
        (StoreId::new(7), ref_before.epoch, block, ref_before.seq),
        "block identity is restored verbatim"
    );
    assert_eq!(
        after.incarnation,
        Incarnation::new(12),
        "but the lifetime tag is the new one"
    );
    let recovered_view = recovered
        .kernel
        .view(view_before)
        .expect("recovered durable views stay loadable");
    assert_eq!(
        recovered_view.incarnation,
        Incarnation::new(11),
        "the view still records who issued it"
    );
    assert_eq!(
        recovered_view.msg_ref_at(0),
        Some(ref_before.clone()),
        "its items are the capabilities that were shown"
    );
    assert_eq!(
        recovered.kernel.validate_ref(&h, &ref_before),
        Err(RefError::WrongIncarnation { expected: Incarnation::new(12), found: Incarnation::new(11) }),
        "a capability from the dead lifetime is fenced, not silently honoured"
    );
    let fresh = recovered.kernel.issue_view(&h).unwrap();
    assert!(fresh.0 >= view_before.0, "the recovered cursor is honoured, not reset");
    assert!(recovered.kernel.view(fresh).is_some(), "and the new view belongs to the new lifetime");
}

#[test]
fn recovery_refuses_the_incarnation_that_issued_the_capabilities() {
    // Discriminates: the exact hole the identity split closes. A host that restores
    // its old lifetime number would make instructions it already abandoned valid
    // again, so the reuse is an error rather than a convenience.
    let (h, mut host) = host_with_identity();
    commit_durable(&mut host, &h, 1, 0, 1, "the opening pair");
    let point = host.recovery_point();
    let log = host.log.clone();
    let err = recover(point, h, log, Incarnation::new(11)).unwrap_err();
    assert_eq!(err, RecoverError::IdentityReuse { incarnation: Incarnation::new(11) });
}

#[test]
fn recovery_refuses_a_record_from_another_store() {
    // Discriminates: cross-store aliasing. Message and block numbers mean nothing
    // outside the namespace that issued them.
    let (h, mut host) = host_with_identity();
    commit_durable(&mut host, &h, 1, 0, 1, "the opening pair");
    let log = host.log.clone();
    let err = recover(RecoveryPoint::new(StoreId::new(8), None), h, log, Incarnation::new(12)).unwrap_err();
    assert_eq!(err, RecoverError::ForeignStore { expected: StoreId::new(8), found: StoreId::new(7) });
}

#[test]
fn recovery_refuses_a_state_behind_the_floor_it_already_observed() {
    // Discriminates: monotonicity, which uniqueness cannot provide. A self-consistent
    // restore of an older generation passes every structural check; only the external
    // floor says a later commit is missing.
    let (h, mut host) = host_with_identity();
    commit_durable(&mut host, &h, 1, 0, 1, "the opening pair");
    let old_log = host.log.clone();
    commit_durable(&mut host, &h, 2, 2, 3, "the closing pair");
    let point = host.recovery_point();
    assert!(point.rollback_floor.unwrap().0 > old_log.last_commit_rev().unwrap().0);

    let err = recover(point, h, old_log, Incarnation::new(12)).unwrap_err();
    assert!(matches!(err, RecoverError::RollbackDetected { .. }), "a stale restore is detected: {err:?}");
}

#[test]
fn recovery_without_a_floor_fences_identity_only() {
    // Discriminates: the two guarantees are independent. A host that persists no
    // position still gets fencing; it simply cannot notice a rollback.
    let (h, mut host) = host_with_identity();
    commit_durable(&mut host, &h, 1, 0, 1, "the opening pair");
    let old_log = host.log.clone();
    commit_durable(&mut host, &h, 2, 2, 3, "the closing pair");
    let point = RecoveryPoint::fencing_only(StoreId::new(7));
    let recovered = recover(point, h.clone(), old_log, Incarnation::new(12)).expect("fencing-only recovery");
    assert_eq!(recovered.kernel.state().commit_rev, folder_core::CommitRev(1), "the older accepted state");
    assert!(!recovered.kernel.state().blocks.is_empty(), "the older accepted state is intact");
}

// ---------------------------------------------------------------------------
// model-visible projection
// ---------------------------------------------------------------------------

#[test]
fn a_render_view_freezes_what_the_model_saw_and_stays_citable() {
    // Discriminates: the rendered view as a first-class binding. A message the model
    // saw stays citable after a later fold replaced it, because the render view is
    // the record of that projection — while a label in it is never a reference.
    let h = hist(5);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let first = host.kernel.issue_render_view(&h).expect("render view");
    let cited = first.slot_message(MsgId(2)).expect("message slot");
    assert_eq!(cited.seq, Seq(2));
    assert_eq!(first.slots.len(), 5);

    commit_durable(&mut host, &h, 1, 1, 2, "the middle pair");
    assert_eq!(host.kernel.validate_ref(&h, &cited), Ok(()), "a citation of what the model saw survives the fold");
    let after = host.kernel.issue_render_view(&h).expect("render view");
    assert_eq!(after.slots.len(), 4, "five messages became four positions");
    assert!(after.slot_message(MsgId(2)).is_none(), "the folded message is no longer its own slot");
    assert_eq!(after.slot_label(0).as_deref(), Some("b00001"), "slot labels are presentation only");
    assert!(after.slot_message(MsgId(2)).is_none(), "a label never resolves a message");
}

#[test]
fn unfolding_stands_every_message_again_in_the_next_render_view() {
    // Discriminates: the projection follows the accepted state, not the history of
    // summaries. After an unfold the render view has no summary slot at all.
    let h = hist(3);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let block = commit_durable(&mut host, &h, 1, 0, 1, "the opening pair");
    unfold(&mut host, &h, 2, block).expect("unfold");
    let view = host.kernel.issue_render_view(&h).expect("still legal");
    assert_eq!(view.slots.len(), 3, "unfolding stands every message again");
    assert_eq!(view.slots.iter().filter(|s| matches!(s, folder_core::kernel::RenderSlot::Summary { .. })).count(), 0);
}

// ---------------------------------------------------------------------------
// durable lifecycle
// ---------------------------------------------------------------------------

/// Commit one op through the durability gate, returning the outcome.
fn commit_durable_op(host: &mut Host, h: &History, proposal: u64, op: Op) -> AcceptOutcome {
    let view = host.kernel.issue_view(h).expect("view");
    let p = host.kernel.prepare(h, def(proposal, view, vec![op], carry_all(h))).expect("prepared");
    match host.accept(&p).expect("durable accept") {
        (outcome, Some(_)) => outcome,
        (outcome, None) => panic!("expected a durable commit, got {outcome:?}"),
    }
}

#[test]
fn a_durable_lifecycle_survives_a_crash_between_restore_and_refold() {
    // Discriminates the whole reversal path under durability, in the order a host
    // would drive it: compress, restore, refold, crash, recover, unfold. Each step
    // must be durable on its own, and the recovered projection must be the one the
    // model was reading before the crash — with the refold's summary, not the one it
    // replaced.
    let h = hist(6);
    let mut host = Host::bootstrap_with(StoreId::new(3), h.clone(), Incarnation::new(1)).expect("host");
    let block = commit_durable(&mut host, &h, 1, 0, 1, "first pair");

    let op = restore_op(&host, block);
    commit_durable_op(&mut host, &h, 2, op);
    let op = refold_op(&host, block, "the first pair, rewritten", Some(2));
    commit_durable_op(&mut host, &h, 3, op);

    let shown = host.kernel.issue_render_view(&h).unwrap();
    let summary_before = match &shown.slots[0] {
        folder_core::kernel::RenderSlot::Summary { summary, .. } => summary.clone(),
        other => panic!("slot 0 is the summary, got {other:?}"),
    };
    let anchor_before = host.kernel.block_ref(block).expect("live ref").anchor;
    let point = host.recovery_point();
    let log = host.log.clone();

    let mut recovered = Host::recover(point, h.clone(), log, Incarnation::new(2)).expect("recovered");
    let after = recovered.kernel.issue_render_view(&h).expect("recovered projection");
    assert_eq!(after.text(), shown.text(), "the model's view is unchanged by the crash");
    assert_eq!(after.slots.len(), shown.slots.len(), "same slots");
    assert_eq!(after.slot_label(0), shown.slot_label(0), "same presentation label");
    let summary_after = match &after.slots[0] {
        folder_core::kernel::RenderSlot::Summary { summary, .. } => summary.clone(),
        other => panic!("slot 0 is still the summary, got {other:?}"),
    };
    assert_eq!(summary_after, summary_before, "the refolded summary is what survived");
    assert_eq!(recovered.kernel.block_ref(block).expect("live ref").anchor, anchor_before, "and so is its anchor");
    assert!(!recovered.kernel.state().blocks[&block].restored, "the refold cleared restoration");

    let op = unfold_op(&recovered, block);
    commit_durable_op(&mut recovered, &h, 4, op);
    let view = recovered.kernel.issue_render_view(&h).unwrap();
    assert_eq!(view.slots.len(), 6, "every message stands again");
    assert!(!recovered.kernel.state().blocks[&block].is_active(), "and the block is provenance now");
}

#[test]
fn a_second_crash_does_not_revive_a_capability_from_the_first() {
    // Discriminates: recovery identity is per lifetime, and the second recovery
    // rejects the capability the first one issued — even though both descend from
    // the same durable record.
    let h = hist(3);
    let mut host = Host::bootstrap_with(StoreId::new(3), h.clone(), Incarnation::new(1)).expect("host");
    commit_durable(&mut host, &h, 1, 0, 1, "pair");
    let log = host.log.clone();
    let point = host.recovery_point();
    let mut first = Host::recover(point, h.clone(), log.clone(), Incarnation::new(2)).expect("first recovery");
    let issued = first.kernel.issue_view(&h).unwrap();
    let cited = first.kernel.view(issued).unwrap().msg_ref_at(0).unwrap();
    let second = Host::recover(point, h.clone(), log, Incarnation::new(3)).expect("second recovery");
    assert_eq!(
        second.kernel.validate_ref(&h, &cited),
        Err(RefError::WrongIncarnation { expected: Incarnation::new(3), found: Incarnation::new(2) }),
        "the intermediate lifetime's capability is dead too"
    );
}

#[test]
fn a_rollup_may_consume_blocks_without_new_material() {
    // Discriminates: a real hierarchy. Rolling up two summaries adds no message of
    // its own, so requiring a direct source would make the tree flat by construction.
    let h = hist(4);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let inner = commit_range(&mut host, &h, 1, 0, 1, "the opening pair");
    let view = host.kernel.issue_view(&h).unwrap();
    let op = Op::Fold { sources: vec![], children: vec![inner], summary: "both opening turns".to_string(), tier: 2 };
    let p = host.kernel.prepare(&h, def(2, view, vec![op], carry_all(&h))).unwrap();
    let parent = match host.kernel.accept(&h, &p).unwrap() {
        AcceptOutcome::Committed { blocks, .. } => blocks[0],
        other => panic!("expected a commit, got {other:?}"),
    };
    assert_eq!(block_of(&host, inner).status, folder_core::kernel::BlockStatus::Retired(folder_core::kernel::Retirement::Consumed(parent)));
    assert_eq!(covers_of(&host, parent), vec![MsgId(1), MsgId(2)], "the child's covers moved up");
    assert_eq!(host.kernel.issue_render_view(&h).unwrap().slots.len(), 3, "one summary plus two messages");
    assert_eq!(host.kernel.state().blocks[&parent].tier, 2, "the rollup sits above its child");
}

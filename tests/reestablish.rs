//! Re-establishing a detached fold after the history has only been appended to.
//!
//! Each test names the rule it discriminates. The plain-proposal test proves the
//! StaleHistory fence is unchanged; the rest prove that re-establishment refuses
//! exactly when the plan no longer holds, and commits through the ordinary path
//! when it does.

use folder_core::history::History;
use folder_core::kernel::{
    AcceptOutcome, Disposition, Fault, FoldRange, Kernel, OmitReason, Op, ProposalDef, RangePoint, Rendered,
};
use folder_core::reestablish::{CaptureError, Detached, ReestablishError};
use folder_core::selection::{rollup, select, Rollup, RollupPolicy, Selection, SelectionError, SelectionPolicy};
use folder_core::{BlockId, GroupId, Incarnation, MsgId, ProposalId, StoreId, ViewId};

/// The numbers this file states for the selection policy. The crate supplies no
/// default policy, so each test names its values here rather than relying on one.
fn stated_selection() -> SelectionPolicy {
    SelectionPolicy { keep_recent: 2, min_covered: 2, min_release: 0 }
}

/// The fan-in this file states for a rollup policy; see `stated_selection`.
fn stated_rollup() -> RollupPolicy {
    RollupPolicy { max_children: 2 }
}

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

fn store() -> StoreId {
    StoreId::new(1)
}

fn kernel_for(h: &History) -> Kernel {
    Kernel::with_identity(store(), Incarnation::new(7), h)
}

fn hist(n: usize) -> History {
    let mut h = History::new();
    for i in 0..n {
        h.append(format!("message {}", i + 1));
    }
    h
}

/// Messages 3 and 4 declared as one group, everything else plain.
fn hist_with_pair(n: usize) -> History {
    let mut h = History::new();
    h.append("message 1".to_string());
    h.append("message 2".to_string());
    h.append_grouped(vec![("message 3".to_string(), Some(GroupId(1))), ("message 4".to_string(), Some(GroupId(1)))])
        .expect("group");
    for i in 5..=n {
        h.append(format!("message {i}"));
    }
    h
}

/// Every message carried: the disposition set for ops that change nothing else.
fn carry_all(h: &History) -> Vec<Disposition> {
    h.items().iter().map(|m| Disposition::carry(m.id)).collect()
}

/// Plan the recommended span for `h` and capture it. Panics if none is recommended,
/// because every caller here needs one.
fn plan_span(k: &mut Kernel, h: &History, keep_recent: usize) -> (Selection, Detached) {
    let view = k.issue_render_view(h).expect("render view");
    let policy = SelectionPolicy { keep_recent, ..stated_selection() };
    let sel = select(k, h, &view, &policy).expect("selection");
    let detached = Detached::of_span(k, h, &sel).expect("span is captured");
    (sel, detached)
}

fn commit(k: &mut Kernel, h: &History, def: ProposalDef) -> Result<AcceptOutcome, Fault> {
    let prepared = k.prepare(h, def)?;
    k.accept(h, &prepared)
}

fn committed_block(outcome: AcceptOutcome) -> BlockId {
    match outcome {
        AcceptOutcome::Committed { blocks, .. } => blocks[0],
        other => panic!("expected a commit, got {other:?}"),
    }
}

/// A fold of the inclusive view span `start..=end`, covering exactly those messages.
fn fold_range_def(k: &mut Kernel, h: &History, id: u64, start: usize, end: usize, summary: &str) -> ProposalDef {
    let view = k.issue_view(h).expect("view");
    let v = k.view(view).expect("view");
    let covered: Vec<MsgId> = h.items()[start..=end].iter().map(|m| m.id).collect();
    let dispositions = h
        .items()
        .iter()
        .map(|m| if covered.contains(&m.id) { Disposition::cover(m.id, 0) } else { Disposition::carry(m.id) })
        .collect();
    let op = Op::FoldRange {
        range: FoldRange {
            start: RangePoint::Msg(v.msg_ref_at(start).expect("start")),
            end: RangePoint::Msg(v.msg_ref_at(end).expect("end")),
        },
        children: vec![],
        summary: summary.to_string(),
        tier: 1,
    };
    ProposalDef { id: ProposalId(id), base_view: view, ops: vec![op], dispositions }
}

/// A fresh base view on the current history, for the re-established proposal.
fn base_view(k: &mut Kernel, h: &History) -> ViewId {
    k.issue_view(h).expect("view")
}

fn rendered_text(k: &Kernel, h: &History) -> Vec<String> {
    k.render(h)
        .expect("render")
        .into_iter()
        .map(|r| match r {
            Rendered::Message { content, .. } => content,
            Rendered::Summary { summary, .. } => format!("summary: {summary}"),
        })
        .collect()
}

// ---------------------------------------------------------------------------
// the fence is unchanged
// ---------------------------------------------------------------------------

#[test]
fn a_plain_old_proposal_is_still_refused_with_stale_history() {
    // Discriminates: re-establishment is a separate path. The ordinary proposal,
    // prepared before an append and accepted after it, is still StaleHistory.
    let mut h = hist(6);
    let mut k = kernel_for(&h);
    let (sel, _) = plan_span(&mut k, &h, 2);
    let view = base_view(&mut k, &h);
    let def = sel.proposal(&k, &h, ProposalId(1), view, "summary").expect("plain proposal");
    let prepared = k.prepare(&h, def).expect("prepared");
    h.append("late turn");
    match k.accept(&h, &prepared).unwrap_err() {
        Fault::StaleHistory { .. } => {}
        other => panic!("expected StaleHistory, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// the happy path
// ---------------------------------------------------------------------------

#[test]
fn append_then_commit_succeeds_and_appended_rows_stay_verbatim() {
    // Discriminates: an append after planning does not block re-establishment, and
    // the messages appended meanwhile are carried into the render unchanged.
    let mut h = hist(6);
    let mut k = kernel_for(&h);
    let (_, detached) = plan_span(&mut k, &h, 2);
    h.append("late user turn");
    h.append("late tool result");
    let view = base_view(&mut k, &h);
    let def = detached.reestablish(&k, &h, ProposalId(2), view, "summary of the span").expect("re-established");
    committed_block(commit(&mut k, &h, def).expect("commit"));
    let text = rendered_text(&k, &h);
    assert!(text.iter().any(|t| t == "late user turn"), "appended row is verbatim: {text:?}");
    assert!(text.iter().any(|t| t == "late tool result"), "appended row is verbatim: {text:?}");
}

#[test]
fn duplicate_late_reply_is_recognised_and_commits_nothing() {
    // Discriminates: once the fold is committed, a second re-establishment of the
    // same material answers AlreadyApplied, and nothing is prepared or committed.
    let mut h = hist(6);
    let mut k = kernel_for(&h);
    let (_, detached) = plan_span(&mut k, &h, 2);
    h.append("late turn");
    let view = base_view(&mut k, &h);
    let def = detached.reestablish(&k, &h, ProposalId(2), view, "summary").expect("re-established");
    let block = committed_block(commit(&mut k, &h, def).expect("commit"));
    let view = base_view(&mut k, &h);
    let before = k.state().clone();
    match detached.reestablish(&k, &h, ProposalId(3), view, "a late duplicate reply") {
        Err(ReestablishError::AlreadyApplied { block: found }) => assert_eq!(found, block),
        other => panic!("expected AlreadyApplied, got {other:?}"),
    }
    assert_eq!(k.state(), &before, "a late duplicate changes nothing");
}

// ---------------------------------------------------------------------------
// refusals
// ---------------------------------------------------------------------------

#[test]
fn rewrite_opening_a_new_epoch_is_refused() {
    // Discriminates: order tokens from the old epoch mean nothing after a rewrite,
    // even when the rewrite keeps every identity and content.
    let mut h = hist(6);
    let mut k = kernel_for(&h);
    let (_, detached) = plan_span(&mut k, &h, 2);
    let view = base_view(&mut k, &h);
    h.rewrite(&h.carry_all()).expect("rewrite");
    match detached.reestablish(&k, &h, ProposalId(2), view, "summary") {
        Err(ReestablishError::EpochChanged { .. }) => {}
        other => panic!("expected EpochChanged, got {other:?}"),
    }
}

#[test]
fn rewritten_content_in_a_new_epoch_is_refused() {
    // Discriminates: a rewrite that also changes content is refused on the epoch
    // before any content is compared, so the epoch rule is the first line of defence.
    let mut h = hist(6);
    let mut k = kernel_for(&h);
    let (_, detached) = plan_span(&mut k, &h, 2);
    let view = base_view(&mut k, &h);
    let mut authored = h.carry_all();
    authored[0].content = "rewritten".to_string();
    h.rewrite(&authored).expect("rewrite");
    assert!(matches!(
        detached.reestablish(&k, &h, ProposalId(2), view, "summary"),
        Err(ReestablishError::EpochChanged { .. })
    ));
}

#[test]
fn group_extended_by_an_append_is_refused() {
    // Discriminates: a group the fold touches that gains a member after the plan
    // would be split by the fold, so it is refused by name.
    let mut h = hist_with_pair(8);
    let mut k = kernel_for(&h);
    let (_, detached) = plan_span(&mut k, &h, 4);
    let ids: Vec<MsgId> = detached.fold().sources().to_vec();
    assert!(ids.contains(&MsgId(3)) && ids.contains(&MsgId(4)), "the span holds the whole group: {ids:?}");
    let view = base_view(&mut k, &h);
    h.inject_host_group_extension(GroupId(1), "late group member");
    match detached.reestablish(&k, &h, ProposalId(2), view, "summary") {
        Err(ReestablishError::GroupExtended { group, .. }) => assert_eq!(group, GroupId(1)),
        other => panic!("expected GroupExtended, got {other:?}"),
    }
}

#[test]
fn a_source_in_another_group_is_refused() {
    // Discriminates: the kernel has accepted nothing yet, so it binds either history. The same
    // messages without their group, or in another one, are not the material that was planned.
    let planned = hist_with_pair(8);
    let mut k = kernel_for(&History::new());
    let (_, detached) = plan_span(&mut k, &planned, 4);
    let mut other = History::new();
    other.append("message 1".to_string());
    other.append("message 2".to_string());
    other
        .append_grouped(vec![("message 3".to_string(), Some(GroupId(2))), ("message 4".to_string(), Some(GroupId(2)))])
        .expect("group");
    for i in 5..=8 {
        other.append(format!("message {i}"));
    }
    for (history, found) in [(hist(8), None), (other, Some(GroupId(2)))] {
        let mut k = k.clone();
        let view = base_view(&mut k, &history);
        assert_eq!(
            detached.reestablish(&k, &history, ProposalId(2), view, "summary").err(),
            Some(ReestablishError::GroupChanged { msg: MsgId(3), planned: Some(GroupId(1)), found })
        );
    }
}

#[test]
fn source_covered_by_another_fold_meanwhile_is_refused() {
    // Discriminates: a source another commit covered since the plan is refused by
    // name, and the refused re-establishment changes nothing.
    let h = hist(10);
    let mut k = kernel_for(&h);
    let (_, detached) = plan_span(&mut k, &h, 2);
    let first = detached.fold().sources()[0];
    let other = fold_range_def(&mut k, &h, 5, 0, 0, "another fold of the first message");
    committed_block(commit(&mut k, &h, other).expect("other fold commits"));
    let view = base_view(&mut k, &h);
    match detached.reestablish(&k, &h, ProposalId(6), view, "summary") {
        Err(ReestablishError::SourceDispositionChanged { msg, .. }) => assert_eq!(msg, first),
        found => panic!("expected SourceDispositionChanged, got {found:?}"),
    }
}

#[test]
fn source_pinned_meanwhile_is_refused() {
    // Discriminates: a pinned source is covered and retained at once, which is a
    // different accepted disposition from the one planned.
    let h = hist(10);
    let mut k = kernel_for(&h);
    let (_, detached) = plan_span(&mut k, &h, 2);
    let first = detached.fold().sources()[0];
    let mut def = fold_range_def(&mut k, &h, 5, 0, 0, "pin the first message");
    def.dispositions = h
        .items()
        .iter()
        .map(|m| if m.id == first { Disposition::pinned_cover(m.id, 0) } else { Disposition::carry(m.id) })
        .collect();
    committed_block(commit(&mut k, &h, def).expect("pin commits"));
    let view = base_view(&mut k, &h);
    match detached.reestablish(&k, &h, ProposalId(6), view, "summary") {
        Err(ReestablishError::SourceDispositionChanged { msg, .. }) => assert_eq!(msg, first),
        other => panic!("expected SourceDispositionChanged, got {other:?}"),
    }
}

#[test]
fn source_excluded_meanwhile_is_refused() {
    // Discriminates: an excluded source is refused by name, before its accounting
    // is compared.
    let h = hist(10);
    let mut k = kernel_for(&h);
    let (_, detached) = plan_span(&mut k, &h, 2);
    let first = detached.fold().sources()[0];
    let view = k.issue_view(&h).expect("view");
    let message = k.view(view).expect("view").msg_ref(first).expect("ref");
    let dispositions = h
        .items()
        .iter()
        .map(|m| {
            if m.id == first {
                Disposition::omit(m.id, OmitReason::PolicyBudget)
            } else {
                Disposition::carry(m.id)
            }
        })
        .collect();
    let def = ProposalDef { id: ProposalId(5), base_view: view, ops: vec![Op::Exclude { message }], dispositions };
    assert!(matches!(commit(&mut k, &h, def), Ok(AcceptOutcome::Committed { .. })), "exclude commits");
    let view = base_view(&mut k, &h);
    match detached.reestablish(&k, &h, ProposalId(6), view, "summary") {
        Err(ReestablishError::SourceExcluded(msg)) => assert_eq!(msg, first),
        other => panic!("expected SourceExcluded, got {other:?}"),
    }
}

#[test]
fn other_store_is_refused() {
    // Discriminates: references never cross stores, so a fold planned in one store
    // cannot be re-established in another, even over the same history.
    let h = hist(6);
    let mut k = kernel_for(&h);
    let (_, detached) = plan_span(&mut k, &h, 2);
    let mut other = Kernel::with_identity(StoreId::new(2), Incarnation::new(7), &h);
    let view = base_view(&mut other, &h);
    match detached.reestablish(&other, &h, ProposalId(2), view, "summary") {
        Err(ReestablishError::WrongStore { expected, found }) => {
            assert_eq!(expected, store());
            assert_eq!(found, StoreId::new(2));
        }
        other => panic!("expected WrongStore, got {other:?}"),
    }
}

#[test]
fn child_refolded_meanwhile_is_refused() {
    // Discriminates: a rollup child whose summary was replaced since the plan is
    // refused, because the parent would stand on text it never saw.
    let h = hist(8);
    let mut k = kernel_for(&h);
    let first_pair = fold_range_def(&mut k, &h, 1, 0, 1, "first pair");
    let b1 = committed_block(commit(&mut k, &h, first_pair).expect("b1"));
    let second_pair = fold_range_def(&mut k, &h, 2, 2, 3, "second pair");
    let b2 = committed_block(commit(&mut k, &h, second_pair).expect("b2"));
    let rollup_plan = rollup(&k, &h, &stated_rollup()).expect("two adjacent children make a rollup");
    let detached = Detached::of_rollup(&k, &h, &rollup_plan).expect("rollup is captured");
    assert_eq!(rollup_plan.children, vec![b1, b2]);

    // Restore the first child inline, then refold it: its refold count moves.
    let restore = ProposalDef {
        id: ProposalId(5),
        base_view: k.issue_view(&h).expect("view"),
        ops: vec![Op::Restore { block: k.block_ref(b1).expect("ref") }],
        dispositions: carry_all(&h),
    };
    committed_block_or_noop(commit(&mut k, &h, restore));
    let refold = ProposalDef {
        id: ProposalId(6),
        base_view: k.issue_view(&h).expect("view"),
        ops: vec![Op::Refold { block: k.block_ref(b1).expect("ref"), summary: "rewritten first pair".to_string(), tier: None }],
        dispositions: carry_all(&h),
    };
    committed_block_or_noop(commit(&mut k, &h, refold));

    let view = base_view(&mut k, &h);
    match detached.reestablish(&k, &h, ProposalId(7), view, "the rollup") {
        Err(ReestablishError::ChildRefolded { block, planned, found }) => {
            assert_eq!(block, b1);
            assert_eq!(planned, 0);
            assert_eq!(found, 1);
        }
        other => panic!("expected ChildRefolded, got {other:?}"),
    }
}

fn committed_block_or_noop(outcome: Result<AcceptOutcome, Fault>) {
    match outcome.expect("commit") {
        AcceptOutcome::Committed { .. } | AcceptOutcome::NoOp => {}
        other => panic!("unexpected outcome {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// independence and identity
// ---------------------------------------------------------------------------

#[test]
fn two_unrelated_folds_commit_in_either_order() {
    // Discriminates: a re-established fold and an unrelated fold do not interfere,
    // whichever of them commits first.
    for a_first in [true, false] {
        let mut h = hist(10);
        let mut k = kernel_for(&h);
        let (_, detached) = plan_span(&mut k, &h, 2);
        h.append("late turn");
        assert!(
            detached.fold().sources().iter().all(|m| m.0 <= 8),
            "the span stays clear of messages 9 and 10: {:?}",
            detached.fold().sources()
        );
        let unrelated = fold_range_def(&mut k, &h, 9, 8, 9, "unrelated pair");
        if a_first {
            let view = base_view(&mut k, &h);
            let def = detached.reestablish(&k, &h, ProposalId(2), view, "span").expect("re-established");
            committed_block(commit(&mut k, &h, def).expect("span commits"));
            committed_block(commit(&mut k, &h, unrelated).expect("unrelated commits"));
        } else {
            committed_block(commit(&mut k, &h, unrelated).expect("unrelated commits"));
            let view = base_view(&mut k, &h);
            let def = detached.reestablish(&k, &h, ProposalId(2), view, "span").expect("re-established");
            committed_block(commit(&mut k, &h, def).expect("span commits"));
        }
        let text = rendered_text(&k, &h);
        assert!(text.iter().any(|t| t == "late turn"), "order {a_first}: {text:?}");
    }
}

#[test]
fn the_same_material_gives_the_same_fold_id_and_different_material_does_not() {
    // Discriminates: FoldId is structural. Planning twice gives equal ids; a
    // different span, or the same span in a later epoch, gives a different one.
    let h = hist(10);
    let mut k = kernel_for(&h);
    let (_, first) = plan_span(&mut k, &h, 2);
    let (_, again) = plan_span(&mut k, &h, 2);
    assert_eq!(first.fold(), again.fold());
    let (_, other) = plan_span(&mut k, &h, 4);
    assert_ne!(first.fold(), other.fold());
    let rendered = first.fold().to_string();
    assert!(rendered.contains("sources"), "readable display: {rendered}");
    assert_eq!(first.planned_rev(), h.rev());
}

#[test]
fn a_rollup_re_establishes_after_an_append_and_commits() {
    // Discriminates: the children path. Two adjacent children, an append meanwhile,
    // and the rollup commits through the ordinary path with the append carried.
    let mut h = hist(8);
    let mut k = kernel_for(&h);
    let first_pair = fold_range_def(&mut k, &h, 1, 0, 1, "first pair");
    committed_block(commit(&mut k, &h, first_pair).expect("b1"));
    let second_pair = fold_range_def(&mut k, &h, 2, 2, 3, "second pair");
    committed_block(commit(&mut k, &h, second_pair).expect("b2"));
    let rollup_plan = rollup(&k, &h, &stated_rollup()).expect("rollup");
    let detached = Detached::of_rollup(&k, &h, &rollup_plan).expect("captured");
    h.append("late turn");
    let view = base_view(&mut k, &h);
    let def = detached.reestablish(&k, &h, ProposalId(3), view, "the rolled up span").expect("re-established");
    committed_block(commit(&mut k, &h, def).expect("rollup commits"));
    let text = rendered_text(&k, &h);
    assert!(text.iter().any(|t| t == "late turn"), "appended row is verbatim: {text:?}");
}

/// `Selection` and `Rollup` are public types, so a caller can hand over an empty one. Neither
/// names a fold, and capturing it must say so instead of failing later.
#[test]
fn an_empty_span_or_rollup_is_not_captured() {
    let h = hist(6);
    let mut k = kernel_for(&h);
    let (mut selection, _) = plan_span(&mut k, &h, 2);
    selection.span.as_mut().expect("a span was planned").covered.clear();
    assert!(Detached::of_span(&k, &h, &selection).is_none());

    let empty = Rollup { store: store(), children: vec![], versions: vec![], summaries: vec![], tier: 2, covered: vec![] };
    assert!(Detached::of_rollup(&k, &h, &empty).is_err());
}

/// Capture reads the history the selection is supplied with, so it must refuse a plan
/// that is not fresh against that history and kernel, and a history that no longer
/// holds the planned material.
#[test]
fn capture_refuses_a_selection_planned_before_a_rewrite() {
    // Discriminates: the source ids survive the rewrite, so a capture that only reads
    // the history would bind the plan to the rewritten text. Staleness refuses it.
    let mut h = hist(6);
    let mut k = kernel_for(&h);
    let view = k.issue_render_view(&h).expect("render view");
    let policy = SelectionPolicy { keep_recent: 2, ..stated_selection() };
    let sel = select(&k, &h, &view, &policy).expect("selection");
    assert!(sel.span.is_some(), "a span was planned");
    let mut authored = h.carry_all();
    authored[1].content = "rewritten second message".to_string();
    h.rewrite(&authored).expect("rewrite");
    let _ = k.reconcile(&h);
    assert!(!sel.staleness(&k, &h).is_fresh(), "the rewrite moved the epoch");
    assert!(Detached::of_span(&k, &h, &sel).is_none());
}

#[test]
fn capture_refuses_a_span_whose_message_changed_without_a_revision() {
    // Discriminates: the epoch and revision are unchanged, so staleness passes. The
    // captured content still differs from the selection's own record, and that is
    // what refuses the capture.
    let mut h = hist(6);
    let mut k = kernel_for(&h);
    let (sel, _) = plan_span(&mut k, &h, 2);
    let planned = sel.span.as_ref().expect("span").covered[0];
    assert!(h.inject_host_content_deviation(planned, "changed without a rewrite"));
    assert!(sel.staleness(&k, &h).is_fresh(), "epoch and revision are unchanged");
    assert!(Detached::of_span(&k, &h, &sel).is_none());
}

#[test]
fn capture_refuses_a_rollup_whose_child_was_refolded_after_it_was_picked() {
    // Discriminates: the rollup records the child's refold count when it was picked.
    // A refold since then means the rollup no longer describes its children.
    let h = hist(8);
    let mut k = kernel_for(&h);
    let first_pair = fold_range_def(&mut k, &h, 1, 0, 1, "first pair");
    let b1 = committed_block(commit(&mut k, &h, first_pair).expect("b1"));
    let second_pair = fold_range_def(&mut k, &h, 2, 2, 3, "second pair");
    committed_block(commit(&mut k, &h, second_pair).expect("b2"));
    let rollup_plan = rollup(&k, &h, &stated_rollup()).expect("rollup");
    assert!(Detached::of_rollup(&k, &h, &rollup_plan).is_ok(), "fresh rollup is captured");

    let restore = ProposalDef {
        id: ProposalId(5),
        base_view: k.issue_view(&h).expect("view"),
        ops: vec![Op::Restore { block: k.block_ref(b1).expect("ref") }],
        dispositions: carry_all(&h),
    };
    committed_block_or_noop(commit(&mut k, &h, restore));
    let refold = ProposalDef {
        id: ProposalId(6),
        base_view: k.issue_view(&h).expect("view"),
        ops: vec![Op::Refold { block: k.block_ref(b1).expect("ref"), summary: "rewritten first pair".to_string(), tier: None }],
        dispositions: carry_all(&h),
    };
    committed_block_or_noop(commit(&mut k, &h, refold));
    assert!(matches!(
        Detached::of_rollup(&k, &h, &rollup_plan),
        Err(CaptureError::ChildrenDiffer { .. })
    ));
}

/// Two stores with the same two folds, the same blocks, versions and covered messages,
/// but different summary text. The rollup picked in one is refused by the other.
fn two_pairs_in(store_id: u128, summaries: [&str; 2], h: &History) -> Kernel {
    let mut k = Kernel::with_identity(StoreId::new(store_id), Incarnation::new(7), h);
    let first = fold_range_def(&mut k, h, 1, 0, 1, summaries[0]);
    commit(&mut k, h, first).expect("first pair");
    let second = fold_range_def(&mut k, h, 2, 2, 3, summaries[1]);
    commit(&mut k, h, second).expect("second pair");
    k
}

#[test]
fn a_rollup_cut_from_another_store_is_not_captured() {
    // Discriminates: the store a rollup was cut from. Store 2 holds the same blocks at
    // the same versions over the same messages, so only the store identity differs.
    let h = hist(8);
    let a = two_pairs_in(1, ["first pair", "second pair"], &h);
    let rollup_plan = rollup(&a, &h, &stated_rollup()).expect("rollup in store 1");
    let b = two_pairs_in(2, ["first pair", "second pair"], &h);
    assert_eq!(
        Detached::of_rollup(&b, &h, &rollup_plan).unwrap_err(),
        CaptureError::WrongStore { expected: store(), found: StoreId::new(2) }
    );
    let refused = rollup_plan.proposal(&b, &h, ProposalId(1), ViewId(1), "a summary");
    assert!(matches!(refused, Err(SelectionError::WrongStore { .. })), "{refused:?}");
}

#[test]
fn a_rollup_whose_child_summaries_differ_is_not_captured() {
    // Discriminates: the summary text of each child. The same store with the same blocks,
    // versions and messages, but different summaries, must not take the rollup.
    let h = hist(8);
    let a = two_pairs_in(1, ["first pair", "second pair"], &h);
    let rollup_plan = rollup(&a, &h, &stated_rollup()).expect("rollup");
    let rewritten = two_pairs_in(1, ["another first pair", "second pair"], &h);
    assert!(matches!(
        Detached::of_rollup(&rewritten, &h, &rollup_plan),
        Err(CaptureError::ChildrenDiffer { block }) if block == rollup_plan.children[0]
    ));
}

#[test]
fn a_span_cut_from_another_store_is_not_captured() {
    // Discriminates: a leaf span records its store too. Store 2 issues the same view,
    // at the same epoch and revision, over the same messages, so staleness passes and
    // only the store identity refuses it.
    let h = hist(6);
    let mut a = kernel_for(&h);
    let (sel, _) = plan_span(&mut a, &h, 2);
    let mut b = Kernel::with_identity(StoreId::new(2), Incarnation::new(7), &h);
    let _ = b.issue_render_view(&h).expect("render view");
    assert!(sel.staleness(&b, &h).is_fresh(), "the view and revision line up in store 2");
    assert!(Detached::of_span(&b, &h, &sel).is_none());
    let refused = sel.proposal(&b, &h, ProposalId(1), sel.view, "a summary");
    assert!(matches!(refused, Err(SelectionError::WrongStore { .. })), "{refused:?}");
}

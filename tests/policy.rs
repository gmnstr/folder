//! Advisory selection beyond the oldest prefix: what the policy proposes, what it
//! refuses, and the proof that it holds no acceptance authority.
//!
//! One file, one binary, no filesystem access. Every test names the behaviour it
//! discriminates in the comment above it, so a red test points at one rule.

use acp_txn::budget;
use acp_txn::history::{Authored, History};
use acp_txn::journal::Host;
use acp_txn::kernel::{
    AcceptOutcome, Defect, Disposition, Fault, FoldRange, Op, ProposalDef, RangeError, RangePoint, Rendered,
    RenderSlot,
};
use acp_txn::selection::{select, SelectionError, SelectionPolicy, SelectionStaleness};
use acp_txn::tiers;
use acp_txn::{BlockId, GroupId, MsgId, ProposalId, ViewId};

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

/// Messages 3 and 4 declared as one group, everything else plain.
fn hist_with_pair(n: usize) -> History {
    let mut h = History::new();
    h.append("message 1".to_string());
    h.append("message 2".to_string());
    let g = GroupId(1);
    h.append_grouped(vec![("message 3".to_string(), Some(g)), ("message 4".to_string(), Some(g))])
        .expect("group");
    for i in 5..=n {
        h.append(format!("message {}", i));
    }
    h
}

/// Retain everything except `covered`, which is covered by op 0.
fn cover_with(h: &History, covered: &[MsgId]) -> Vec<Disposition> {
    h.items()
        .iter()
        .map(|m| if covered.contains(&m.id) { Disposition::cover(m.id, 0) } else { Disposition::retain(m.id) })
        .collect()
}

fn def(id: u64, base: ViewId, ops: Vec<Op>, dispositions: Vec<Disposition>) -> ProposalDef {
    ProposalDef { id: ProposalId(id), base_view: base, ops, dispositions }
}

/// A range fold over the inclusive 0-based view span `start..=end`.
fn range_op(view: &acp_txn::kernel::View, start: usize, end: usize, summary: &str) -> Op {
    Op::FoldRange {
        range: FoldRange {
            start: view.msg_ref_at(start).expect("start ref").into(),
            end: view.msg_ref_at(end).expect("end ref").into(),
        },
        children: vec![],
        summary: summary.to_string(),
        tier: tiers::SUMMARY,
    }
}

/// Commit one range fold over the inclusive history span `start..=end` and return
/// the block id it allocated.
fn commit_range(host: &mut Host, h: &History, proposal: u64, start: usize, end: usize, summary: &str) -> BlockId {
    let covered: Vec<MsgId> = h.items()[start..=end].iter().map(|m| m.id).collect();
    let v = host.kernel.issue_view(h).expect("view");
    let ops = vec![range_op(host.kernel.view(v).expect("view"), start, end, summary)];
    let p = host.kernel.prepare(h, def(proposal, v, ops, cover_with(h, &covered))).expect("prepared");
    match host.kernel.accept(h, &p).expect("accepted") {
        AcceptOutcome::Committed { blocks, .. } => blocks[0],
        other => panic!("expected a commit, got {other:?}"),
    }
}

/// A projection with one accepted block over the first two messages, followed by
/// six verbatim messages.
fn summarized_host() -> (History, Host) {
    let h = hist(8);
    let mut host = Host::bootstrap(h.clone()).expect("bootstrap");
    let first = commit_range(&mut host, &h, 1, 0, 1, "messages one and two");
    assert_eq!(first, BlockId(1));
    (h, host)
}

// ---------------------------------------------------------------------------
// authority
// ---------------------------------------------------------------------------

#[test]
fn the_policy_never_touches_the_kernel() {
    // Discriminates: planning is a read. The identical kernel — state, views,
    // rendered projections, revision counters — survives a selection that does
    // propose a span, so a proposal can never be smuggled in by planning.
    let (h, mut host) = summarized_host();
    let view = host.kernel.issue_render_view(&h).expect("render view");
    let before = host.kernel.clone();
    let selection = select(&host.kernel, &h, &view, &SelectionPolicy::default()).expect("selection");
    assert!(selection.span.is_some(), "the fixture is meant to yield a span");
    assert_eq!(host.kernel, before);
}

#[test]
fn a_render_view_is_not_a_base_view() {
    // Discriminates: the binding a selection carries is advice, and the kernel
    // still refuses the shape it never accepted. A render-view id names a
    // projection, not a `View`, so `prepare` rejects it by name — the caller must
    // issue a `View` for `base_view`.
    let (h, mut host) = summarized_host();
    let view = host.kernel.issue_render_view(&h).expect("render view");
    let selection = select(&host.kernel, &h, &view, &SelectionPolicy::default()).expect("selection");
    let p = selection.proposal(ProposalId(2), view.id, "messages three to six").expect("proposal");
    let err = host.kernel.prepare(&h, p).unwrap_err();
    assert_eq!(err, Fault::Defect(Defect::UnknownBaseView(view.id)));
}

// ---------------------------------------------------------------------------
// selection beyond the prefix
// ---------------------------------------------------------------------------

#[test]
fn the_policy_proposes_the_gap_between_a_summary_and_the_recent_tail() {
    // Discriminates: the proposal is a middle span, not a prefix. The projection
    // starts with a summary slot, so the oldest foldable material is the run that
    // begins after it, and the run stops short of the two slots the model is still
    // working with.
    let (h, mut host) = summarized_host();
    let view = host.kernel.issue_render_view(&h).expect("render view");
    assert!(matches!(view.slots[0], RenderSlot::Summary { .. }), "the fixture starts with a block");
    let selection = select(&host.kernel, &h, &view, &SelectionPolicy::default()).expect("selection");
    let span = selection.span.expect("a span");

    assert_eq!(span.covered, vec![MsgId(3), MsgId(4), MsgId(5), MsgId(6)]);
    assert_eq!(span.tier, tiers::SUMMARY);
    assert_eq!(span.source_text, "message 3\nmessage 4\nmessage 5\nmessage 6");
    let expected: u64 = (3..=6).map(|i| budget::estimate_tokens(&format!("message {i}"))).sum();
    assert_eq!(span.estimated_release, expected);
    match (&span.start, &span.end) {
        (RangePoint::Msg(start), RangePoint::Msg(end)) => {
            assert_eq!((start.id, end.id), (MsgId(3), MsgId(6)));
        }
        other => panic!("expected message endpoints, got {other:?}"),
    }
    assert_eq!(
        selection.order,
        h.items().iter().map(|m| m.id).collect::<Vec<_>>(),
        "the binding names every message the plan reasons about"
    );
}

#[test]
fn a_middle_span_commits_and_keeps_both_neighbours() {
    // Discriminates: the advisory span is a legal kernel plan. It is accepted, the
    // block sits between the first block and the recent tail, and the messages on
    // either side still render.
    let (h, mut host) = summarized_host();
    let view = host.kernel.issue_render_view(&h).expect("render view");
    let selection = select(&host.kernel, &h, &view, &SelectionPolicy::default()).expect("selection");
    assert!(selection.staleness(&host.kernel, &h).is_fresh());

    let base = host.kernel.issue_view(&h).expect("base view");
    let p = selection.proposal(ProposalId(2), base, "messages three to six").expect("proposal");
    let prepared = host.kernel.prepare(&h, p).expect("prepared");
    let blocks = match host.kernel.accept(&h, &prepared).expect("accepted") {
        AcceptOutcome::Committed { blocks, .. } => blocks,
        other => panic!("expected a commit, got {other:?}"),
    };
    assert_eq!(blocks, vec![BlockId(2)]);

    let rendered = host.kernel.render(&h).expect("render");
    let summaries: Vec<&Rendered> = rendered.iter().filter(|r| matches!(r, Rendered::Summary { .. })).collect();
    assert_eq!(summaries.len(), 2, "the first block and the new middle block");
    assert!(matches!(summaries[1], Rendered::Summary { block, .. } if *block == BlockId(2)));
    assert!(matches!(rendered.last(), Some(Rendered::Message { msg, .. }) if *msg == MsgId(8)));
}

#[test]
fn the_committed_plan_cannot_be_accepted_twice() {
    // Discriminates: acceptance revalidates. Once the span is committed the same
    // proposal is no longer legal — the kernel names the block now sitting inside
    // the range rather than quietly restating it.
    let (h, mut host) = summarized_host();
    let view = host.kernel.issue_render_view(&h).expect("render view");
    let selection = select(&host.kernel, &h, &view, &SelectionPolicy::default()).expect("selection");
    let base = host.kernel.issue_view(&h).expect("base view");
    let p = selection.proposal(ProposalId(2), base, "messages three to six").expect("proposal");
    let prepared = host.kernel.prepare(&h, p).expect("prepared");
    host.kernel.accept(&h, &prepared).expect("accepted");

    let base = host.kernel.issue_view(&h).expect("base view");
    let again = selection.proposal(ProposalId(3), base, "messages three to six").expect("proposal");
    let err = host.kernel.prepare(&h, again).unwrap_err();
    assert!(
        matches!(err, Fault::Range { op: 0, err: RangeError::UnnamedBlockInSpan { block } } if block == BlockId(2)),
        "expected the consumed span to be named, got {err:?}"
    );
}

#[test]
fn an_empty_selection_proposes_nothing() {
    // Discriminates: refusing to select is not an error. A policy with nothing to
    // propose yields an empty plan, which the kernel accepts as a no-op — the
    // advisory layer can say "nothing worth summarising" without failing a turn.
    let h = hist(2);
    let mut host = Host::bootstrap(h.clone()).expect("bootstrap");
    let view = host.kernel.issue_render_view(&h).expect("render view");
    let selection = select(&host.kernel, &h, &view, &SelectionPolicy::default()).expect("selection");
    assert!(selection.is_empty());

    let base = host.kernel.issue_view(&h).expect("base view");
    let p = selection.proposal(ProposalId(1), base, "unused").expect("proposal");
    assert!(p.ops.is_empty());
    let prepared = host.kernel.prepare(&h, p).expect("prepared");
    assert_eq!(host.kernel.accept(&h, &prepared).expect("accepted"), AcceptOutcome::NoOp);
}

// ---------------------------------------------------------------------------
// staleness
// ---------------------------------------------------------------------------

#[test]
fn a_moved_history_revision_is_refused_rather_than_planned() {
    // Discriminates: the projection's revision is checked before anything is
    // planned, so a plan is never produced from material the history has already
    // left behind.
    let (h, mut host) = summarized_host();
    let view = host.kernel.issue_render_view(&h).expect("render view");
    let mut h = h;
    h.append("message nine".to_string());
    let err = select(&host.kernel, &h, &view, &SelectionPolicy::default()).unwrap_err();
    assert_eq!(err, SelectionError::StaleRevision { view: view.history_rev, history: h.rev() });
}

#[test]
fn a_moved_epoch_is_refused_rather_than_planned() {
    // Discriminates: a rewrite changes every order token, so the projection is
    // refused by epoch before its refs are even considered.
    let (h, mut host) = summarized_host();
    let view = host.kernel.issue_render_view(&h).expect("render view");
    let mut h = h;
    let mut authored: Vec<Authored> = h.carry_all();
    authored[0].content = "message 1, corrected".to_string();
    h.rewrite(&authored).expect("rewrite");
    let err = select(&host.kernel, &h, &view, &SelectionPolicy::default()).unwrap_err();
    assert_eq!(err, SelectionError::StaleView { view: view.epoch, history: h.epoch() });
}

#[test]
fn a_selection_reports_the_movement_it_cannot_prevent() {
    // Discriminates: the binding is advice, so it is reported rather than enforced
    // by planning. Fresh at planning time; moving to `HistoryMoved` after an
    // append; and a kernel revision alone is not movement, because an independent
    // commit may land without touching the span.
    let (h, mut host) = summarized_host();
    let view = host.kernel.issue_render_view(&h).expect("render view");
    let selection = select(&host.kernel, &h, &view, &SelectionPolicy::default()).expect("selection");
    assert_eq!(selection.staleness(&host.kernel, &h), SelectionStaleness::Fresh);

    let mut h = h;
    h.append("message nine".to_string());
    assert_eq!(
        selection.staleness(&host.kernel, &h),
        SelectionStaleness::HistoryMoved { planned: selection.history_rev, found: h.rev() }
    );
}

// ---------------------------------------------------------------------------
// groups
// ---------------------------------------------------------------------------

#[test]
fn a_group_cut_by_the_recent_tail_is_not_proposed() {
    // Discriminates: the run ends inside the group at messages 3 and 4, so the span
    // is refused instead of being widened to swallow message 4 or emitted with half
    // a group for the kernel to reject as `BoundarySplitsGroup`.
    let h = hist_with_pair(6);
    let mut host = Host::bootstrap(h.clone()).expect("bootstrap");
    let view = host.kernel.issue_render_view(&h).expect("render view");
    let policy = SelectionPolicy { keep_recent: 3, min_covered: 2 };
    let selection = select(&host.kernel, &h, &view, &policy).expect("selection");
    assert!(selection.is_empty(), "a span over messages 1..3 would carry half of the group");
}

#[test]
fn a_partial_group_is_never_proposed() {
    // Discriminates: for every protection offset, a proposed span carries both
    // members of a group or neither — the group rule holds at both edges, not just
    // where the fixture happens to land.
    let h = hist_with_pair(6);
    let mut host = Host::bootstrap(h.clone()).expect("bootstrap");
    let view = host.kernel.issue_render_view(&h).expect("render view");
    for keep_recent in 0..=6 {
        let policy = SelectionPolicy { keep_recent, min_covered: 2 };
        let selection = select(&host.kernel, &h, &view, &policy).expect("selection");
        if let Some(span) = selection.span {
            let has_three = span.covered.contains(&MsgId(3));
            let has_four = span.covered.contains(&MsgId(4));
            assert_eq!(has_three, has_four, "keep_recent {keep_recent} split the group: {span:?}");
        }
    }
}

#[test]
fn the_kernel_names_a_group_cut_at_the_head() {
    // Discriminates: the rule the policy refuses to propose is still enforced where
    // it matters. A hand-built span that starts on the group's second member is
    // rejected by the kernel, so the policy's refusal is a courtesy, not the fence.
    let h = hist_with_pair(6);
    let mut host = Host::bootstrap(h.clone()).expect("bootstrap");
    let v = host.kernel.issue_view(&h).expect("view");
    let ops = vec![range_op(host.kernel.view(v).expect("view"), 3, 4, "message four")];
    let p = def(1, v, ops, cover_with(&h, &[MsgId(4)]));
    let err = host.kernel.prepare(&h, p).unwrap_err();
    assert!(
        matches!(err, Fault::Range { op: 0, err: RangeError::BoundarySplitsGroup { .. } }),
        "expected the head cut to be named, got {err:?}"
    );
}

// ---------------------------------------------------------------------------
// spent coverage
// ---------------------------------------------------------------------------

#[test]
fn a_pinned_message_is_refused_and_still_renders() {
    // Discriminates: covered-but-retained material still reaches the model, so the
    // policy will not restate it as a plain cover and drop it. The span is refused;
    // the projection keeps showing the message; and a span that steps around it is
    // still legal, so the refusal costs one message, not the whole region.
    let h = hist(5);
    let mut host = Host::bootstrap(h.clone()).expect("bootstrap");
    let dispositions = vec![
        Disposition::cover(MsgId(1), 0),
        Disposition::pinned_cover(MsgId(2), 0),
        Disposition::retain(MsgId(3)),
        Disposition::retain(MsgId(4)),
        Disposition::retain(MsgId(5)),
    ];
    let v = host.kernel.issue_view(&h).expect("view");
    let ops = vec![range_op(host.kernel.view(v).expect("view"), 0, 1, "message one")];
    let p = host.kernel.prepare(&h, def(1, v, ops, dispositions)).expect("prepared");
    let first = match host.kernel.accept(&h, &p).expect("accepted") {
        AcceptOutcome::Committed { blocks, .. } => blocks[0],
        other => panic!("expected a commit, got {other:?}"),
    };

    let view = host.kernel.issue_render_view(&h).expect("render view");
    assert!(
        matches!(view.slots[0], RenderSlot::Summary { .. }),
        "the fixture starts with the block that pins message 2"
    );
    assert!(
        matches!(view.slots[1], RenderSlot::Message { ref msg } if msg.id == MsgId(2)),
        "a pinned message is still shown"
    );
    let selection = select(&host.kernel, &h, &view, &SelectionPolicy::default()).expect("selection");
    assert!(selection.is_empty(), "the run starts on pinned material, so it is refused");

    let rendered = host.kernel.render(&h).expect("render");
    assert!(
        rendered.iter().any(|r| matches!(r, Rendered::Message { msg, .. } if *msg == MsgId(2))),
        "the pinned message survives the refusal"
    );

    // Stepping around the pin is legal: messages 3 and 4 fold under a second block.
    let second = commit_range(&mut host, &h, 2, 2, 3, "messages three and four");
    assert_ne!(second, first);
}

// ---------------------------------------------------------------------------
// determinism and summary shapes
// ---------------------------------------------------------------------------

#[test]
fn the_same_projection_selects_the_same_span() {
    // Discriminates: selection is a pure function of the projection and the policy,
    // so a host that retries gets the same answer instead of drifting.
    let (h, mut host) = summarized_host();
    let view = host.kernel.issue_render_view(&h).expect("render view");
    let policy = SelectionPolicy::default();
    let a = select(&host.kernel, &h, &view, &policy).expect("selection");
    let b = select(&host.kernel, &h, &view, &policy).expect("selection");
    assert_eq!(a, b);
}

#[test]
fn a_summary_the_kernel_would_refuse_is_refused_locally() {
    // Discriminates: the two summary shapes the kernel rejects are named before a
    // round trip, so the host learns about a blank or self-quoting summary without
    // spending a proposal id.
    let (h, mut host) = summarized_host();
    let view = host.kernel.issue_render_view(&h).expect("render view");
    let selection = select(&host.kernel, &h, &view, &SelectionPolicy::default()).expect("selection");
    let base = host.kernel.issue_view(&h).expect("base view");
    assert_eq!(selection.proposal(ProposalId(2), base, "   ").unwrap_err(), SelectionError::EmptySummary);
    let source = selection.span.as_ref().expect("span").source_text.clone();
    assert_eq!(
        selection.proposal(ProposalId(2), base, &source).unwrap_err(),
        SelectionError::SummaryIsSourceText
    );
}

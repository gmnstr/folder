//! Advisory selection beyond the oldest prefix: what the policy proposes, what it
//! refuses, and the proof that it holds no acceptance authority.
//!
//! One file, one binary, no filesystem access. Every test names the behaviour it
//! discriminates in the comment above it, so a red test points at one rule.

use folder_core::budget;
use folder_core::history::{Authored, History};
use folder_core::journal::Host;
use folder_core::kernel::{
    AcceptOutcome, Accounted, BlockStatus, Defect, Disposition, Fault, FoldRange, OmitReason, Op, ProposalDef,
    RangeError, RangePoint, Rendered, RenderSlot, Retirement, MAX_RETAINED_VIEWS,
};
use folder_core::selection::{
    rollup, select, select_with, Rollup, RollupPolicy, SelectionError, SelectionPolicy, SelectionStaleness,
};
use folder_core::tiers;
use folder_core::{BlockId, GroupId, MsgId, ProposalId, ViewId};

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
fn range_op(view: &folder_core::kernel::View, start: usize, end: usize, summary: &str) -> Op {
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
    let selection = select(&host.kernel, &h, &view, &stated_selection()).expect("selection");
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
    let selection = select(&host.kernel, &h, &view, &stated_selection()).expect("selection");
    let p = selection.proposal(&host.kernel, &h, ProposalId(2), view.id, "messages three to six").expect("proposal");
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
    let selection = select(&host.kernel, &h, &view, &stated_selection()).expect("selection");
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
    let selection = select(&host.kernel, &h, &view, &stated_selection()).expect("selection");
    assert!(selection.staleness(&host.kernel, &h).is_fresh());

    let base = host.kernel.issue_view(&h).expect("base view");
    let p = selection.proposal(&host.kernel, &h, ProposalId(2), base, "messages three to six").expect("proposal");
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
    // Discriminates: acceptance revalidates, and so does planning. Once the span is
    // committed the same selection no longer describes the projection — the policy
    // refuses to rebuild the plan — and the kernel refuses the same prepared plan a
    // second time without any help from it.
    let (h, mut host) = summarized_host();
    let view = host.kernel.issue_render_view(&h).expect("render view");
    let selection = select(&host.kernel, &h, &view, &stated_selection()).expect("selection");
    let base = host.kernel.issue_view(&h).expect("base view");
    let p = selection.proposal(&host.kernel, &h, ProposalId(2), base, "messages three to six").expect("proposal");
    let prepared = host.kernel.prepare(&h, p).expect("prepared");
    let first = host.kernel.accept(&h, &prepared).expect("accepted");
    let AcceptOutcome::Committed { commit_rev, .. } = first else {
        panic!("expected a commit, got {first:?}");
    };

    let base = host.kernel.issue_view(&h).expect("base view");
    let again = selection.proposal(&host.kernel, &h, ProposalId(3), base, "messages three to six");
    assert_eq!(
        again.unwrap_err(),
        SelectionError::Stale(SelectionStaleness::MaterialMoved {
            msg: MsgId(3),
            planned: Accounted { retain: true, cover: None, omit: None },
            found: Accounted { retain: false, cover: Some(BlockId(2)), omit: None },
        }),
        "the span it proposed has been committed under it"
    );
    assert_eq!(
        host.kernel.accept(&h, &prepared).expect("a repeat yields its receipt"),
        AcceptOutcome::Duplicate { commit_rev },
        "the kernel does not apply an accepted plan twice"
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
    let selection = select(&host.kernel, &h, &view, &stated_selection()).expect("selection");
    assert!(selection.is_empty());

    let base = host.kernel.issue_view(&h).expect("base view");
    let p = selection.proposal(&host.kernel, &h, ProposalId(1), base, "unused").expect("proposal");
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
    let err = select(&host.kernel, &h, &view, &stated_selection()).unwrap_err();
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
    let err = select(&host.kernel, &h, &view, &stated_selection()).unwrap_err();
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
    let selection = select(&host.kernel, &h, &view, &stated_selection()).expect("selection");
    assert_eq!(selection.staleness(&host.kernel, &h), SelectionStaleness::Fresh);

    let mut h = h;
    h.append("message nine".to_string());
    assert_eq!(
        selection.staleness(&host.kernel, &h),
        SelectionStaleness::HistoryMoved { planned: selection.history_rev, found: h.rev() }
    );
}

/// A selection binds the projection it was read from. Once the kernel has evicted
/// that projection to keep its retained presentations bounded, the span cannot be
/// replanned or restated: the movement is reported as `ViewDropped`, with the same
/// answer a swept or never-seen view gets.
#[test]
fn a_selection_whose_projection_was_evicted_reports_a_dropped_view() {
    // Discriminates: eviction is a third way for a view to disappear, beside a
    // reconcile sweeping it and a view the host never held. A caller that only
    // knows the first two would treat an evicted selection as fresh.
    let (h, mut host) = summarized_host();
    let view = host.kernel.issue_render_view(&h).expect("render view");
    let selection = select(&host.kernel, &h, &view, &stated_selection()).expect("selection");
    for _ in 0..(MAX_RETAINED_VIEWS + 1) {
        host.kernel.issue_render_view(&h).expect("a projection is issued");
    }
    assert!(host.kernel.render_view(view.id).is_none(), "the selection's view was evicted");
    assert_eq!(
        selection.staleness(&host.kernel, &h),
        SelectionStaleness::ViewDropped(view.id),
        "an evicted projection is reported as dropped, not as fresh"
    );
}

// ---------------------------------------------------------------------------
// groups
// ---------------------------------------------------------------------------

#[test]
fn a_group_cut_by_the_recent_tail_does_not_starve_the_prefix() {
    // Discriminates: the run ends inside the group at messages 3 and 4, so no span may
    // carry half of it (`BoundarySplitsGroup`) and nothing is widened to swallow
    // message 4 — but the material in front of the group is still foldable, and a run
    // that stops at the first refusal would never propose it.
    let h = hist_with_pair(6);
    let mut host = Host::bootstrap(h.clone()).expect("bootstrap");
    let view = host.kernel.issue_render_view(&h).expect("render view");
    let policy = SelectionPolicy { keep_recent: 3, min_covered: 2, ..stated_selection() };
    let selection = select(&host.kernel, &h, &view, &policy).expect("selection");
    let span = selection.span.as_ref().expect("the prefix before the cut group is foldable");
    assert_eq!(span.covered, vec![MsgId(1), MsgId(2)], "the span ends before the group it cannot take");
    assert!(!span.covered.contains(&MsgId(3)) && !span.covered.contains(&MsgId(4)));

    // And the span is not merely plausible: the kernel accepts exactly this plan.
    let base = host.kernel.issue_view(&h).expect("base view");
    let p = selection.proposal(&host.kernel, &h, ProposalId(1), base, "messages one and two").expect("proposal");
    let prepared = host.kernel.prepare(&h, p).expect("prepare");
    let outcome = host.kernel.accept(&h, &prepared).expect("accept");
    assert!(
        matches!(&outcome, AcceptOutcome::Committed { blocks, .. } if blocks == &vec![BlockId(1)]),
        "expected one block over messages one and two, got {outcome:?}"
    );
}

#[test]
fn material_between_two_refusals_is_still_proposed() {
    // Discriminates: the run is bounded on both sides. A restored block still stands
    // over messages one and two even though no accounting entry points at it, so every
    // window that holds it whole is refused; the group at messages six and seven is cut
    // by the recent tail, so every window that reaches it is refused too. No prefix and
    // no suffix survives both refusals, yet messages two through five are ordinary
    // material and a policy that only shrinks from the ends leaves them on the table.
    //
    // A pin or a plain cover cannot play the interior obstacle: a block renders a
    // summary slot at the position it stands for, and that slot ends the run. Only an
    // inert block leaves the run intact and still refuses the spans over it.
    let g = GroupId(7);
    let mut h = History::new();
    for i in 1..=5 {
        h.append(format!("message {i}"));
    }
    h.append_grouped(vec![("message 6".to_string(), Some(g)), ("message 7".to_string(), Some(g))])
        .expect("group");
    h.append("message 8");
    let mut host = Host::bootstrap(h.clone()).expect("bootstrap");
    assert_eq!(commit_range(&mut host, &h, 1, 0, 1, "messages one and two"), BlockId(1));

    // Restore it: the accounting goes back to plain retains, so nothing points at the
    // block any more, but it stays active and `check_span_blocks` still refuses a span
    // that swallows it whole.
    let v = host.kernel.issue_view(&h).expect("view");
    let block = host.kernel.block_ref(BlockId(1)).expect("live block");
    let dispositions = h.items().iter().map(|m| Disposition::retain(m.id)).collect();
    let p = def(2, v, vec![Op::Restore { block }], dispositions);
    let prepared = host.kernel.prepare(&h, p).expect("prepare");
    host.kernel.accept(&h, &prepared).expect("accept");

    let view = host.kernel.issue_render_view(&h).expect("render view");
    assert!(
        view.slots.iter().all(|slot| matches!(slot, RenderSlot::Message { .. })),
        "the restored block renders inline, so one run reaches from message one to the cut group"
    );

    let policy = SelectionPolicy { keep_recent: 2, min_covered: 2, ..stated_selection() };
    let selection = select(&host.kernel, &h, &view, &policy).expect("selection");
    let span = selection.span.as_ref().expect("the material between the two refusals is foldable");
    assert_eq!(
        span.covered,
        vec![MsgId(2), MsgId(3), MsgId(4), MsgId(5)],
        "the span starts after the block it cannot take whole and ends before the cut group"
    );
    assert_eq!(span.source_text, "message 2\nmessage 3\nmessage 4\nmessage 5");

    // And the kernel accepts exactly this plan: the block is only partly overlapped,
    // which `check_span_blocks` allows.
    let base = host.kernel.issue_view(&h).expect("base view");
    let p = selection.proposal(&host.kernel, &h, ProposalId(3), base, "messages two to five").expect("proposal");
    let prepared = host.kernel.prepare(&h, p).expect("prepare");
    let outcome = host.kernel.accept(&h, &prepared).expect("accept");
    assert!(
        matches!(&outcome, AcceptOutcome::Committed { blocks, .. } if blocks == &vec![BlockId(2)]),
        "expected one block over messages two to five, got {outcome:?}"
    );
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
        let policy = SelectionPolicy { keep_recent, min_covered: 2, ..stated_selection() };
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
    let selection = select(&host.kernel, &h, &view, &stated_selection()).expect("selection");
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
    let policy = stated_selection();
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
    let selection = select(&host.kernel, &h, &view, &stated_selection()).expect("selection");
    let base = host.kernel.issue_view(&h).expect("base view");
    assert_eq!(selection.proposal(&host.kernel, &h, ProposalId(2), base, "   ").unwrap_err(), SelectionError::EmptySummary);
    let source = selection.span.as_ref().expect("span").source_text.clone();
    assert_eq!(
        selection.proposal(&host.kernel, &h, ProposalId(2), base, &source).unwrap_err(),
        SelectionError::SummaryIsSourceText
    );
}

// ---------------------------------------------------------------------------
// selection-to-prepare race
//
// The kernel fences `prepare` against `accept`. It does not fence `select`
// against `prepare`: a commit that lands in between is only seen if it changed
// something the plan restates. Everything below pins down which changes the
// selection can see today.
// ---------------------------------------------------------------------------

/// Commits one proposal of dispositions without any ops, i.e. restates the whole
/// binding and changes exactly the entries named by `change`.
fn restate(host: &mut Host, h: &History, proposal: u64, change: &dyn Fn(MsgId) -> Option<Disposition>) {
    let dispositions = h
        .items()
        .iter()
        .map(|m| change(m.id).unwrap_or(Disposition::retain(m.id)))
        .collect();
    let base = host.kernel.issue_view(h).expect("base view");
    let p = host.kernel.prepare(h, def(proposal, base, Vec::new(), dispositions)).expect("prepared");
    host.kernel.accept(h, &p).expect("accepted");
}

#[test]
fn a_commit_that_omitted_selected_material_is_refused_before_planning() {
    // Discriminates: the destructive direction. Message 3 is inside the span and
    // a newer commit drops it from the projection. The kernel's own checks cannot
    // see that — a plain cover over dropped material is not an overlap — so the
    // selection has to name it, and no plan may be built from it.
    let h = hist(8);
    let mut host = Host::bootstrap(h.clone()).expect("bootstrap");
    let view = host.kernel.issue_render_view(&h).expect("render view");
    let selection = select(&host.kernel, &h, &view, &stated_selection()).expect("selection");
    assert_eq!(
        selection.span.as_ref().expect("span").covered,
        (1..=6).map(MsgId).collect::<Vec<_>>()
    );

    restate(&mut host, &h, 1, &|id| {
        (id == MsgId(3)).then(|| Disposition::omit(id, OmitReason::PolicyBudget))
    });
    let dropped = host.kernel.render(&h).expect("render");
    assert!(
        !dropped.iter().any(|r| matches!(r, Rendered::Message { msg, .. } if *msg == MsgId(3))),
        "the newer commit took message 3 out of the projection"
    );

    let moved = SelectionStaleness::MaterialMoved {
        msg: MsgId(3),
        planned: Accounted { retain: true, cover: None, omit: None },
        found: Accounted { retain: false, cover: None, omit: Some(OmitReason::PolicyBudget) },
    };
    assert_eq!(selection.staleness(&host.kernel, &h), moved, "the omission is named, not waved through");

    let base = host.kernel.issue_view(&h).expect("base view");
    assert_eq!(
        selection
            .proposal(&host.kernel, &h, ProposalId(2), base, "messages one to six")
            .unwrap_err(),
        SelectionError::Stale(moved),
        "no plan exists for material the projection has dropped"
    );
    assert_eq!(
        host.kernel.state().accounting.get(&MsgId(3)),
        Some(&Accounted { retain: false, cover: None, omit: Some(OmitReason::PolicyBudget) }),
        "the dropped message is still dropped"
    );
}

#[test]
fn a_commit_that_pinned_selected_material_is_named_before_the_kernel_is_asked() {
    // Discriminates: the additive direction. `prepare` would refuse this plan as
    // well, but only after a plan exists; the selection names the moved entry
    // itself, so the policy never proposes a span the kernel has already covered.
    let h = hist(8);
    let mut host = Host::bootstrap(h.clone()).expect("bootstrap");
    let view = host.kernel.issue_render_view(&h).expect("render view");
    let selection = select(&host.kernel, &h, &view, &stated_selection()).expect("selection");

    let base = host.kernel.issue_view(&h).expect("base view");
    let ops = vec![range_op(host.kernel.view(base).expect("view"), 2, 3, "messages three and four")];
    let dispositions = h
        .items()
        .iter()
        .map(|m| match m.id {
            MsgId(3) => Disposition::pinned_cover(m.id, 0),
            MsgId(4) => Disposition::cover(m.id, 0),
            _ => Disposition::retain(m.id),
        })
        .collect();
    let p = host.kernel.prepare(&h, def(1, base, ops, dispositions)).expect("prepared");
    host.kernel.accept(&h, &p).expect("accepted");

    let moved = SelectionStaleness::MaterialMoved {
        msg: MsgId(3),
        planned: Accounted { retain: true, cover: None, omit: None },
        found: Accounted { retain: true, cover: Some(BlockId(1)), omit: None },
    };
    assert_eq!(selection.staleness(&host.kernel, &h), moved);

    let base = host.kernel.issue_view(&h).expect("base view");
    assert_eq!(
        selection
            .proposal(&host.kernel, &h, ProposalId(2), base, "messages one to six")
            .unwrap_err(),
        SelectionError::Stale(moved)
    );

    // The kernel still refuses a plan of the same shape on its own: the block that
    // now covers message 4 lies inside the span and the op does not name it.
    let base = host.kernel.issue_view(&h).expect("base view");
    let covered: Vec<MsgId> = (1..=6).map(MsgId).collect();
    let op = range_op(host.kernel.view(base).expect("view"), 0, 5, "messages one to six");
    let plan = def(2, base, vec![op], cover_with(&h, &covered));
    match host.kernel.prepare(&h, plan) {
        Err(Fault::Range { err: RangeError::UnnamedBlockInSpan { block }, .. }) => {
            assert_eq!(block, BlockId(1));
        }
        other => panic!("expected the kernel to name the block inside the span, got {other:?}"),
    }
}

#[test]
fn a_pinned_message_at_the_head_of_a_run_does_not_starve_the_rest_of_it() {
    // Discriminates: candidate starvation. Message 2 is pinned, so the run
    // [2, 3, 4] cannot be a span; the policy retries one message later and
    // proposes the intact group behind the refusal instead of dropping the run.
    let h = hist_with_pair(6);
    let mut host = Host::bootstrap(h.clone()).expect("bootstrap");
    let dispositions = vec![
        Disposition::cover(MsgId(1), 0),
        Disposition::pinned_cover(MsgId(2), 0),
        Disposition::retain(MsgId(3)),
        Disposition::retain(MsgId(4)),
        Disposition::retain(MsgId(5)),
        Disposition::retain(MsgId(6)),
    ];
    let v = host.kernel.issue_view(&h).expect("view");
    let ops = vec![range_op(host.kernel.view(v).expect("view"), 0, 1, "message one")];
    let p = host.kernel.prepare(&h, def(1, v, ops, dispositions)).expect("prepared");
    host.kernel.accept(&h, &p).expect("accepted");

    let view = host.kernel.issue_render_view(&h).expect("render view");
    let slots: Vec<&str> = view
        .slots
        .iter()
        .map(|s| match s {
            RenderSlot::Summary { .. } => "summary",
            RenderSlot::Message { .. } => "message",
        })
        .collect();
    assert_eq!(slots, ["summary", "message", "message", "message", "message", "message"]);

    let policy = SelectionPolicy { keep_recent: 2, min_covered: 2, ..stated_selection() };
    let selection = select(&host.kernel, &h, &view, &policy).expect("selection");
    let span = selection.span.as_ref().expect("the intact pair behind the pin");
    assert_eq!(span.covered, vec![MsgId(3), MsgId(4)], "the span starts after the refusal");
    assert_eq!(span.accounted, vec![Accounted { retain: true, cover: None, omit: None }; 2]);

    // And the span the policy now proposes is one the kernel accepts, end to end.
    let base = host.kernel.issue_view(&h).expect("base view");
    let plan = selection
        .proposal(&host.kernel, &h, ProposalId(2), base, "messages three and four")
        .expect("proposal");
    let prepared = host.kernel.prepare(&h, plan).expect("prepared");
    match host.kernel.accept(&h, &prepared).expect("accepted") {
        AcceptOutcome::Committed { blocks, .. } => assert_eq!(blocks, vec![BlockId(2)]),
        other => panic!("expected a commit, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// the render view's own revision
// ---------------------------------------------------------------------------

#[test]
fn a_render_view_names_the_revision_it_rendered() {
    // Discriminates: a render view describes the slots in it. Stamping the
    // kernel's accepted revision instead makes a view of an appended history
    // describe itself as older than the slots it carries, and `select` refuses a
    // projection that is in fact current.
    let base = hist(8);
    let mut host = Host::bootstrap(base.clone()).expect("bootstrap");
    let mut h = base;
    h.append("message 9");
    let view = host.kernel.issue_render_view(&h).expect("render view");
    assert_eq!(view.slots.len(), 9, "the view rendered the history it was handed");
    assert_eq!(
        view.history_rev,
        h.rev(),
        "REPRODUCTION: the view rendered revision 9 but names the kernel's revision 8"
    );
}

// ---------------------------------------------------------------------------
// blocks that no disposition points at
// ---------------------------------------------------------------------------

#[test]
fn a_restored_block_is_never_inside_the_proposed_span() {
    // Discriminates: a restored block still stands, and the kernel refuses any
    // span that contains it. Nothing in the accounting points at it, so the
    // message-level cover check cannot see it — only the block's own extent can.
    let (h, mut host) = summarized_host();
    let v = host.kernel.issue_view(&h).expect("view");
    let r = host.kernel.block_ref(BlockId(1)).expect("live block");
    let dispositions = h.items().iter().map(|m| Disposition::retain(m.id)).collect();
    let p = host.kernel.prepare(&h, def(2, v, vec![Op::Restore { block: r }], dispositions)).expect("prepared");
    host.kernel.accept(&h, &p).expect("accepted");

    let view = host.kernel.issue_render_view(&h).expect("render view");
    assert!(
        matches!(view.slots[0], RenderSlot::Message { ref msg } if msg.id == MsgId(1)),
        "the restored text stands inline"
    );

    let selection = select(&host.kernel, &h, &view, &stated_selection()).expect("selection");
    let span = selection.span.as_ref().expect("the material behind the restored block");
    assert_eq!(
        span.covered.first().copied(),
        Some(MsgId(2)),
        "the span starts past the restored block, so the block is not wholly inside it"
    );
    assert!(!span.covered.contains(&MsgId(1)), "the block's own first source stays out");

    // Partial overlap is the kernel's call, not the policy's: `check_span_blocks`
    // refuses a block that lies wholly inside the span, and this span starts inside
    // the restored block's extent. Mirroring that rule rather than being stricter
    // keeps the run behind the block available.
    let base = host.kernel.issue_view(&h).expect("base view");
    let plan = selection.proposal(&host.kernel, &h, ProposalId(3), base, "messages two to six").expect("proposal");
    host.kernel.prepare(&h, plan).expect("the kernel accepts the span the policy proposes");

    // The run taken whole is what the kernel refuses, and the policy stops short of
    // it instead of learning that at `prepare`.
    let base = host.kernel.issue_view(&h).expect("base view");
    let covered: Vec<MsgId> = (1..=6).map(MsgId).collect();
    let op = range_op(host.kernel.view(base).expect("view"), 0, 5, "messages one to six");
    match host.kernel.prepare(&h, def(4, base, vec![op], cover_with(&h, &covered))) {
        Err(Fault::Range { err: RangeError::UnnamedBlockInSpan { block }, .. }) => assert_eq!(block, BlockId(1)),
        other => panic!("expected the kernel to name the restored block, got {other:?}"),
    }
}

#[test]
fn an_independent_commit_leaves_the_selection_usable() {
    // Discriminates: the other direction — freshness is about the material the span
    // restates, not about the kernel revision. A commit that touches nothing inside
    // it (here the recent tail) bumps `kernel_rev` while leaving the span's messages
    // exactly as they were, so the selection stays usable and the plan still commits.
    //
    // The commit outside the span is built out of `carry`, not out of `retain`: a
    // retained message is an *assertion* about that message, and asserting message one
    // back as retained would silently drop the block that already covers it. `carry`
    // copies the accounting that exists, which is what "touches nothing" means. The
    // assertion after the commit is what makes the difference visible.
    let (h, mut host) = summarized_host();
    let view = host.kernel.issue_render_view(&h).expect("render view");
    let selection = select(&host.kernel, &h, &view, &stated_selection()).expect("selection");
    assert_eq!(
        selection.span.as_ref().expect("span").covered,
        (3..=6).map(MsgId).collect::<Vec<_>>()
    );

    let elsewhere = {
        let base = host.kernel.issue_view(&h).expect("base view");
        let ops = vec![range_op(host.kernel.view(base).expect("view"), 6, 7, "messages seven and eight")];
        let dispositions: Vec<Disposition> = h
            .items()
            .iter()
            .map(|m| match m.seq.0 {
                7 | 8 => Disposition::cover(m.id, 0),
                _ => Disposition::carry(m.id),
            })
            .collect();
        let p = host.kernel.prepare(&h, def(2, base, ops, dispositions)).expect("prepared");
        match host.kernel.accept(&h, &p).expect("accepted") {
            AcceptOutcome::Committed { blocks, .. } => {
                assert_eq!(blocks, vec![BlockId(2)]);
                blocks[0]
            }
            other => panic!("expected a commit, got {other:?}"),
        }
    };
    assert_eq!(elsewhere, BlockId(2));
    assert_eq!(
        host.kernel.state().accounting.get(&MsgId(1)).copied(),
        Some(Accounted { retain: false, cover: Some(BlockId(1)), omit: None }),
        "the block that was already there is copied, not restated"
    );
    assert_eq!(
        selection.staleness(&host.kernel, &h),
        SelectionStaleness::Fresh,
        "a commit outside the span is not movement inside it"
    );

    let base = host.kernel.issue_view(&h).expect("base view");
    let p = selection.proposal(&host.kernel, &h, ProposalId(3), base, "messages three to six").expect("proposal");
    let prepared = host.kernel.prepare(&h, p).expect("prepared");
    match host.kernel.accept(&h, &prepared).expect("accepted") {
        AcceptOutcome::Committed { blocks, .. } => assert_eq!(blocks, vec![BlockId(3)]),
        other => panic!("expected a commit, got {other:?}"),
    }
}

#[test]
fn a_dropped_message_outside_the_span_is_carried_not_resurrected() {
    // Carry copies the accounting that exists now, reason included. A commit that
    // drops a message outside the span is not movement inside it, so the span stays
    // usable — but the fold must not quietly stand that message again on the way
    // through, which is exactly what restating it as a plain retain would do.
    let h = hist(8);
    let mut host = Host::bootstrap(h.clone()).expect("bootstrap");
    let view = host.kernel.issue_render_view(&h).expect("render view");
    let selection = select(&host.kernel, &h, &view, &stated_selection()).expect("selection");
    assert_eq!(
        selection.span.as_ref().expect("span").covered,
        (1..=6).map(MsgId).collect::<Vec<_>>()
    );

    restate(&mut host, &h, 1, &|id| (id == MsgId(7)).then(|| Disposition::omit(id, OmitReason::PolicyBudget)));
    assert_eq!(
        selection.staleness(&host.kernel, &h),
        SelectionStaleness::Fresh,
        "message 7 is outside the span, so the span still describes itself"
    );

    let base = host.kernel.issue_view(&h).expect("base view");
    let def = selection.proposal(&host.kernel, &h, ProposalId(2), base, "messages one to six").expect("proposal");
    let carried = def.dispositions.iter().find(|d| d.msg == MsgId(7)).expect("message 7 is accounted for");
    assert!(carried.carry, "a message outside the span is carried, not restated");

    let prepared = host.kernel.prepare(&h, def).expect("prepared");
    host.kernel.accept(&h, &prepared).expect("accepted");

    assert_eq!(
        host.kernel.state().accounting.get(&MsgId(7)).copied(),
        Some(Accounted { retain: false, cover: None, omit: Some(OmitReason::PolicyBudget) }),
        "the reason the newer commit gave survives the fold"
    );
    let rendered = host.kernel.render(&h).expect("render");
    assert!(
        !rendered.iter().any(|r| matches!(r, Rendered::Message { msg, .. } if *msg == MsgId(7))),
        "the fold did not stand the dropped message again"
    );
}

// ---------------------------------------------------------------------------
// structured source
// ---------------------------------------------------------------------------

/// The span a default policy finds over `h`.
fn span_of(h: &History) -> folder_core::selection::SelectedSpan {
    let mut host = Host::bootstrap(h.clone()).expect("bootstrap");
    let view = host.kernel.issue_render_view(h).expect("render view");
    let selection = select(&host.kernel, h, &view, &stated_selection()).expect("selection");
    selection.span.expect("a span")
}

#[test]
fn a_span_keeps_each_message_identity_and_group() {
    // Discriminates: the structured source names the history's own messages — identity,
    // sequence and group — instead of positions inside a joined string, so a host that
    // rebuilds the span cannot lose a message, invent one, or lose its group.
    let h = hist_with_pair(6);
    let span = span_of(&h);
    assert_eq!(span.covered, vec![MsgId(1), MsgId(2), MsgId(3), MsgId(4)]);
    assert_eq!(
        span.sources.iter().map(|s| s.msg).collect::<Vec<_>>(),
        span.covered,
        "one source entry per covered message, in covered order"
    );
    for (source, item) in span.sources.iter().zip(h.items().iter()) {
        assert_eq!(source.msg, item.id);
        assert_eq!(source.seq, item.seq);
        assert_eq!(source.group, item.group);
        assert_eq!(source.content, item.content);
    }
    assert_eq!(span.sources[2].group, Some(GroupId(1)), "message 3 is half of the pair");
    assert_eq!(span.sources[3].group, Some(GroupId(1)), "message 4 is the other half");
    assert_eq!(span.sources[0].group, None, "message 1 belongs to no group");
    assert_eq!(
        span.source_text,
        span.sources.iter().map(|s| s.content.as_str()).collect::<Vec<_>>().join("\n"),
        "the joined text is still exactly the form the kernel compares a summary against"
    );
}

#[test]
fn a_newline_inside_a_message_is_not_a_message_boundary() {
    // Discriminates: two histories whose spans join to the same text. `source_text`
    // cannot tell them apart — and must not, because the kernel compares a summary
    // against exactly that join — so only `sources` carries the boundary.
    let first = {
        let mut h = History::new();
        h.append("alpha\nbeta".to_string());
        h.append("gamma".to_string());
        h.append("tail one".to_string());
        h.append("tail two".to_string());
        h
    };
    let second = {
        let mut h = History::new();
        h.append("alpha".to_string());
        h.append("beta\ngamma".to_string());
        h.append("tail one".to_string());
        h.append("tail two".to_string());
        h
    };
    let a = span_of(&first);
    let b = span_of(&second);
    assert_eq!(a.covered, vec![MsgId(1), MsgId(2)]);
    assert_eq!(b.covered, vec![MsgId(1), MsgId(2)]);
    assert_eq!(a.source_text, "alpha\nbeta\ngamma");
    assert_eq!(a.source_text, b.source_text, "the same text by construction");
    assert_eq!(a.sources[0].content, "alpha\nbeta");
    assert_eq!(a.sources[1].content, "gamma");
    assert_eq!(b.sources[0].content, "alpha");
    assert_eq!(b.sources[1].content, "beta\ngamma");
    assert_ne!(a.sources, b.sources, "the same text, two different sources");
}

#[test]
fn a_window_that_spans_a_hidden_message_is_refused() {
    // Message three is omitted, so the run reads one, two, four, five, six: no
    // window that reaches across the omission is a stretch of the history, however
    // plausible its two endpoints look apart.
    let h = hist(8);
    let mut host = Host::bootstrap(h.clone()).expect("bootstrap");
    restate(&mut host, &h, 1, &|id| (id == MsgId(3)).then(|| Disposition::omit(id, OmitReason::PolicyBudget)));

    let view = host.kernel.issue_render_view(&h).expect("render view");
    let selection = select(&host.kernel, &h, &view, &stated_selection()).expect("selection");
    let span = selection.span.expect("the material after the omission is still foldable");
    assert_eq!(span.covered, vec![MsgId(4), MsgId(5), MsgId(6)], "a span may not reach across a message the projection cannot show");
    assert_eq!(span.sources.len(), 3);
    assert_eq!(span.source_text, "message 4\nmessage 5\nmessage 6");
}

#[test]
fn a_sparse_projection_has_no_span() {
    // Every other message is omitted, so no two slots of the run are neighbours in
    // the history and no window of two or more messages is a span. This asserts the
    // answer only, at a size where the search has to examine a lot of windows to
    // reach it; what that costs is measured in
    // `docs/evidence/2026-11-01-selection-index.md`, not here, because a test
    // that asserts a duration fails on a loaded machine rather than on a defect.
    let h = hist(2000);
    let mut host = Host::bootstrap(h.clone()).expect("bootstrap");
    restate(&mut host, &h, 1, &|id| (id.0 % 2 == 0).then(|| Disposition::omit(id, OmitReason::PolicyBudget)));

    let view = host.kernel.issue_render_view(&h).expect("render view");
    let selection = select(&host.kernel, &h, &view, &stated_selection()).expect("selection");
    assert!(selection.is_empty(), "no window spans an omission, so there is nothing to propose");
}

#[test]
fn a_window_is_not_proved_by_its_endpoints_alone() {
    // The kernel cannot issue a view whose slot is not a message it holds — it renders
    // from the same history — but `select` takes a projection and decides for itself
    // whether a window is a stretch of the history. Ends that are contiguous say
    // nothing about a slot between them that the history does not hold, so the screen
    // counts located slots instead of trusting the pair.
    let h = hist(6);
    let mut host = Host::bootstrap(h.clone()).expect("bootstrap");
    let mut view = host.kernel.issue_render_view(&h).expect("render view");
    match &mut view.slots[1] {
        RenderSlot::Message { msg } => msg.id = MsgId(99),
        other => panic!("expected a message slot, got {other:?}"),
    }

    let policy = SelectionPolicy { keep_recent: 0, min_covered: 2, ..stated_selection() };
    let selection = select(&host.kernel, &h, &view, &policy).expect("selection");
    let span = selection.span.expect("the located material is still foldable");
    assert_eq!(
        span.covered,
        vec![MsgId(3), MsgId(4), MsgId(5), MsgId(6)],
        "every slot of a window has to be a message the window covers"
    );
    assert!(!span.covered.contains(&MsgId(2)), "a slot the history does not hold is not foldable material");
}

/// The view is a claim about the projection, and a projection can move without the
/// history moving: a commit that omits a message changes what the kernel would
/// render and leaves `history.rev()` alone, so a view issued before it still lists
/// the message. Freshness cannot see this either way — the selection snapshots the
/// accounting *now*, finds the omission already recorded there, and calls itself
/// fresh. The question the selector has to ask instead is whether the material the
/// view shows is still material at all.
#[test]
fn a_view_issued_before_an_omission_does_not_still_hold_it() {
    // Discriminates: the exact high-severity case. Issue the view, then drop message
    // three behind it. Reading the old view with the new accounting must not produce
    // a span over message three, because the plan would stand it again.
    //
    // This test is about the selector only. It asks what the policy proposes and stops
    // there, so it keeps holding whatever the kernel decides to accept — the kernel's
    // own behaviour is characterised separately, in
    // `the_kernel_accepts_what_the_advisory_selector_must_refuse`.
    let h = hist(8);
    let mut host = Host::bootstrap(h.clone()).expect("bootstrap");
    let view = host.kernel.issue_render_view(&h).expect("render view");
    restate(&mut host, &h, 1, &|id| (id == MsgId(3)).then(|| Disposition::omit(id, OmitReason::PolicyBudget)));

    let selection = select(&host.kernel, &h, &view, &stated_selection()).expect("selection");
    let span = selection.span.expect("the material after the omission is still foldable");
    assert_eq!(
        span.covered,
        vec![MsgId(4), MsgId(5), MsgId(6)],
        "a message the kernel no longer renders is not material the policy may stand again"
    );
    assert_eq!(span.source_text, "message 4\nmessage 5\nmessage 6");
}

#[test]
fn the_kernel_accepts_what_the_advisory_selector_must_refuse() {
    // Characterisation of the kernel's layer, not a claim about how it ought to behave:
    // the omission fence belongs to the advisory selector, not to the kernel. A commit
    // that omits a message leaves no cover behind, so a later plan that plainly covers
    // that message is not an overlap and the kernel accepts it — the message comes back,
    // now hidden under a block. The kernel validates what a plan states and keeps no
    // memory of the earlier omission to fence against; `select` is the enforcement point,
    // and this acceptance is why that guard is the only thing standing between a stale
    // view and resurrected material.
    //
    // Historical note: if the kernel ever grows a rule that refuses such a plan, this is
    // the test that changes — to the refusal — and
    // `a_view_issued_before_an_omission_does_not_still_hold_it` is expected to keep
    // passing unchanged, because it never asks the kernel to accept anything.
    let h = hist(8);
    let mut host = Host::bootstrap(h.clone()).expect("bootstrap");
    restate(&mut host, &h, 1, &|id| (id == MsgId(3)).then(|| Disposition::omit(id, OmitReason::PolicyBudget)));

    let base = host.kernel.issue_view(&h).expect("base view");
    let ops = vec![range_op(host.kernel.view(base).expect("view"), 0, 5, "messages one to six")];
    let covered: Vec<MsgId> = (1..=6).map(MsgId).collect();
    let p = host.kernel.prepare(&h, def(2, base, ops, cover_with(&h, &covered))).expect("prepared");
    assert!(
        matches!(host.kernel.accept(&h, &p).expect("accepted"), AcceptOutcome::Committed { .. }),
        "the kernel accepts a plan that covers the omitted message, so select has to refuse it"
    );
    assert_eq!(
        host.kernel.state().accounting.get(&MsgId(3)).copied(),
        Some(Accounted { retain: false, cover: Some(BlockId(1)), omit: None }),
        "the accepted plan covers the message the earlier commit dropped"
    );
}

// ---------------------------------------------------------------------------
// rollups: one level over blocks that already exist
// ---------------------------------------------------------------------------

/// Fold a stretch into a block and carry everything else, so a fixture can hold
/// several blocks at once. `commit_range` restates the other messages as retained,
/// which silently drops the coverage of any block that was already there.
fn commit_block(host: &mut Host, h: &History, proposal: u64, start: usize, end: usize, summary: &str) -> BlockId {
    commit_block_at_tier(host, h, proposal, start, end, summary, tiers::SUMMARY)
}

fn commit_block_at_tier(
    host: &mut Host,
    h: &History,
    proposal: u64,
    start: usize,
    end: usize,
    summary: &str,
    tier: u8,
) -> BlockId {
    let base = host.kernel.issue_view(h).expect("base view");
    let mut op = range_op(host.kernel.view(base).expect("view"), start, end, summary);
    match &mut op {
        Op::FoldRange { tier: chosen, .. } => *chosen = tier,
        other => panic!("expected a range fold, got {other:?}"),
    }
    let dispositions: Vec<Disposition> = h
        .items()
        .iter()
        .enumerate()
        .map(|(at, m)| if at >= start && at <= end { Disposition::cover(m.id, 0) } else { Disposition::carry(m.id) })
        .collect();
    let p = host.kernel.prepare(h, def(proposal, base, vec![op], dispositions)).expect("prepared");
    match host.kernel.accept(h, &p).expect("accepted") {
        AcceptOutcome::Committed { blocks, .. } => blocks[0],
        other => panic!("expected a commit, got {other:?}"),
    }
}

fn status_of(host: &Host, block: BlockId) -> BlockStatus {
    host.kernel.state().blocks.get(&block).expect("a live block").status.clone()
}

fn cover_of(host: &Host, msg: MsgId) -> Option<BlockId> {
    host.kernel.state().accounting.get(&msg).and_then(|a| a.cover)
}

/// Two blocks over adjacent material become one block one level above them, and the
/// kernel retires both children and moves their coverage up to the new block.
#[test]
fn an_adjacent_pair_of_blocks_rolls_up() {
    let h = hist(8);
    let mut host = Host::bootstrap(h.clone()).expect("bootstrap");
    let first = commit_block(&mut host, &h, 1, 0, 1, "messages one and two");
    let second = commit_block(&mut host, &h, 2, 2, 3, "messages three and four");
    assert_eq!((first, second), (BlockId(1), BlockId(2)));

    let picked = rollup(&host.kernel, &h, &stated_rollup()).expect("a rollup");
    assert_eq!(picked.children, vec![BlockId(1), BlockId(2)]);
    assert_eq!(picked.covered, vec![MsgId(1), MsgId(2), MsgId(3), MsgId(4)]);
    assert_eq!(picked.tier, tiers::deeper(tiers::SUMMARY), "one level above the children");

    let base = host.kernel.issue_view(&h).expect("base view");
    let p = picked
        .proposal(&host.kernel, &h, ProposalId(3), base, "the first four messages")
        .expect("proposal");
    let accepted = host.kernel.prepare(&h, p).expect("prepared");
    let AcceptOutcome::Committed { blocks, .. } = host.kernel.accept(&h, &accepted).expect("accepted") else {
        panic!("expected a commit");
    };
    assert_eq!(blocks, vec![BlockId(3)], "the rollup is one op and one block");
    assert_eq!(
        status_of(&host, BlockId(1)),
        BlockStatus::Retired(Retirement::Consumed(BlockId(3))),
        "the first child is consumed by the block that stands for it"
    );
    assert_eq!(
        status_of(&host, BlockId(2)),
        BlockStatus::Retired(Retirement::Consumed(BlockId(3))),
        "the second child is consumed too"
    );
    for msg in 1..=4 {
        assert_eq!(
            cover_of(&host, MsgId(msg)),
            Some(BlockId(3)),
            "the coverage of message {} moved up to the rollup",
            msg
        );
    }
}

/// A rollup asks for the level its children justify, and a second level is a second
/// call after the first commit — the policy never plans two levels at once.
#[test]
fn a_rollup_asks_for_the_level_its_children_justify() {
    let h = hist(8);
    let mut host = Host::bootstrap(h.clone()).expect("bootstrap");
    commit_block(&mut host, &h, 1, 0, 1, "messages one and two");
    commit_block(&mut host, &h, 2, 2, 3, "messages three and four");

    let first_level = rollup(&host.kernel, &h, &stated_rollup()).expect("a rollup");
    let base = host.kernel.issue_view(&h).expect("base view");
    let p = first_level
        .proposal(&host.kernel, &h, ProposalId(3), base, "the first four messages")
        .expect("proposal");
    let prepared = host.kernel.prepare(&h, p).expect("prepared");
    assert!(matches!(
        host.kernel.accept(&h, &prepared).expect("accepted"),
        AcceptOutcome::Committed { .. }
    ));
    let rolled = BlockId(3);

    let tail = commit_block(&mut host, &h, 4, 4, 5, "messages five and six");
    let second_level = rollup(&host.kernel, &h, &stated_rollup()).expect("a second rollup");
    assert_eq!(second_level.children, vec![rolled, tail]);
    assert_eq!(
        second_level.tier,
        tiers::deeper(tiers::ROLLUP),
        "one above the deepest child, which is the rollup under it"
    );
}

/// At the top of the scale no level above exists: the kernel would accept a tie, the
/// policy does not ask for one.
#[test]
fn a_rollup_at_the_top_of_the_scale_is_refused() {
    let h = hist(8);
    let mut host = Host::bootstrap(h.clone()).expect("bootstrap");
    let top = commit_block_at_tier(&mut host, &h, 1, 0, 1, "at the top", u8::MAX);
    let next = commit_block(&mut host, &h, 2, 2, 3, "messages three and four");

    assert_eq!(
        rollup(&host.kernel, &h, &stated_rollup()),
        None,
        "no level exists above u8::MAX, so nothing is picked"
    );
    let hand_built = Rollup {
        store: host.kernel.identity().0,
        children: vec![top, next],
        covered: vec![MsgId(1), MsgId(2), MsgId(3), MsgId(4)],
        versions: vec![0, 0],
        summaries: vec![String::new(); 2],
        tier: tiers::ROLLUP,
    };
    let base = host.kernel.issue_view(&h).expect("base view");
    assert_eq!(
        hand_built
            .proposal(&host.kernel, &h, ProposalId(3), base, "all four")
            .unwrap_err(),
        SelectionError::TierExhausted,
        "the tier is recomputed from the children, never taken from the rollup"
    );
}

/// A child that is gone is refused before anything is planned: missing, unfolded, or
/// covering material it no longer stands for.
#[test]
fn a_rollup_over_a_block_that_is_gone_is_refused() {
    let h = hist(8);
    let mut host = Host::bootstrap(h.clone()).expect("bootstrap");
    let first = commit_block(&mut host, &h, 1, 0, 1, "messages one and two");
    let second = commit_block(&mut host, &h, 2, 2, 3, "messages three and four");

    let missing = Rollup {
        store: host.kernel.identity().0,
        children: vec![first, BlockId(99)],
        covered: vec![MsgId(1), MsgId(2), MsgId(3), MsgId(4)],
        versions: vec![0, 0],
        summaries: vec![String::new(); 2],
        tier: tiers::ROLLUP,
    };
    let base = host.kernel.issue_view(&h).expect("base view");
    assert_eq!(
        missing
            .proposal(&host.kernel, &h, ProposalId(3), base, "all four")
            .unwrap_err(),
        SelectionError::RollupMoved { block: BlockId(99) },
        "a block the kernel does not hold cannot be consumed"
    );

    let base = host.kernel.issue_view(&h).expect("base view");
    let unfold = Op::Unfold { block: host.kernel.block_ref(second).expect("live block") };
    let dispositions: Vec<Disposition> = h.items().iter().map(|m| Disposition::carry(m.id)).collect();
    let p = host.kernel.prepare(&h, def(3, base, vec![unfold], dispositions)).expect("prepared");
    assert!(matches!(
        host.kernel.accept(&h, &p).expect("accepted"),
        AcceptOutcome::Committed { .. }
    ));
    assert_eq!(status_of(&host, second), BlockStatus::Retired(Retirement::Unfolded));

    let retired = Rollup {
        store: host.kernel.identity().0,
        children: vec![first, second],
        covered: vec![MsgId(1), MsgId(2), MsgId(3), MsgId(4)],
        versions: vec![0, 0],
        summaries: vec![String::new(); 2],
        tier: tiers::ROLLUP,
    };
    let base = host.kernel.issue_view(&h).expect("base view");
    assert_eq!(
        retired
            .proposal(&host.kernel, &h, ProposalId(4), base, "all four")
            .unwrap_err(),
        SelectionError::RollupMoved { block: second },
        "an unfolded child is not a child any more"
    );
}

/// Children two blocks apart are refused by the policy, although the kernel accepts
/// them — see `the_kernel_still_accepts_a_rollup_the_policy_would_refuse`.
#[test]
fn a_rollup_over_non_adjacent_blocks_is_refused() {
    let h = hist(8);
    let mut host = Host::bootstrap(h.clone()).expect("bootstrap");
    let first = commit_block(&mut host, &h, 1, 0, 1, "messages one and two");
    let second = commit_block(&mut host, &h, 2, 4, 5, "messages five and six");
    assert_eq!(rollup(&host.kernel, &h, &stated_rollup()), None, "nothing adjacent to pair up");

    let spanned = Rollup {
        store: host.kernel.identity().0,
        children: vec![first, second],
        covered: vec![MsgId(1), MsgId(2), MsgId(5), MsgId(6)],
        versions: vec![0, 0],
        summaries: vec![String::new(); 2],
        tier: tiers::ROLLUP,
    };
    let base = host.kernel.issue_view(&h).expect("base view");
    assert_eq!(
        spanned
            .proposal(&host.kernel, &h, ProposalId(3), base, "two ends")
            .unwrap_err(),
        SelectionError::RollupNotContiguous { block: second },
        "the second child does not continue the stretch the first one ends"
    );
}

/// Characterisation, not endorsement: the kernel accepts a rollup over non-adjacent
/// children, and the block it makes claims a stretch it does not own — messages one
/// and two with five and six covered, three and four still loose inside its span.
/// The policy refuses to make one; the kernel does not refuse to accept one.
#[test]
fn the_kernel_still_accepts_a_rollup_the_policy_would_refuse() {
    let h = hist(8);
    let mut host = Host::bootstrap(h.clone()).expect("bootstrap");
    let first = commit_block(&mut host, &h, 1, 0, 1, "messages one and two");
    let second = commit_block(&mut host, &h, 2, 4, 5, "messages five and six");

    let base = host.kernel.issue_view(&h).expect("base view");
    let op = Op::Fold {
        sources: Vec::new(),
        children: vec![first, second],
        summary: "two ends".to_string(),
        tier: tiers::ROLLUP,
    };
    let dispositions: Vec<Disposition> = h.items().iter().map(|m| Disposition::carry(m.id)).collect();
    let p = host
        .kernel
        .prepare(&h, def(3, base, vec![op], dispositions))
        .expect("the kernel accepts non-adjacent children");
    let AcceptOutcome::Committed { blocks, .. } = host.kernel.accept(&h, &p).expect("accepted") else {
        panic!("expected a commit");
    };
    assert_eq!(blocks, vec![BlockId(3)], "observed kernel behaviour: the rollup commits");
    assert_eq!(
        [
            cover_of(&host, MsgId(1)),
            cover_of(&host, MsgId(2)),
            cover_of(&host, MsgId(5)),
            cover_of(&host, MsgId(6)),
        ],
        [Some(BlockId(3)); 4],
        "observed kernel behaviour: the children's coverage moved up"
    );
    assert_eq!(
        (cover_of(&host, MsgId(3)), cover_of(&host, MsgId(4))),
        (None, None),
        "observed kernel behaviour: messages three and four stay loose inside the span the block now renders"
    );
}

/// The fan-in cap bounds one rollup; the rest of the stretch is left for the next
/// call, so a wider cap is a decision the host makes, not one the policy drifts into.
#[test]
fn a_rollup_respects_the_fan_in_cap() {
    let h = hist(8);
    let mut host = Host::bootstrap(h.clone()).expect("bootstrap");
    commit_block(&mut host, &h, 1, 0, 1, "messages one and two");
    commit_block(&mut host, &h, 2, 2, 3, "messages three and four");
    commit_block(&mut host, &h, 3, 4, 5, "messages five and six");

    let capped = rollup(&host.kernel, &h, &RollupPolicy { max_children: 2 }).expect("a rollup");
    assert_eq!(capped.children.len(), 2, "a cap of two consumes two");
    assert_eq!(capped.children, vec![BlockId(1), BlockId(2)]);

    let wider = rollup(&host.kernel, &h, &RollupPolicy { max_children: 3 }).expect("a rollup");
    assert_eq!(wider.children, vec![BlockId(1), BlockId(2), BlockId(3)]);
    assert_eq!(wider.covered.len(), 6, "three children cover six messages");
}

/// A cap below two is the off switch, and it says so at the door: zero used to read
/// as "no cap at all" and one as "never fills", so a host that switched the policy
/// off got either everything or nothing depending on which number it picked.
///
/// The two numbers are off for different reasons, and only the first is the guard's
/// doing: zero would otherwise walk the scan as if the cap did not exist, so the
/// guard is what stops it. One stops on its own — the group loop breaks before a
/// group can reach two children, so `build_rollup` is never asked. The assertion
/// below records both outcomes; it does not credit the guard with both.
#[test]
fn a_rollup_policy_below_two_children_is_off() {
    let h = hist(8);
    let mut host = Host::bootstrap(h.clone()).expect("bootstrap");
    commit_block(&mut host, &h, 1, 0, 1, "messages one and two");
    commit_block(&mut host, &h, 2, 2, 3, "messages three and four");
    commit_block(&mut host, &h, 3, 4, 5, "messages five and six");

    assert_eq!(
        rollup(&host.kernel, &h, &RollupPolicy { max_children: 0 }),
        None,
        "a cap of zero selects nothing; it is not an unbounded fan-in"
    );
    assert_eq!(
        rollup(&host.kernel, &h, &RollupPolicy { max_children: 1 }),
        None,
        "one child is not a level, so a cap of one selects nothing either"
    );
    assert!(
        rollup(&host.kernel, &h, &RollupPolicy { max_children: 2 }).is_some(),
        "and the same state rolls up once the cap can hold a pair"
    );
}

/// A block at the top of the scale cannot be nested, so it is a barrier — not the end
/// of the scan. The material behind it is still foldable, and returning `None` there
/// would starve every later pair in the state.
#[test]
fn a_top_of_scale_block_does_not_starve_later_pairs() {
    let h = hist(8);
    let mut host = Host::bootstrap(h.clone()).expect("bootstrap");
    let top = commit_block_at_tier(&mut host, &h, 1, 0, 1, "at the top", u8::MAX);
    let first = commit_block(&mut host, &h, 2, 2, 3, "messages three and four");
    let second = commit_block(&mut host, &h, 3, 4, 5, "messages five and six");

    let picked = rollup(&host.kernel, &h, &stated_rollup()).expect("the pair behind it");
    assert_eq!(
        picked.children,
        vec![first, second],
        "the top-of-scale block is a barrier, and the pair behind it is still a pair"
    );
    assert!(!picked.children.contains(&top), "a block nothing can stand above is not a child");
    assert_eq!(
        picked.tier,
        tiers::deeper(tiers::SUMMARY),
        "the level comes from the children that were actually picked"
    );
}

/// A child whose summary was rewritten keeps its block, its epoch and its material, so
/// every other check passes and the rollup would describe text that is no longer there.
#[test]
fn a_refolded_child_refuses_the_stale_rollup() {
    let h = hist(8);
    let mut host = Host::bootstrap(h.clone()).expect("bootstrap");
    let first = commit_block(&mut host, &h, 1, 0, 1, "messages one and two");
    let second = commit_block(&mut host, &h, 2, 2, 3, "messages three and four");

    let picked = rollup(&host.kernel, &h, &stated_rollup()).expect("a pair to roll up");
    assert_eq!(picked.children, vec![first, second]);
    assert_eq!(picked.versions, vec![0, 0], "neither child has been rewritten yet");

    let restore = Op::Restore { block: host.kernel.block_ref(first).expect("live block") };
    let dispositions: Vec<Disposition> = h.items().iter().map(|m| Disposition::carry(m.id)).collect();
    let base = host.kernel.issue_view(&h).expect("base view");
    let p = host.kernel.prepare(&h, def(3, base, vec![restore], dispositions)).expect("prepared");
    assert!(matches!(
        host.kernel.accept(&h, &p).expect("accepted"),
        AcceptOutcome::Committed { .. }
    ));

    let refold = Op::Refold {
        block: host.kernel.block_ref(first).expect("live block"),
        summary: "the opening pair, told again".to_string(),
        tier: None,
    };
    let dispositions: Vec<Disposition> = h.items().iter().map(|m| Disposition::carry(m.id)).collect();
    let base = host.kernel.issue_view(&h).expect("base view");
    let p = host.kernel.prepare(&h, def(4, base, vec![refold], dispositions)).expect("prepared");
    assert!(matches!(
        host.kernel.accept(&h, &p).expect("accepted"),
        AcceptOutcome::Committed { .. }
    ));

    let base = host.kernel.issue_view(&h).expect("base view");
    assert_eq!(
        picked
            .proposal(&host.kernel, &h, ProposalId(5), base, "all four")
            .unwrap_err(),
        SelectionError::RollupSummaryMoved { block: first },
        "the child's summary was replaced since the rollup was picked"
    );

    let fresh = rollup(&host.kernel, &h, &stated_rollup()).expect("a pair to roll up");
    assert_eq!(fresh.versions, vec![1, 0], "the rewritten child is named with its new version");
    let base = host.kernel.issue_view(&h).expect("base view");
    assert!(
        fresh.proposal(&host.kernel, &h, ProposalId(6), base, "all four").is_ok(),
        "reading the child again is the remedy, and it works"
    );
}

/// A versions vector that does not describe these children is not the refold case.
/// The refold story says the block is the same and its text moved, and the remedy is
/// to read the child again; a vector of the wrong length says the rollup was picked
/// from other children, and the remedy is to pick again. The two are told apart
/// before any child is inspected, so the wrong remedy is never handed out.
#[test]
fn a_rollup_with_versions_of_the_wrong_length_is_refused_as_moved() {
    let h = hist(8);
    let mut host = Host::bootstrap(h.clone()).expect("bootstrap");
    let first = commit_block(&mut host, &h, 1, 0, 1, "messages one and two");
    let second = commit_block(&mut host, &h, 2, 2, 3, "messages three and four");

    let picked = rollup(&host.kernel, &h, &stated_rollup()).expect("a pair to roll up");
    assert_eq!(picked.versions.len(), picked.children.len());

    let short = Rollup { versions: vec![0], ..picked.clone() };
    let base = host.kernel.issue_view(&h).expect("base view");
    assert_eq!(
        short
            .proposal(&host.kernel, &h, ProposalId(3), base, "all four")
            .unwrap_err(),
        SelectionError::RollupMoved { block: first },
        "a short vector cannot describe these children, so it is not a moved summary"
    );

    let long = Rollup { versions: vec![0, 0, 0], ..picked.clone() };
    let base = host.kernel.issue_view(&h).expect("base view");
    assert_eq!(
        long
            .proposal(&host.kernel, &h, ProposalId(4), base, "all four")
            .unwrap_err(),
        SelectionError::RollupMoved { block: first },
        "a long vector names children this rollup does not, so it is not a moved summary"
    );

    assert_eq!(picked.children, vec![first, second]);
    let base = host.kernel.issue_view(&h).expect("base view");
    assert!(
        picked.proposal(&host.kernel, &h, ProposalId(5), base, "all four").is_ok(),
        "the pick itself is still usable; only the doctored copies are not"
    );
}

// ---------------------------------------------------------------------------
// cost: the estimator seam and the gross-release floor
// ---------------------------------------------------------------------------

/// One token per character. Three times what `CharsPerToken` reports for
/// nine-character ASCII, and a different number for every input that is not a
/// multiple of four.
struct OnePerChar;

impl budget::Estimator for OnePerChar {
    fn tokens(&self, text: &str) -> u64 {
        text.chars().count() as u64
    }
}

#[test]
fn the_callers_estimator_decides_the_release_and_so_the_floor() {
    // Discriminates: the release figure comes from the estimator the caller passed, not
    // from a rule private to this module. `hist(8)` is eight nine-character messages, so
    // the six-message prefix a default policy leaves foldable is 18 tokens under the
    // shipped rule and 54 under one-per-character. A floor of 30 sits between the two:
    // the span is refused when measured with the default rule and proposed when measured
    // with the caller's. A selection that kept its own copy of the ÷4 rule — or ignored
    // the parameter — would give the same answer twice and fail one of these assertions.
    let h = hist(8);
    let mut host = Host::bootstrap(h.clone()).expect("bootstrap");
    let view = host.kernel.issue_render_view(&h).expect("render view");

    let shipped = select(&host.kernel, &h, &view, &stated_selection())
        .expect("selection")
        .span
        .expect("a span");
    assert_eq!(shipped.covered.len(), 6, "the six messages before the recent tail");
    assert_eq!(shipped.estimated_release, 18, "six messages of nine characters, four characters per token");

    let measured = select_with(&host.kernel, &h, &view, &stated_selection(), &OnePerChar)
        .expect("selection")
        .span
        .expect("a span");
    assert_eq!(measured.covered, shipped.covered, "the same span, measured differently");
    assert_eq!(measured.source_text, shipped.source_text);
    assert_eq!(measured.estimated_release, 54, "six messages of nine characters, one token per character");

    let policy = SelectionPolicy { min_release: 30, ..stated_selection() };
    assert!(
        select(&host.kernel, &h, &view, &policy).expect("selection").is_empty(),
        "18 estimated tokens do not clear a floor of 30"
    );
    let gated = select_with(&host.kernel, &h, &view, &policy, &OnePerChar).expect("selection");
    let span = gated.span.expect("54 estimated tokens clear the same floor");
    assert_eq!(span.covered, shipped.covered);
    assert_eq!(span.estimated_release, 54);
}

#[test]
fn a_span_below_the_release_floor_is_simply_not_proposed() {
    // Discriminates: the refusal style. A floor above every candidate ends in an empty
    // selection — `Ok`, `is_empty`, `span: None` — and not in an error, so a host reads
    // the same "nothing to do" it reads when the structural rules refuse and does not
    // have to tell "too small to bother" apart from "nothing foldable".
    //
    // Every window over this projection is refused for cost: the longest is the
    // six-message 18-token prefix, and the floor is 19. The ungated policy over the same
    // projection still proposes that prefix, so the emptiness is the floor's doing.
    let h = hist(8);
    let mut host = Host::bootstrap(h.clone()).expect("bootstrap");
    let view = host.kernel.issue_render_view(&h).expect("render view");

    let policy = SelectionPolicy { min_release: 19, ..stated_selection() };
    let selection = select(&host.kernel, &h, &view, &policy).expect("an empty selection is not an error");
    assert!(selection.is_empty());
    assert!(selection.span.is_none());
    let base = host.kernel.issue_view(&h).expect("base view");
    let p = selection
        .proposal(&host.kernel, &h, ProposalId(1), base, "nothing")
        .expect("an empty selection still proposes");
    assert!(p.ops.is_empty(), "there is no span, so there is nothing to plan");
    let prepared = host.kernel.prepare(&h, p).expect("prepared");
    assert_eq!(host.kernel.accept(&h, &prepared).expect("accepted"), AcceptOutcome::NoOp);

    let ungated = select(&host.kernel, &h, &view, &stated_selection()).expect("selection");
    assert_eq!(ungated.span.expect("a span").estimated_release, 18);
}

#[test]
fn a_span_at_exactly_the_release_floor_is_proposed() {
    // Discriminates: the comparison. The gate refuses with `<`; a `<=` would refuse the
    // span whose gross release is exactly the floor, so the boundary is asserted from
    // both sides: 18 proposes, 19 empties (the previous test).
    let h = hist(8);
    let mut host = Host::bootstrap(h.clone()).expect("bootstrap");
    let view = host.kernel.issue_render_view(&h).expect("render view");

    let policy = SelectionPolicy { min_release: 18, ..stated_selection() };
    let span = select(&host.kernel, &h, &view, &policy)
        .expect("selection")
        .span
        .expect("a span exactly at the floor is proposed");
    assert_eq!(span.estimated_release, 18);
    assert_eq!(span.covered, vec![MsgId(1), MsgId(2), MsgId(3), MsgId(4), MsgId(5), MsgId(6)]);
}

#[test]
fn the_floor_removes_candidates_and_never_reorders_them() {
    // Discriminates: the gate is a filter, not a ranking. The fixture is the restored
    // block over messages one and two, where first-fit reaches the four-message window
    // over messages two to five. A floor of exactly that window's gross release leaves
    // it standing, and the gated selection is the ungated one field for field: same
    // endpoints, same covered messages, same source text, same order. Nothing about
    // which window is tried first depends on the floor.
    let g = GroupId(7);
    let mut h = History::new();
    for i in 1..=5 {
        h.append(format!("message {i}"));
    }
    h.append_grouped(vec![("message 6".to_string(), Some(g)), ("message 7".to_string(), Some(g))])
        .expect("group");
    h.append("message 8");
    let mut host = Host::bootstrap(h.clone()).expect("bootstrap");
    assert_eq!(commit_range(&mut host, &h, 1, 0, 1, "messages one and two"), BlockId(1));
    let v = host.kernel.issue_view(&h).expect("view");
    let block = host.kernel.block_ref(BlockId(1)).expect("live block");
    let dispositions = h.items().iter().map(|m| Disposition::retain(m.id)).collect();
    let p = def(2, v, vec![Op::Restore { block }], dispositions);
    let prepared = host.kernel.prepare(&h, p).expect("prepare");
    host.kernel.accept(&h, &prepared).expect("accept");
    let view = host.kernel.issue_render_view(&h).expect("render view");

    let ungated = select(&host.kernel, &h, &view, &stated_selection()).expect("selection");
    let before = ungated.span.expect("the material between the two refusals is foldable");
    assert_eq!(before.estimated_release, 12, "four messages of nine characters");

    let policy = SelectionPolicy { min_release: 12, ..stated_selection() };
    let gated = select(&host.kernel, &h, &view, &policy).expect("selection");
    let after = gated.span.expect("the first candidate clears the floor and is kept");
    assert_eq!(after.start, before.start);
    assert_eq!(after.end, before.end);
    assert_eq!(after.covered, before.covered);
    assert_eq!(after.source_text, before.source_text);
    assert_eq!(after.estimated_release, before.estimated_release);
    assert_eq!(gated.order, ungated.order);

    // One token higher and this window — the only four-message one in the run — is gone,
    // which is refusal, not substitution: no shorter window is promoted in its place,
    // because every shorter window is smaller still.
    let policy = SelectionPolicy { min_release: 13, ..stated_selection() };
    assert!(select(&host.kernel, &h, &view, &policy).expect("selection").is_empty());
}

#[test]
fn a_tie_between_equal_release_windows_keeps_the_earlier_one() {
    // Discriminates: a ranking of candidates against each other. Two runs, one on
    // either side of a summary, each holding a four-message window worth 12 gross
    // tokens. Selection is a first fit in history order, so the earlier run is
    // proposed and the later one is never reached; a policy that ordered candidates by
    // anything else — release, recency, position — could reach the second and would
    // fail here, and a gated tree that kept the floor but reordered ties would too.
    let h = hist(12);
    let mut host = Host::bootstrap(h.clone()).expect("bootstrap");
    let v = host.kernel.issue_view(&h).expect("view");
    let view = host.kernel.view(v).expect("view");
    let first: Vec<MsgId> = h.items()[0..=1].iter().map(|m| m.id).collect();
    let second: Vec<MsgId> = h.items()[6..=7].iter().map(|m| m.id).collect();
    let ops = vec![
        range_op(view, 0, 1, "messages one and two"),
        range_op(view, 6, 7, "messages seven and eight"),
    ];
    let dispositions = h
        .items()
        .iter()
        .map(|m| {
            if first.contains(&m.id) {
                Disposition::cover(m.id, 0)
            } else if second.contains(&m.id) {
                Disposition::cover(m.id, 1)
            } else {
                Disposition::retain(m.id)
            }
        })
        .collect();
    let p = def(1, v, ops, dispositions);
    let prepared = host.kernel.prepare(&h, p).expect("prepare");
    host.kernel.accept(&h, &prepared).expect("accept");

    let view = host.kernel.issue_render_view(&h).expect("render view");
    let policy = SelectionPolicy { keep_recent: 0, ..stated_selection() };
    let span = select(&host.kernel, &h, &view, &policy)
        .expect("selection")
        .span
        .expect("a span");
    assert_eq!(
        span.covered,
        vec![MsgId(3), MsgId(4), MsgId(5), MsgId(6)],
        "the earlier of two equally large candidates wins"
    );
    assert_eq!(span.estimated_release, 12);
    let later: u64 = (9..=12).map(|i| budget::estimate_tokens(&format!("message {i}"))).sum();
    assert_eq!(later, span.estimated_release, "the other run releases exactly as much");
}

#[test]
fn a_budget_deficit_is_never_negative() {
    // Discriminates: unsigned deficit arithmetic at the integration boundary. The
    // projection below is two nine-character messages, six estimated tokens.
    // `headroom` saturates at zero — over budget is no headroom, not a wrapped
    // ~1.8e19 — and a host that wants a signed-size deficit computes
    // `view_tokens(&view, &estimator).saturating_sub(limit)` itself; `over_budget` is the strict
    // `>`, so a projection that exactly fills its limit is full but not over.
    let h = hist(2);
    let mut host = Host::bootstrap(h.clone()).expect("bootstrap");
    let view = host.kernel.issue_render_view(&h).expect("render view");
    let used = budget::view_tokens(&view, &budget::CharsPerToken);
    assert_eq!(used, 6, "two messages of nine characters, rounded up per message");

    assert_eq!(budget::headroom(&view, 0, &budget::CharsPerToken), 0);
    assert_eq!(budget::headroom(&view, used - 1, &budget::CharsPerToken), 0, "over budget is no headroom");
    assert_eq!(budget::headroom(&view, used, &budget::CharsPerToken), 0, "exactly full is no headroom either");
    assert_eq!(budget::headroom(&view, used + 4, &budget::CharsPerToken), 4);
    assert_eq!(used.saturating_sub(used + 4), 0, "the host-side deficit saturates too");
    assert!(budget::over_budget(&view, used - 1, &budget::CharsPerToken));
    assert!(!budget::over_budget(&view, used, &budget::CharsPerToken), "equal to the limit is not over it");
    assert!(!budget::over_budget(&view, u64::MAX, &budget::CharsPerToken));
}

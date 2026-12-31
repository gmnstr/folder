//! Compression slice: explicit-range folding, complete accounting at
//! acceptance, model-visible rendering, continuation, and the rollout loader.
//!
//! One file, one binary, no filesystem access. Every test names the behaviour it
//! discriminates in the comment above it, so a red test points at one rule.

use folder_core::history::{Authored, History};
use folder_core::journal::Host;
use folder_core::kernel::{
    AcceptOutcome, Accounted, CommitError, Disposition, Fault, FoldRange, Kernel, OmitReason, Op, Prepared,
    ProjectionError, ProposalDef, RangeError, Reconciliation, RefError, Rendered, State, ViewItem,
};
use folder_core::rollout::{build, parse_rollout};
use folder_core::{BlockId, GroupId, MsgId, ProposalId, Seq, ViewId};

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
        tier: 1,
    }
}

/// Prepare a range fold over a fresh view without accepting it.
fn prepare_range(
    host: &mut Host,
    h: &History,
    proposal: u64,
    start: usize,
    end: usize,
    summary: &str,
    dispositions: Vec<Disposition>,
) -> Result<Prepared, Fault> {
    let v = host.kernel.issue_view(h).expect("view");
    let ops = vec![range_op(host.kernel.view(v).expect("view"), start, end, summary)];
    host.kernel.prepare(h, def(proposal, v, ops, dispositions))
}

/// Commit one range fold over the inclusive view span `start..=end` and return
/// the block id it allocated.
fn commit_range(
    host: &mut Host,
    h: &History,
    proposal: u64,
    start: usize,
    end: usize,
    summary: &str,
) -> BlockId {
    let covered: Vec<MsgId> = h.items()[start..=end].iter().map(|m| m.id).collect();
    let p = prepare_range(host, h, proposal, start, end, summary, cover_with(h, &covered)).expect("prepared");
    match host.kernel.accept(h, &p).expect("accepted") {
        AcceptOutcome::Committed { blocks, .. } => blocks[0],
        other => panic!("expected a commit, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// fold: range rules
// ---------------------------------------------------------------------------

#[test]
fn fold_rejects_a_range_that_splits_a_group() {
    // Discriminates: a range whose head is not its group's first member (or whose
    // tail is not its last) is rejected by name instead of being silently widened
    // to a legal boundary — no implicit expansion, no neighbour snapping.
    for (start, end, covered, at) in
        [(3usize, 4usize, vec![MsgId(4)], MsgId(4)), (1usize, 2usize, vec![MsgId(2), MsgId(3)], MsgId(3))]
    {
        let h = hist_with_pair(6);
        let mut host = Host::bootstrap(h.clone()).unwrap();
        let err = prepare_range(&mut host, &h, 1, start, end, "one message", cover_with(&h, &covered)).unwrap_err();
        assert_eq!(err, Fault::Range { op: 0, err: RangeError::BoundarySplitsGroup { at, group: GroupId(1) } });
    }
}

#[test]
fn fold_rejects_a_non_contiguous_span() {
    // Discriminates: a message falling inside the span that the proposal does not
    // cover is named, so a range can never claim to fold more than it lists.
    let h = hist(5);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let dispositions = h
        .items()
        .iter()
        .map(|m| if m.id == MsgId(2) || m.id == MsgId(4) { Disposition::cover(m.id, 0) } else { Disposition::retain(m.id) })
        .collect();
    let err = prepare_range(&mut host, &h, 1, 1, 3, "two of three", dispositions).unwrap_err();
    assert_eq!(err, Fault::Range { op: 0, err: RangeError::NotContiguous { at: MsgId(3) } });
}

#[test]
fn fold_rejects_an_overlapping_range() {
    // Discriminates: a message already represented by a committed block cannot be
    // folded a second time; the rejecting variant names the block that owns it.
    let h = hist(6);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let first = commit_range(&mut host, &h, 1, 1, 2, "first sum");
    let err = prepare_range(&mut host, &h, 2, 2, 3, "second sum", cover_with(&h, &[MsgId(3), MsgId(4)])).unwrap_err();
    assert_eq!(err, Fault::Range { op: 0, err: RangeError::OverlapsCommitted { at: MsgId(3), block: first } });
}

#[test]
fn fold_rejects_a_reversed_range() {
    // Discriminates: start after end is a caller mistake, not an empty fold.
    let h = hist(5);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let err = prepare_range(&mut host, &h, 1, 4, 1, "backwards", cover_with(&h, &[MsgId(2), MsgId(5)])).unwrap_err();
    assert_eq!(err, Fault::Range { op: 0, err: RangeError::Reversed { start: Seq(5), end: Seq(2) } });
}

#[test]
fn fold_rejects_a_summary_that_is_the_source_text() {
    // Discriminates: a "summary" that only repeats the concatenated sources is not
    // a compression and must not be committed as one.
    let h = hist(4);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let source = format!("{}\n{}", h.items()[1].content, h.items()[2].content);
    let err = prepare_range(&mut host, &h, 1, 1, 2, &source, cover_with(&h, &[MsgId(2), MsgId(3)])).unwrap_err();
    assert_eq!(err, Fault::Range { op: 0, err: RangeError::SummaryIsSourceText });
}

#[test]
fn fold_rejects_an_empty_summary() {
    // Discriminates: whitespace is not a summary, so the range cannot dissolve
    // into nothing without the caller saying so through an omit reason.
    let h = hist(4);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let err = prepare_range(&mut host, &h, 1, 1, 2, "   \n\t ", cover_with(&h, &[MsgId(2), MsgId(3)])).unwrap_err();
    assert_eq!(err, Fault::Range { op: 0, err: RangeError::EmptySummary });
}

#[test]
fn a_block_endpoint_folds_the_span_the_block_represents() {
    // Discriminates: a range endpoint may name an already-folded span by its block,
    // and that endpoint then stands for the messages the block covers — the outer
    // fold takes them without the caller re-listing them, and the block it consumes
    // becomes its child rather than a second claim on the same text.
    let h = hist(6);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let inner = commit_range(&mut host, &h, 1, 1, 2, "inner sum");
    let start = host.kernel.block_ref(inner).expect("block ref");
    assert_eq!(start.anchor, Seq(2), "the block stands for messages 2 and 3");
    let v = host.kernel.issue_view(&h).expect("view");
    let end = host.kernel.view(v).expect("view").msg_ref(MsgId(5)).expect("end ref");
    // Messages 2..=5: the block's own two sources plus messages 4 and 5.
    let covered = [MsgId(2), MsgId(3), MsgId(4), MsgId(5)];
    let ops = vec![Op::FoldRange {
        range: FoldRange { start: start.into(), end: end.into() },
        children: vec![inner],
        summary: "outer sum".to_string(),
        tier: 2,
    }];
    let p = host.kernel.prepare(&h, def(2, v, ops, cover_with(&h, &covered))).expect("prepared");
    let AcceptOutcome::Committed { blocks, .. } = host.kernel.accept(&h, &p).expect("accepted") else {
        panic!("expected a commit");
    };
    let outer = &host.kernel.state().blocks[&blocks[0]];
    assert_eq!(outer.sources.len(), 4, "the block endpoint contributed its own two messages");
    assert_eq!(outer.children, vec![inner], "the consumed block is a child, not a second claim");
    assert_eq!(host.kernel.block_ref(inner), None, "the consumed block is no longer addressable");
}

#[test]
fn a_dead_block_endpoint_is_refused_by_name_and_not_plan_drift() {
    // Discriminates: an endpoint naming a block the binding does not hold is refused
    // at that endpoint with the reason that block is dead — never with "the plan no
    // longer matches the history", which is what only revalidation may say. Two dead
    // shapes, one for each arm of the block check: an id nothing ever allocated, and
    // a real block that a later fold consumed.
    let h = hist(4);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let inner = commit_range(&mut host, &h, 1, 1, 2, "inner sum");
    let real = host.kernel.block_ref(inner).expect("block ref");
    let v = host.kernel.issue_view(&h).expect("view");
    let end = host.kernel.view(v).expect("view").msg_ref(MsgId(4)).expect("end ref");

    let mut forged = real;
    forged.block = BlockId(999);
    let ops = vec![Op::FoldRange {
        range: FoldRange { start: forged.into(), end: end.into() },
        children: vec![],
        summary: "outer sum".to_string(),
        tier: 2,
    }];
    let err = host.kernel.prepare(&h, def(2, v, ops, cover_with(&h, &[MsgId(4)]))).unwrap_err();
    assert_eq!(err, Fault::Ref { op: 0, index: 0, err: RefError::UnknownBlock(BlockId(999)) });

    // Consume the block, then cite the capability that addressed it before the fold.
    let v2 = host.kernel.issue_view(&h).expect("view");
    let end2 = host.kernel.view(v2).expect("view").msg_ref(MsgId(4)).expect("end ref");
    let ops = vec![Op::FoldRange {
        range: FoldRange { start: real.into(), end: end2.into() },
        children: vec![inner],
        summary: "wider sum".to_string(),
        tier: 2,
    }];
    let covered = [MsgId(2), MsgId(3), MsgId(4)];
    let p = host.kernel.prepare(&h, def(3, v2, ops, cover_with(&h, &covered))).expect("prepared");
    host.kernel.accept(&h, &p).expect("accepted");
    assert_eq!(host.kernel.block_ref(inner), None, "the fold consumed the block");

    let v3 = host.kernel.issue_view(&h).expect("view");
    let end3 = host.kernel.view(v3).expect("view").msg_ref(MsgId(4)).expect("end ref");
    let ops = vec![Op::FoldRange {
        range: FoldRange { start: real.into(), end: end3.into() },
        children: vec![],
        summary: "later sum".to_string(),
        tier: 2,
    }];
    let err = host.kernel.prepare(&h, def(4, v3, ops, cover_with(&h, &[MsgId(4)]))).unwrap_err();
    assert_eq!(err, Fault::Ref { op: 0, index: 0, err: RefError::RetiredBlock(inner) });
}

// ---------------------------------------------------------------------------
// accept: complete source accounting
// ---------------------------------------------------------------------------

#[test]
fn accept_rejects_a_proposal_that_forgets_a_bound_message() {
    // Discriminates: the lost-content hole — a candidate that names every block
    // source but drops a disposition must be refused by acceptance itself, before
    // any state mutation, rather than committing a state only a later projection
    // notices is incomplete.
    let h = hist(5);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let v = host.kernel.issue_view(&h).unwrap();
    let sources: Vec<_> = [MsgId(2), MsgId(3)].iter().map(|i| host.kernel.view(v).unwrap().msg_ref(*i).unwrap()).collect();
    let ops = vec![Op::Fold { sources, children: vec![], summary: "summary".to_string(), tier: 1 }];
    let mut p = host.kernel.prepare(&h, def(1, v, ops, cover_with(&h, &[MsgId(2), MsgId(3)]))).unwrap();
    p.proposal.dispositions.retain(|d| d.msg != MsgId(2));
    let before = host.kernel.state().clone();
    let err = host.kernel.accept(&h, &p).unwrap_err();
    assert_eq!(err, Fault::Commit(CommitError::UnaccountedSource(MsgId(2))));
    assert_eq!(host.kernel.state(), &before, "a rejected acceptance must not mutate state");
    assert_eq!(host.kernel.state().commit_rev.0, 0);
}

/// Prepare a legal fold over messages 2..3 on a four-message history, append one
/// extra disposition, and accept it; returns the rejection the transaction raised.
fn accept_with_extra(extra: Disposition) -> Fault {
    let h = hist(4);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let mut p = prepare_range(&mut host, &h, 1, 1, 2, "summary", cover_with(&h, &[MsgId(2), MsgId(3)])).unwrap();
    p.proposal.dispositions.push(extra);
    let before = host.kernel.state().clone();
    let err = host.kernel.accept(&h, &p).unwrap_err();
    assert_eq!(host.kernel.state(), &before, "a rejected acceptance must not mutate state");
    err
}

#[test]
fn accept_rejects_a_disposition_for_a_message_outside_the_binding() {
    // Discriminates: accounting is about the bound history only; a disposition
    // naming an unbound id is a foreign claim, not an ignorable extra.
    assert_eq!(
        accept_with_extra(Disposition::retain(MsgId(99))),
        Fault::Commit(CommitError::ForeignDisposition(MsgId(99)))
    );
}

#[test]
fn accept_rejects_a_duplicate_disposition() {
    // Discriminates: exactly one disposition per bound message — a second entry
    // for the same id would make the committed accounting ambiguous.
    assert_eq!(
        accept_with_extra(Disposition::retain(MsgId(4))),
        Fault::Commit(CommitError::DuplicateDisposition(MsgId(4)))
    );
}

// ---------------------------------------------------------------------------
// render: the model-visible projection
// ---------------------------------------------------------------------------

#[test]
fn render_replaces_the_range_with_one_summary_at_the_first_covered_position() {
    // Discriminates: the folded span collapses to exactly one summary entry,
    // anchored at its earliest covered message, with the tail intact.
    let h = hist(5);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let block = commit_range(&mut host, &h, 1, 1, 3, "sum of two and three");
    let out = host.kernel.render(&h).unwrap();
    assert_eq!(
        out,
        vec![
            Rendered::Summary {
                block,
                summary: "sum of two and three".to_string(),
                covers: vec![MsgId(2), MsgId(3), MsgId(4)],
                at: Seq(2),
                first_seq: Seq(2),
            },
            Rendered::Message { msg: MsgId(1), seq: Seq(1), content: "message 1".to_string() },
            Rendered::Message { msg: MsgId(5), seq: Seq(5), content: "message 5".to_string() },
        ]
    );
}

#[test]
fn render_keeps_a_retained_message_that_is_also_covered() {
    // Discriminates: pinned material survives the fold verbatim even though a
    // summary also represents it — retain and cover are not exclusive.
    let h = hist(5);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let v = host.kernel.issue_view(&h).unwrap();
    let dispositions: Vec<Disposition> = h
        .items()
        .iter()
        .map(|m| match m.id.0 {
            2 | 4 => Disposition::cover(m.id, 0),
            3 => Disposition::pinned_cover(m.id, 0),
            _ => Disposition::retain(m.id),
        })
        .collect();
    let ops = vec![range_op(host.kernel.view(v).unwrap(), 1, 3, "sum")];
    let p = host.kernel.prepare(&h, def(1, v, ops, dispositions)).unwrap();
    host.kernel.accept(&h, &p).unwrap();
    let out = host.kernel.render(&h).unwrap();
    assert_eq!(out.len(), 4);
    assert_eq!(out[0], Rendered::Summary { block: BlockId(1), summary: "sum".to_string(), covers: vec![MsgId(2), MsgId(3), MsgId(4)], at: Seq(2), first_seq: Seq(2) });
    assert_eq!(out[1], Rendered::Message { msg: MsgId(1), seq: Seq(1), content: "message 1".to_string() });
    assert_eq!(out[2], Rendered::Message { msg: MsgId(3), seq: Seq(3), content: "message 3".to_string() });
}

#[test]
fn render_skips_an_omitted_message_but_keeps_its_reason() {
    // Discriminates: omitting is explicit and silent in the projection while the
    // accounting still records why — nothing is dropped without a reason on record.
    let h = hist(4);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let dispositions = vec![
        Disposition::retain(MsgId(1)),
        Disposition::omit(MsgId(2), folder_core::kernel::OmitReason::PolicyBudget),
        Disposition::retain(MsgId(3)),
        Disposition::retain(MsgId(4)),
    ];
    let v = host.kernel.issue_view(&h).unwrap();
    let p = host.kernel.prepare(&h, def(1, v, vec![], dispositions)).unwrap();
    host.kernel.accept(&h, &p).unwrap();
    let out = host.kernel.render(&h).unwrap();
    assert_eq!(out.len(), 3);
    assert!(out.iter().all(|r| !matches!(r, Rendered::Message { msg, .. } if *msg == MsgId(2))));
    assert_eq!(host.kernel.state().accounting[&MsgId(2)].omit, Some(folder_core::kernel::OmitReason::PolicyBudget));
}

#[test]
fn render_fails_closed_on_unaccounted_state() {
    // Discriminates: a durable record missing an entry for a bound message is
    // damage, not a gap to skip silently — render reports it by name.
    let h = hist(4);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    commit_range(&mut host, &h, 1, 1, 2, "sum");
    let mut state = host.kernel.state().clone();
    state.accounting.remove(&MsgId(2));
    let damaged = Kernel::from_state(state).expect("a gap is not a structural corruption");
    assert_eq!(damaged.render(&h).unwrap_err(), ProjectionError::Unaccounted(MsgId(2)));
    assert_eq!(damaged.projection().unwrap_err(), ProjectionError::Unaccounted(MsgId(2)));
}

#[test]
fn render_fails_closed_on_a_dangling_cover() {
    // Discriminates: a cover naming a block that does not exist in this epoch is
    // reported by name rather than rendered as an orphaned summary — the load
    // gate refuses the damaged record before it can be rendered at all.
    let h = hist(4);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    commit_range(&mut host, &h, 1, 1, 2, "sum");
    let mut state = host.kernel.state().clone();
    state.blocks.clear();
    match Kernel::from_state(state) {
        Err(Fault::Projection(ProjectionError::DanglingCover { msg, block })) => {
            assert_eq!((msg, block), (MsgId(2), BlockId(1)));
        }
        other => panic!("expected a load-time DanglingCover rejection, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// continuation
// ---------------------------------------------------------------------------

#[test]
fn continuation_after_fold_keeps_refs_and_shows_the_new_turn() {
    // Discriminates: folding must not invalidate the surviving refs, and a later
    // append renders verbatim after the summary without disturbing it.
    let mut h = hist(6);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let v = host.kernel.issue_view(&h).unwrap();
    let refs: Vec<_> = [1u64, 4, 5, 6].iter().map(|i| host.kernel.view(v).unwrap().msg_ref(MsgId(*i)).unwrap()).collect();
    let p = prepare_range(&mut host, &h, 1, 1, 2, "sum of two and three", cover_with(&h, &[MsgId(2), MsgId(3)])).unwrap();
    host.kernel.accept(&h, &p).unwrap();

    h.append("turn two".to_string());
    let out = host.kernel.render(&h).unwrap();
    assert_eq!(out.len(), 6, "summary + four survivors + the new turn");
    assert!(matches!(out[0], Rendered::Summary { .. }));
    assert_eq!(out.last(), Some(&Rendered::Message { msg: MsgId(7), seq: Seq(7), content: "turn two".to_string() }));
    for r in &refs {
        host.kernel.validate_ref(&h, r).expect("surviving ref still resolves");
    }
}

#[test]
fn a_fold_prepared_before_an_append_is_rejected_and_changes_nothing() {
    // Discriminates: a candidate planned against an older revision cannot be
    // applied to a longer history, and the rejection leaves the commit untouched.
    let mut h = hist(5);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let p = prepare_range(&mut host, &h, 1, 1, 2, "sum", cover_with(&h, &[MsgId(2), MsgId(3)])).unwrap();
    let before = host.kernel.state().clone();
    h.append("late turn".to_string());
    match host.kernel.accept(&h, &p).unwrap_err() {
        Fault::StaleHistory { expected, found } => {
            assert_eq!(expected, before.history_rev);
            assert_eq!(found, h.rev());
        }
        other => panic!("expected StaleHistory, got {other:?}"),
    }
    assert_eq!(host.kernel.state(), &before);
    assert_eq!(host.kernel.render(&h).unwrap().len(), 6, "no summary was committed and nothing was lost");
}

// ---------------------------------------------------------------------------
// rollout loader
// ---------------------------------------------------------------------------

#[test]
fn rollout_parser_decodes_surrogate_pairs_and_refuses_lone_surrogates() {
    // Discriminates: escapes decode through a real JSON reader — a surrogate pair
    // becomes one scalar, and a lone surrogate is refused like any other malformed
    // escape rather than repaired: a U+FFFD substituted here is a character the
    // producer never wrote, so the record is counted as skipped instead.
    let text = concat!(
        r#"{"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"pair \uD83D\uDE00 only"}]}}"#,
        "\n",
        r#"{"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"lone \uD83D end"}]}}"#,
        "\n",
        r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"caf\u00e9 \u0041 \"q\" \\ \/"}]}}"#,
    );
    let r = parse_rollout(text);
    assert_eq!(r.items.len(), 2);
    assert_eq!(r.skipped, 1, "the record holding a lone surrogate is not a value");
    assert_eq!(r.items[0].text(), "pair 😀 only");
    assert_eq!(r.items[1].text(), "café A \"q\" \\ /");
}

#[test]
fn rollout_parser_skips_unknown_records() {
    // Discriminates: every unmodelled record or payload shape is skipped without
    // aborting the load, so a schema addition cannot crash the demo.
    let text = concat!(
        r#"{"type":"session_meta","payload":{"id":"x"}}"#,
        "\n",
        r#"{"type":"world_state","payload":{"full":true}}"#,
        "\n",
        r#"{"type":"response_item","payload":{"type":"reasoning","summary":[]}}"#,
        "\n",
        r#"{"type":"event_msg","payload":{"type":"token_count"}}"#,
        "\n",
        "not json at all\n",
        r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"kept"}]}}"#,
    );
    let r = parse_rollout(text);
    assert_eq!(r.items.len(), 1);
    assert_eq!(r.items[0].text(), "kept");
    assert!(r.skipped >= 3, "skipped {}", r.skipped);
}

#[test]
fn rollout_parser_pairs_custom_tool_calls_into_groups() {
    // Discriminates: Codex's `custom_tool_call*` shape is a real tool exchange —
    // pairing by call_id yields one group per exchange, and an unpaired custom
    // call becomes a group of one rather than being silently dropped.
    let text = concat!(
        r#"{"type":"response_item","payload":{"type":"custom_tool_call","call_id":"c1","name":"apply_patch","input":{"patch":"p"}}}"#,
        "\n",
        r#"{"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"c1","output":"applied"}}"#,
        "\n",
        r#"{"type":"response_item","payload":{"type":"custom_tool_call","call_id":"c2","name":"shell","input":"ls"}}"#,
        "\n",
        r#"{"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"done"}]}}"#,
    );
    let r = parse_rollout(text);
    let built = build(&r.items);
    assert_eq!(built.history.len(), 4, "no item was dropped");
    let items = built.history.items();
    assert!(items[0].group.is_some());
    assert_eq!(items[0].group, items[1].group, "call and output share one group");
    assert!(items[2].group.is_some(), "an unpaired custom call is still grouped");
    assert_ne!(items[2].group, items[0].group);
    assert!(items[3].group.is_none(), "a plain message is not grouped");
    assert_eq!(built.ungrouped, vec!["c2".to_string()]);
}

// ---------------------------------------------------------------------------
// history changes: rewrites and reconciliation
// ---------------------------------------------------------------------------

/// Rewrite that keeps identities but changes a folded message.
fn rewrite_message(h: &mut History, index: usize, content: &str) {
    let mut authored: Vec<Authored> = h.carry_all();
    authored[index] = Authored { carry: authored[index].carry, content: content.to_string(), group: authored[index].group };
    h.rewrite(&authored).unwrap();
}

#[test]
fn render_refuses_a_history_from_a_later_epoch() {
    // Discriminates: an unreconciled rewrite changes the bytes inside a folded
    // span. The kernel refuses to render rather than print a summary that no
    // longer stands for its sources, so a host cannot forget `reconcile` and get
    // a plausible-looking projection.
    let mut h = hist(6);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    commit_range(&mut host, &h, 1, 1, 3, "the first three");
    rewrite_message(&mut h, 2, "message 3, corrected");
    assert_eq!(
        host.kernel.render(&h).unwrap_err(),
        ProjectionError::StaleEpoch { expected: folder_core::Epoch(1), found: h.epoch() }
    );
}

#[test]
fn an_invalidating_rewrite_withdraws_the_summary_until_the_host_reprojects() {
    // Discriminates: a block whose sources changed is invalidated, not rendered
    // anyway. Its covered messages then have no accepted disposition, so the
    // projection is refused until the host says what the model should see — no
    // message silently disappears and no stale summary is printed.
    let mut h = hist(6);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let block = commit_range(&mut host, &h, 1, 1, 3, "the first three");
    rewrite_message(&mut h, 2, "message 3, corrected");
    match host.kernel.reconcile(&h) {
        Reconciliation::Reconciled { invalidated, .. } => assert_eq!(invalidated, vec![block]),
        other => panic!("expected a reconciliation, got {other:?}"),
    }
    assert_eq!(host.kernel.render(&h).unwrap_err(), ProjectionError::Unaccounted(MsgId(2)));
    // Re-projection: the caller folds the corrected span again, and only then does
    // the projection exist again — with every surviving message verbatim.
    let covered: Vec<MsgId> = h.items()[1..=3].iter().map(|m| m.id).collect();
    let p = prepare_range(&mut host, &h, 2, 1, 3, "the corrected first three", cover_with(&h, &covered)).unwrap();
    let fresh = match host.kernel.accept(&h, &p).unwrap() {
        AcceptOutcome::Committed { blocks, .. } => blocks[0],
        other => panic!("expected a commit, got {other:?}"),
    };
    let out = host.kernel.render(&h).unwrap();
    assert_eq!(
        out,
        vec![
            Rendered::Summary {
                block: fresh,
                summary: "the corrected first three".to_string(),
                covers: covered.clone(),
                at: Seq(2),
                first_seq: Seq(2),
            },
            Rendered::Message { msg: MsgId(1), seq: Seq(1), content: "message 1".to_string() },
            Rendered::Message { msg: MsgId(5), seq: Seq(5), content: "message 5".to_string() },
            Rendered::Message { msg: MsgId(6), seq: Seq(6), content: "message 6".to_string() },
        ]
    );
}

#[test]
fn a_rewrite_outside_the_folded_span_keeps_the_summary() {
    // Discriminates: reconciliation is structural, not a blanket invalidation. A
    // rewrite that leaves the sources untouched keeps the block, and the summary
    // still renders at its own position in the new epoch.
    let mut h = hist(6);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let block = commit_range(&mut host, &h, 1, 1, 3, "the first three");
    rewrite_message(&mut h, 5, "message 6, corrected");
    match host.kernel.reconcile(&h) {
        Reconciliation::Reconciled { kept, invalidated, .. } => {
            assert_eq!(kept, vec![block]);
            assert!(invalidated.is_empty());
        }
        other => panic!("expected a reconciliation, got {other:?}"),
    }
    let out = host.kernel.render(&h).unwrap();
    assert_eq!(out.iter().filter(|r| matches!(r, Rendered::Summary { .. })).count(), 1);
    assert!(out.iter().any(|r| matches!(r, Rendered::Message { content, .. } if content == "message 6, corrected")));
}

// ---------------------------------------------------------------------------
// fold: the explicit list answers to the same rules as a range
// ---------------------------------------------------------------------------

#[test]
fn fold_list_rejects_sources_a_committed_block_already_covers() {
    // Discriminates: spelling a fold as a source list is not a way around the
    // overlap rule. Without it the same message is attributed to two blocks:
    // `render` prints both summaries and the content appears twice while
    // `accounting` names only one block.
    let h = hist(6);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let first = commit_range(&mut host, &h, 1, 1, 2, "first sum");
    let v = host.kernel.issue_view(&h).unwrap();
    let view = host.kernel.view(v).unwrap();
    let sources: Vec<_> = [MsgId(3), MsgId(4)].iter().map(|i| view.msg_ref(*i).unwrap()).collect();
    let ops = vec![Op::Fold { sources, children: vec![], summary: "second sum".to_string(), tier: 1 }];
    let err = host.kernel.prepare(&h, def(2, v, ops, cover_with(&h, &[MsgId(3), MsgId(4)]))).unwrap_err();
    assert_eq!(err, Fault::Range { op: 0, err: RangeError::OverlapsCommitted { at: MsgId(3), block: first } });
}

#[test]
fn fold_list_rejects_a_summary_that_is_the_source_text() {
    // Discriminates: the summary rule belongs to the act, not to the spelling.
    let h = hist(4);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let v = host.kernel.issue_view(&h).unwrap();
    let view = host.kernel.view(v).unwrap();
    let sources: Vec<_> = [MsgId(2), MsgId(3)].iter().map(|i| view.msg_ref(*i).unwrap()).collect();
    let joined = format!("{}\n{}", h.items()[1].content, h.items()[2].content);
    let ops = vec![Op::Fold { sources, children: vec![], summary: joined, tier: 1 }];
    let err = host.kernel.prepare(&h, def(1, v, ops, cover_with(&h, &[MsgId(2), MsgId(3)]))).unwrap_err();
    assert_eq!(err, Fault::Range { op: 0, err: RangeError::SummaryIsSourceText });
}

#[test]
fn fold_list_rejects_a_summary_that_is_only_whitespace() {
    // Discriminates: a blank summary cannot dissolve sources into nothing; a drop
    // must be declared as an omission with a reason.
    let h = hist(4);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let v = host.kernel.issue_view(&h).unwrap();
    let view = host.kernel.view(v).unwrap();
    let sources: Vec<_> = [MsgId(2), MsgId(3)].iter().map(|i| view.msg_ref(*i).unwrap()).collect();
    let ops = vec![Op::Fold { sources, children: vec![], summary: " \n\t".to_string(), tier: 1 }];
    let err = host.kernel.prepare(&h, def(1, v, ops, cover_with(&h, &[MsgId(2), MsgId(3)]))).unwrap_err();
    assert_eq!(err, Fault::Range { op: 0, err: RangeError::EmptySummary });
}

// ---------------------------------------------------------------------------
// recovery: the load-time predicate is the acceptance predicate
// ---------------------------------------------------------------------------

/// Commit one fold over messages 2..3 of a five-message history and hand back the
/// committed state, so a test can forge one entry and ask recovery to vet it.
fn committed_state() -> State {
    let h = hist(5);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    commit_range(&mut host, &h, 1, 1, 2, "first sum");
    host.kernel.state().clone()
}

#[test]
fn recovery_rejects_a_disposition_that_both_covers_and_omits() {
    // Discriminates: acceptance refuses "covered *and* dropped"; a payload that
    // holds both must not load, or `render` would print the summary and silently
    // ignore the omission.
    let mut state = committed_state();
    state.accounting.insert(
        MsgId(4),
        Accounted { retain: false, cover: Some(BlockId(1)), omit: Some(OmitReason::PolicyBudget) },
    );
    let err = Kernel::from_state(state).unwrap_err();
    assert_eq!(err, Fault::Projection(ProjectionError::Contradictory(MsgId(4))));
}

#[test]
fn recovery_rejects_an_omission_without_a_reason() {
    // Discriminates: an unspecified omission is what acceptance rejects as
    // unaccounted-but-dropped, so recovery cannot accept it either.
    let mut state = committed_state();
    state.accounting.insert(MsgId(4), Accounted { retain: false, cover: None, omit: Some(OmitReason::Unspecified) });
    let err = Kernel::from_state(state).unwrap_err();
    assert_eq!(err, Fault::Projection(ProjectionError::OmittedWithoutReason(MsgId(4))));
}

#[test]
fn recovery_refuses_two_blocks_that_claim_one_position() {
    // Discriminates: provenance order is not a position, so two blocks may share the
    // anchor their material starts at. What a projection cannot survive is two
    // summaries printed at one slot, and the only way a state can say that is a
    // binding that gives two messages one sequence. That payload is refused by name
    // at load, so rendering never has to print both.
    let mut state = committed_state();
    let mut second = state.blocks.get(&BlockId(1)).expect("first block").clone();
    second.id = BlockId(2);
    second.sources = vec![ViewItem { id: MsgId(4), seq: Seq(2), content: "message 4".to_string(), group: None }];
    state.blocks.insert(BlockId(2), second);
    state.next_block = 3;
    // The forged binding moves message 4 onto message 2's sequence.
    if let Some(item) = state.binding.items.iter_mut().find(|i| i.id == MsgId(4)) {
        item.seq = Seq(2);
    }
    state.accounting.insert(MsgId(4), Accounted { retain: false, cover: Some(BlockId(2)), omit: None });
    let err = Kernel::from_state(state).unwrap_err();
    assert_eq!(err, Fault::Projection(ProjectionError::DuplicateBlockPosition { first: BlockId(1), second: BlockId(2) }));
}

#[test]
fn recovery_accepts_two_blocks_that_share_a_provenance_anchor() {
    // The rule the projection actually keeps: blocks may be anchored where their
    // material begins even when that is the same message, because each summary is
    // printed at the first message it currently covers.
    let mut state = committed_state();
    let mut second = state.blocks.get(&BlockId(1)).expect("first block").clone();
    second.id = BlockId(2);
    second.sources = vec![
        ViewItem { id: MsgId(2), seq: Seq(2), content: "message 2".to_string(), group: None },
        ViewItem { id: MsgId(4), seq: Seq(4), content: "message 4".to_string(), group: None },
    ];
    state.blocks.insert(BlockId(2), second);
    state.next_block = 3;
    state.accounting.insert(MsgId(4), Accounted { retain: false, cover: Some(BlockId(2)), omit: None });
    let kernel = Kernel::from_state(state).expect("a shared anchor is not a shared position");
    let h = hist(5);
    let rendered = kernel.render(&h).expect("the loaded projection renders");
    let slots: Vec<(BlockId, Seq)> = rendered
        .iter()
        .filter_map(|r| match r {
            Rendered::Summary { block, at, .. } => Some((*block, *at)),
            Rendered::Message { .. } => None,
        })
        .collect();
    assert_eq!(slots, vec![(BlockId(1), Seq(2)), (BlockId(2), Seq(4))]);
}


/// How many positions in `rendered` stand for `id`: as a message, or inside a summary.
fn positions_of(rendered: &[Rendered], id: MsgId) -> usize {
    rendered
        .iter()
        .filter(|r| match r {
            Rendered::Message { msg, .. } => *msg == id,
            Rendered::Summary { covers, .. } => covers.contains(&id),
        })
        .count()
}

/// Fold the 0-based view indices in `sources` into one block that adopts `children`
/// and retains every message it does not name.
fn commit_adopting(
    host: &mut Host,
    h: &History,
    proposal: u64,
    sources: &[usize],
    children: Vec<BlockId>,
    summary: &str,
) -> BlockId {
    let v = host.kernel.issue_view(h).expect("view");
    let view = host.kernel.view(v).expect("view");
    let refs: Vec<_> = sources.iter().map(|&i| view.msg_ref_at(i).expect("source ref")).collect();
    let dispositions = h
        .items()
        .iter()
        .enumerate()
        .map(|(i, m)| if sources.contains(&i) { Disposition::cover(m.id, 0) } else { Disposition::retain(m.id) })
        .collect();
    let ops = vec![Op::Fold { sources: refs, children, summary: summary.to_string(), tier: 1 }];
    let p = host.kernel.prepare(h, def(proposal, v, ops, dispositions)).expect("prepared");
    match host.kernel.accept(h, &p).expect("accepted") {
        AcceptOutcome::Committed { blocks, .. } => blocks[0],
        other => panic!("expected a commit, got {other:?}"),
    }
}

#[test]
fn a_later_proposal_that_retains_a_folded_span_drops_its_summary_instead_of_printing_twice() {
    // Discriminates the residual the delta review named N1. Coverage is tested
    // against direct covers, so a source a committed child block still owns becomes
    // foldable again once a parent *retains* it. The gap is not lethal: accounting is
    // restated whole by every accepted proposal, so the parent's summary loses its
    // covers and the projection still stands every message at exactly one position.
    let h = hist(5);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let inner = commit_range(&mut host, &h, 1, 1, 2, "the inner pair");
    let parent = commit_adopting(&mut host, &h, 2, &[0, 3, 4], vec![inner], "the rest, standing on the inner pair");
    let again = commit_range(&mut host, &h, 3, 1, 2, "the inner pair, folded a second time");
    assert_ne!(again, inner);

    let rendered = host.kernel.render(&h).expect("the projection is legal");
    for id in h.items().iter().map(|m| m.id) {
        assert_eq!(positions_of(&rendered, id), 1, "message {id:?} must stand once");
    }
    // Losing the summary is the accounting's answer, not a silent overwrite.
    assert!(!rendered.iter().any(|r| matches!(r, Rendered::Summary { block, .. } if *block == parent)));
}

// ---------------------------------------------------------------------------
// append-ordered summary zone
// ---------------------------------------------------------------------------

/// Commit one range fold over `start..=end`, carrying prior dispositions elsewhere.
fn commit_range_carry(
    host: &mut Host,
    h: &History,
    proposal: u64,
    start: usize,
    end: usize,
    summary: &str,
) -> BlockId {
    let covered: Vec<MsgId> = h.items()[start..=end].iter().map(|m| m.id).collect();
    let dispositions: Vec<Disposition> = h
        .items()
        .iter()
        .map(|m| if covered.contains(&m.id) { Disposition::cover(m.id, 0) } else { Disposition::carry(m.id) })
        .collect();
    let p = prepare_range(host, h, proposal, start, end, summary, dispositions).expect("prepared");
    match host.kernel.accept(h, &p).expect("accepted") {
        AcceptOutcome::Committed { blocks, .. } => blocks[0],
        other => panic!("expected a commit, got {other:?}"),
    }
}

#[test]
fn out_of_order_folds_render_in_commit_order_with_exact_provenance() {
    // Discriminates: folding a later span before an earlier span must place the
    // earlier-committed block first in the leading summary zone (BlockId ascending),
    // not by coverage position, while `at` and `first_seq` keep coverage provenance.
    let h = hist(6);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let late = commit_range_carry(&mut host, &h, 1, 4, 5, "five and six");
    let early = commit_range_carry(&mut host, &h, 2, 0, 1, "one and two");
    assert!(late.0 < early.0, "later span committed first gets the lower BlockId");

    let out = host.kernel.render(&h).unwrap();
    assert_eq!(
        out,
        vec![
            Rendered::Summary {
                block: late,
                summary: "five and six".to_string(),
                covers: vec![MsgId(5), MsgId(6)],
                at: Seq(5),
                first_seq: Seq(5),
            },
            Rendered::Summary {
                block: early,
                summary: "one and two".to_string(),
                covers: vec![MsgId(1), MsgId(2)],
                at: Seq(1),
                first_seq: Seq(1),
            },
            Rendered::Message { msg: MsgId(3), seq: Seq(3), content: "message 3".to_string() },
            Rendered::Message { msg: MsgId(4), seq: Seq(4), content: "message 4".to_string() },
        ]
    );
}

#[test]
fn rollup_appends_new_block_at_end_of_summary_zone_and_retires_children() {
    // Discriminates: consuming older blocks retires them in the same render and
    // appends the rollup block (higher BlockId) at the end of the summary zone,
    // after any surviving block committed earlier.
    let h = hist(8);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let b1 = commit_range_carry(&mut host, &h, 1, 0, 1, "one and two");
    let b2 = commit_range_carry(&mut host, &h, 2, 2, 3, "three and four");
    let b3 = commit_range_carry(&mut host, &h, 3, 4, 5, "five and six");

    let v = host.kernel.issue_view(&h).unwrap();
    let ops = vec![Op::Fold { sources: vec![], children: vec![b1, b2], summary: "one through four".to_string(), tier: 2 }];
    let dispositions: Vec<Disposition> = h.items().iter().map(|m| Disposition::carry(m.id)).collect();
    let p = host.kernel.prepare(&h, def(4, v, ops, dispositions)).unwrap();
    let rollup = match host.kernel.accept(&h, &p).unwrap() {
        AcceptOutcome::Committed { blocks, .. } => blocks[0],
        other => panic!("expected a commit, got {other:?}"),
    };
    assert!(rollup.0 > b3.0, "rollup receives a higher BlockId than surviving b3");

    let out = host.kernel.render(&h).unwrap();
    assert_eq!(
        out,
        vec![
            Rendered::Summary {
                block: b3,
                summary: "five and six".to_string(),
                covers: vec![MsgId(5), MsgId(6)],
                at: Seq(5),
                first_seq: Seq(5),
            },
            Rendered::Summary {
                block: rollup,
                summary: "one through four".to_string(),
                covers: vec![MsgId(1), MsgId(2), MsgId(3), MsgId(4)],
                at: Seq(1),
                first_seq: Seq(1),
            },
            Rendered::Message { msg: MsgId(7), seq: Seq(7), content: "message 7".to_string() },
            Rendered::Message { msg: MsgId(8), seq: Seq(8), content: "message 8".to_string() },
        ]
    );
}

#[test]
fn select_with_does_not_bridge_across_covered_messages_in_history() {
    // Discriminates: with summaries emitted in a leading zone, no Summary slot sits
    // between unfolded runs `[m1, m2]` and `[m5, m6]`; RunIndex must still reject any
    // window that would bridge across covered messages `[m3, m4]`.
    let h = hist(6);
    let mut host = Host::bootstrap(h.clone()).unwrap();
    let mid = commit_range(&mut host, &h, 1, 2, 3, "three and four");
    let view = host.kernel.issue_render_view(&h).unwrap();
    assert_eq!(view.slots.len(), 5, "summary zone + 4 unfolded messages");
    assert_eq!(view.slot_block(0).map(|b| b.block), Some(mid));

    let policy_pair = folder_core::selection::SelectionPolicy { keep_recent: 0, min_covered: 2, min_release: 0 };
    let sel = folder_core::selection::select_with(&host.kernel, &h, &view, &policy_pair, &folder_core::budget::CharsPerToken).unwrap();
    let span = sel.span.expect("left run [m1, m2] is selectable");
    assert_eq!(span.covered, vec![MsgId(1), MsgId(2)]);

    let policy_bridge = folder_core::selection::SelectionPolicy { keep_recent: 0, min_covered: 3, min_release: 0 };
    let sel_bridge = folder_core::selection::select_with(&host.kernel, &h, &view, &policy_bridge, &folder_core::budget::CharsPerToken).unwrap();
    assert!(sel_bridge.span.is_none(), "must not bridge across covered messages m3..m4");

    // economic::tail_start also skips leading summary slots cleanly.
    let econ = folder_core::economic::plan_economic(
        &host.kernel,
        &h,
        &view,
        &folder_core::economic::EconomicPolicy { fold_range_tokens: 1, fold_keep_tail_tokens: 1, min_messages: 2, tail_down: false },
        &std::collections::HashSet::new(),
        &folder_core::budget::CharsPerToken,
    )
    .unwrap();
    match econ {
        folder_core::economic::EconomicPlan::Due(sel) => {
            assert_eq!(sel.span.unwrap().covered, vec![MsgId(1), MsgId(2)]);
        }
        other => panic!("expected economic plan due for [m1, m2], got {other:?}"),
    }
}


//! Economic range planning: threshold edges, the tail, group safety, protected holes,
//! and one plan taken through `proposal`, `prepare` and `accept` in the real kernel.
//!
//! Every test names the rule it discriminates in its first line, so a red test points
//! at one rule.

use std::collections::HashSet;

use folder_core::budget::Estimator;
use folder_core::economic::{plan_economic, EconomicPlan, EconomicPolicy, NotDue};
use folder_core::history::History;
use folder_core::journal::Host;
use folder_core::kernel::{AcceptOutcome, Disposition, FoldRange, Op, ProposalDef, RenderView, View};
use folder_core::selection::SelectionError;
use folder_core::tiers;
use folder_core::{GroupId, MsgId, ProposalId};

/// One token per character, so a ten-character message is ten tokens.
struct Chars;

impl Estimator for Chars {
    fn tokens(&self, text: &str) -> u64 {
        text.len() as u64
    }
}

/// Every reading is `u64::MAX`, so any two readings overflow a plain sum.
struct Huge;

impl Estimator for Huge {
    fn tokens(&self, _text: &str) -> u64 {
        u64::MAX
    }
}

/// Exactly ten characters.
fn ten(i: usize) -> String {
    format!("{i:010}")
}

fn plain(n: usize) -> History {
    let mut h = History::new();
    for i in 0..n {
        h.append(ten(i));
    }
    h
}

/// One message per row. `None` is ungrouped; equal `Some` values share a group.
fn with_groups(rows: &[Option<u64>]) -> History {
    let mut h = History::new();
    let batch = rows.iter().enumerate().map(|(i, g)| (ten(i), g.map(GroupId))).collect();
    h.append_grouped(batch).expect("grouped batch");
    h
}

fn fixture(h: &History) -> (Host, RenderView) {
    let mut host = Host::bootstrap(h.clone()).expect("bootstrap");
    let view = host.kernel.issue_render_view(h).expect("render view");
    (host, view)
}

fn plan(host: &Host, h: &History, view: &RenderView, fold: u64, keep: u64) -> EconomicPlan {
    let policy = EconomicPolicy { fold_range_tokens: fold, fold_keep_tail_tokens: keep, min_messages: 1, tail_down: false };
    plan_economic(&host.kernel, h, view, &policy, &HashSet::new(), &Chars).expect("planner accepts a current view")
}

/// The same planner with the tail rounded down to whole steps.
fn plan_down(host: &Host, h: &History, view: &RenderView, fold: u64, keep: u64) -> EconomicPlan {
    let policy = EconomicPolicy { fold_range_tokens: fold, fold_keep_tail_tokens: keep, min_messages: 1, tail_down: true };
    plan_economic(&host.kernel, h, view, &policy, &HashSet::new(), &Chars).expect("planner accepts a current view")
}

fn covered(plan: &EconomicPlan) -> Vec<MsgId> {
    match plan {
        EconomicPlan::Due(sel) => sel.span.as_ref().expect("a due plan carries a span").covered.clone(),
        other => panic!("expected a due plan, got {other:?}"),
    }
}

fn ids(h: &History, range: std::ops::Range<usize>) -> Vec<MsgId> {
    h.items()[range].iter().map(|m| m.id).collect()
}

fn range_op(view: &View, start: usize, end: usize, summary: &str) -> Op {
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

// ---------------------------------------------------------------------------
// walls
// ---------------------------------------------------------------------------

#[test]
fn a_wall_ends_a_run_and_the_next_run_is_still_found() {
    // Discriminates: the host's walls. Without them the oldest run is planned on every
    // call, however often the host has to refuse it, and nothing behind it is reached.
    let h = plain(6);
    let (host, view) = fixture(&h);
    let policy = EconomicPolicy { fold_range_tokens: 30, fold_keep_tail_tokens: 0, min_messages: 1, tail_down: false };
    let walls: HashSet<MsgId> = ids(&h, 1..2).into_iter().collect();
    let plan = plan_economic(&host.kernel, &h, &view, &policy, &walls, &Chars).expect("planner");
    assert_eq!(covered(&plan), ids(&h, 2..5));
}

#[test]
fn a_wall_inside_a_group_keeps_the_whole_group() {
    // Discriminates: group safety around a wall. Positions 1 and 2 are one exchange, and
    // the wall is only its second half.
    let h = with_groups(&[None, Some(1), Some(1), None, None, None]);
    let (host, view) = fixture(&h);
    let policy = EconomicPolicy { fold_range_tokens: 30, fold_keep_tail_tokens: 0, min_messages: 1, tail_down: false };
    let walls: HashSet<MsgId> = ids(&h, 2..3).into_iter().collect();
    let plan = plan_economic(&host.kernel, &h, &view, &policy, &walls, &Chars).expect("planner");
    assert_eq!(covered(&plan), ids(&h, 3..6));
}

// ---------------------------------------------------------------------------
// threshold
// ---------------------------------------------------------------------------

#[test]
fn a_run_at_exactly_the_threshold_is_due_and_the_cut_stops_there() {
    // Discriminates: `>=` at the threshold, and the cut at the first position where
    // the mass reaches it. Four messages of ten tokens: 30 is reached at the third.
    let h = plain(4);
    let (host, view) = fixture(&h);
    assert_eq!(covered(&plan(&host, &h, &view, 30, 0)), ids(&h, 0..3));
    assert_eq!(covered(&plan(&host, &h, &view, 40, 0)), ids(&h, 0..4));
}

#[test]
fn one_token_above_the_run_mass_is_not_due() {
    // Discriminates: the other side of the threshold. The whole run holds 40 tokens,
    // so 41 is refused and the answer names both figures.
    let h = plain(4);
    let (host, view) = fixture(&h);
    assert_eq!(
        plan(&host, &h, &view, 41, 0),
        EconomicPlan::NotDue(NotDue::BelowThreshold { found: 40, needed: 41 })
    );
    assert_eq!(covered(&plan(&host, &h, &view, 31, 0)), ids(&h, 0..4));
}

// ---------------------------------------------------------------------------
// minimum message count
// ---------------------------------------------------------------------------

#[test]
fn a_first_row_that_passes_the_mass_alone_is_extended_to_the_minimum_count() {
    // Discriminates: `min_messages` extends a selection. The first message alone (10
    // tokens) reaches the threshold, but only one row is covered, so the cut moves to
    // the second message, the first position that covers two rows and reaches the mass.
    let h = plain(4);
    let (host, view) = fixture(&h);
    let policy = EconomicPolicy { fold_range_tokens: 10, fold_keep_tail_tokens: 0, min_messages: 2, tail_down: false };
    let plan = plan_economic(&host.kernel, &h, &view, &policy, &HashSet::new(), &Chars).expect("planner");
    assert_eq!(covered(&plan), ids(&h, 0..2));
}

#[test]
fn a_run_too_short_in_count_is_passed_over_for_the_next_run() {
    // Discriminates: a run that never reaches both figures is not due, and the planner
    // looks at the next run. A wall at position 1 leaves one message (10 tokens) before
    // it and four behind it. The first run has one row, below `min_messages` 2, so the
    // plan starts behind the wall and covers the first two rows there.
    let h = plain(6);
    let (host, view) = fixture(&h);
    let policy = EconomicPolicy { fold_range_tokens: 10, fold_keep_tail_tokens: 0, min_messages: 2, tail_down: false };
    let walls: HashSet<MsgId> = ids(&h, 1..2).into_iter().collect();
    let plan = plan_economic(&host.kernel, &h, &view, &policy, &walls, &Chars).expect("planner");
    assert_eq!(covered(&plan), ids(&h, 2..4));
}

#[test]
fn a_history_too_short_in_count_is_not_due() {
    // Discriminates: the count is a second threshold. Two rows reach 20 tokens, which is the
    // threshold, but three are required, so no run is due. The refusal is the count, not mass.
    let h = plain(2);
    let (host, view) = fixture(&h);
    let policy = EconomicPolicy { fold_range_tokens: 10, fold_keep_tail_tokens: 0, min_messages: 3, tail_down: false };
    assert_eq!(
        plan_economic(&host.kernel, &h, &view, &policy, &HashSet::new(), &Chars).expect("planner"),
        EconomicPlan::NotDue(NotDue::TooFewMessages { found: 2, needed: 3 })
    );
}

#[test]
fn a_run_short_of_mass_and_count_is_refused_for_its_mass() {
    // Discriminates: `BelowThreshold` is mass alone. Two rows hold 20 tokens, short of a
    // 30-token range, and three messages are required too; the mass is the first failure.
    let h = plain(2);
    let (host, view) = fixture(&h);
    let policy = EconomicPolicy { fold_range_tokens: 30, fold_keep_tail_tokens: 0, min_messages: 3, tail_down: false };
    assert_eq!(
        plan_economic(&host.kernel, &h, &view, &policy, &HashSet::new(), &Chars).expect("planner"),
        EconomicPlan::NotDue(NotDue::BelowThreshold { found: 20, needed: 30 })
    );
}

// ---------------------------------------------------------------------------
// tail
// ---------------------------------------------------------------------------

#[test]
fn the_tail_keeps_the_message_that_first_reaches_its_mass() {
    // Discriminates: the tail boundary. With 20 kept, the newest two messages (20
    // tokens) are the tail, so only the first two are eligible. With 21 kept, the
    // third message is also needed to reach the mass, so only the first is eligible.
    let h = plain(4);
    let (host, view) = fixture(&h);
    assert_eq!(covered(&plan(&host, &h, &view, 20, 20)), ids(&h, 0..2));
    assert_eq!(
        plan(&host, &h, &view, 21, 20),
        EconomicPlan::NotDue(NotDue::BelowThreshold { found: 20, needed: 21 })
    );
    assert_eq!(covered(&plan(&host, &h, &view, 10, 21)), ids(&h, 0..1));
}

#[test]
fn tail_down_keeps_the_newest_step_and_rounds_down_to_step_boundaries() {
    // Discriminates: the rounded-down boundary. Six ungrouped messages of 10 tokens
    // are six steps. Keeping 25 rounds up to the newest three messages (30), leaving
    // the first three eligible; rounding down keeps the newest step and one more
    // (20, within 25), leaving the first four eligible. Keeping 19 cannot take a
    // second step (20 > 19), so only the newest step is kept. Keeping exactly 20
    // takes exactly two steps.
    let h = plain(6);
    let (host, view) = fixture(&h);
    assert_eq!(
        plan(&host, &h, &view, 40, 25),
        EconomicPlan::NotDue(NotDue::BelowThreshold { found: 30, needed: 40 })
    );
    assert_eq!(covered(&plan_down(&host, &h, &view, 40, 25)), ids(&h, 0..4));
    assert_eq!(covered(&plan_down(&host, &h, &view, 50, 19)), ids(&h, 0..5));
    assert_eq!(covered(&plan_down(&host, &h, &view, 40, 20)), ids(&h, 0..4));
}

#[test]
fn tail_down_never_splits_a_group_at_the_boundary() {
    // Discriminates: step wholeness at the boundary. Two groups of two 10-token
    // messages sit behind one ungrouped message. Keeping 25 rounds up into the
    // newest group (30 reaches 25), so that group touches the tail and is removed
    // whole. Rounding down keeps the newest step whole (20); the next step would
    // take the kept mass to 40 > 25, so the older group stays eligible whole.
    let h = with_groups(&[None, Some(1), Some(1), Some(2), Some(2)]);
    let (host, view) = fixture(&h);
    assert_eq!(
        plan(&host, &h, &view, 30, 25),
        EconomicPlan::NotDue(NotDue::BelowThreshold { found: 10, needed: 30 })
    );
    assert_eq!(covered(&plan_down(&host, &h, &view, 30, 25)), ids(&h, 0..3));
}

#[test]
fn tail_down_with_a_zero_keep_keeps_nothing() {
    // Discriminates: what zero means. The switch changes how a positive keep rounds;
    // a zero keep still keeps nothing, so every message is eligible exactly as with
    // the rounded-up tail.
    let h = plain(3);
    let (host, view) = fixture(&h);
    assert_eq!(covered(&plan_down(&host, &h, &view, 30, 0)), ids(&h, 0..3));
}

// ---------------------------------------------------------------------------
// groups
// ---------------------------------------------------------------------------

#[test]
fn interleaved_groups_are_planned_whole_or_not_at_all() {
    // Discriminates: non-adjacent members. Group 1 sits at positions 0 and 3, group 2
    // at 2 and 4. The earliest group-safe cut is after position 4, so the plan takes
    // all five messages and leaves the last one.
    let h = with_groups(&[Some(1), None, Some(2), Some(1), Some(2), None]);
    let (host, view) = fixture(&h);
    assert_eq!(covered(&plan(&host, &h, &view, 1, 0)), ids(&h, 0..5));
}

#[test]
fn a_group_touching_the_tail_is_kept_whole() {
    // Discriminates: group closure against the tail. Group 7 has a member (position 3)
    // inside the 15-token tail, so the earlier member at position 1 is protected too.
    // Only position 0 remains eligible.
    let h = with_groups(&[None, Some(7), None, Some(7)]);
    let (host, view) = fixture(&h);
    assert_eq!(covered(&plan(&host, &h, &view, 10, 15)), ids(&h, 0..1));
    assert_eq!(
        plan(&host, &h, &view, 11, 15),
        EconomicPlan::NotDue(NotDue::BelowThreshold { found: 10, needed: 11 })
    );
}

#[test]
fn a_whole_history_in_one_group_is_planned_as_one_unit() {
    // Discriminates: a group that covers everything. Without a tail it is planned in
    // full, since no cut inside it is group-safe. With a tail that touches it, nothing
    // is eligible at all.
    let h = with_groups(&[Some(9), Some(9), Some(9), Some(9)]);
    let (host, view) = fixture(&h);
    assert_eq!(covered(&plan(&host, &h, &view, 1, 0)), ids(&h, 0..4));
    assert_eq!(plan(&host, &h, &view, 1, 1), EconomicPlan::NotDue(NotDue::NothingEligible));
}

// ---------------------------------------------------------------------------
// protected hole
// ---------------------------------------------------------------------------

#[test]
fn a_protected_message_ends_the_run_and_is_never_planned_across() {
    // Discriminates: a pinned message is a hole. Messages two to four are folded and
    // the middle one is pinned, so it stays verbatim. The run before it (20 tokens) is
    // below the 25-token threshold and is skipped. The run after it (30 tokens) is due,
    // and its plan starts after the pin.
    let h = plain(10);
    let mut host = Host::bootstrap(h.clone()).expect("bootstrap");
    let base = host.kernel.issue_view(&h).expect("base view");
    let op = {
        let view = host.kernel.view(base).expect("base");
        range_op(view, 2, 4, "messages three to five")
    };
    // The kernel wants a disposition for every message in the binding, so the messages
    // outside the fold are carried unchanged.
    let dispositions: Vec<Disposition> = h
        .items()
        .iter()
        .enumerate()
        .map(|(at, m)| match at {
            2 | 3 => Disposition::cover(m.id, 0),
            4 => Disposition::pinned_cover(m.id, 0),
            _ => Disposition::carry(m.id),
        })
        .collect();
    let def = ProposalDef { id: ProposalId(1), base_view: base, ops: vec![op], dispositions };
    let prepared = host.kernel.prepare(&h, def).expect("prepared");
    assert!(matches!(host.kernel.accept(&h, &prepared), Ok(AcceptOutcome::Committed { .. })));

    let view = host.kernel.issue_render_view(&h).expect("render view");
    assert_eq!(covered(&plan(&host, &h, &view, 25, 20)), ids(&h, 5..8));
    assert_eq!(
        plan(&host, &h, &view, 35, 20),
        EconomicPlan::NotDue(NotDue::BelowThreshold { found: 30, needed: 35 })
    );
}

// ---------------------------------------------------------------------------
// empty and stale
// ---------------------------------------------------------------------------

#[test]
fn an_empty_history_has_nothing_eligible() {
    // Discriminates: the empty case is an answer, not an error.
    let h = History::new();
    let (host, view) = fixture(&h);
    assert_eq!(plan(&host, &h, &view, 1, 0), EconomicPlan::NotDue(NotDue::NothingEligible));
}

#[test]
fn a_view_from_an_earlier_revision_is_refused() {
    // Discriminates: the planner reads only a current projection, as `select` does.
    let mut h = plain(3);
    let (host, view) = fixture(&h);
    h.append(ten(3));
    let policy = EconomicPolicy { fold_range_tokens: 1, fold_keep_tail_tokens: 0, min_messages: 1, tail_down: false };
    let err = plan_economic(&host.kernel, &h, &view, &policy, &HashSet::new(), &Chars).unwrap_err();
    assert!(matches!(err, SelectionError::StaleRevision { .. }));
}

// ---------------------------------------------------------------------------
// saturation
// ---------------------------------------------------------------------------

#[test]
fn overflowing_mass_saturates_and_does_not_wrap() {
    // Discriminates: saturation. Two readings of u64::MAX sum to u64::MAX, not
    // u64::MAX - 1, which a wrapped sum would give and which is below the threshold.
    // The first message alone reaches the threshold, so the plan is one message.
    let h = plain(2);
    let (host, view) = fixture(&h);
    let policy = EconomicPolicy { fold_range_tokens: u64::MAX, fold_keep_tail_tokens: 0, min_messages: 1, tail_down: false };
    let plan = plan_economic(&host.kernel, &h, &view, &policy, &HashSet::new(), &Huge).expect("planner");
    let EconomicPlan::Due(sel) = plan else { panic!("saturated mass must be due") };
    let span = sel.span.expect("span");
    assert_eq!(span.covered, ids(&h, 0..1));
    assert_eq!(span.estimated_release, u64::MAX);
}

// ---------------------------------------------------------------------------
// the real kernel
// ---------------------------------------------------------------------------

#[test]
fn a_planned_range_is_accepted_by_the_kernel_through_proposal_prepare_and_accept() {
    // Discriminates: the plan is one the kernel accepts. With the newest two messages
    // kept as tail, the planner picks the first three (30 tokens, the first cut that
    // reaches the threshold). `proposal` turns it into a `ProposalDef`, and the kernel
    // prepares and commits it once.
    let h = plain(8);
    let mut host = Host::bootstrap(h.clone()).expect("bootstrap");
    let view = host.kernel.issue_render_view(&h).expect("render view");
    let policy = EconomicPolicy { fold_range_tokens: 30, fold_keep_tail_tokens: 20, min_messages: 1, tail_down: false };
    let plan = plan_economic(&host.kernel, &h, &view, &policy, &HashSet::new(), &Chars).expect("planner");
    let EconomicPlan::Due(sel) = plan else { panic!("expected a due plan") };
    assert_eq!(sel.span.as_ref().expect("span").covered, ids(&h, 0..3));

    let base = host.kernel.issue_view(&h).expect("base view");
    let def = sel.proposal(&host.kernel, &h, ProposalId(1), base, "messages one to three").expect("proposal");
    let prepared = host.kernel.prepare(&h, def).expect("prepared");
    match host.kernel.accept(&h, &prepared).expect("accepted") {
        AcceptOutcome::Committed { blocks, .. } => assert_eq!(blocks.len(), 1),
        other => panic!("expected a commit, got {other:?}"),
    }
}

/// Reads `u64::MAX - 5` for a message ending in `0`, and ten for any other, so the running
/// sum of the cut loop passes `u64::MAX` only when it saturates.
struct Edge;

impl Estimator for Edge {
    fn tokens(&self, text: &str) -> u64 {
        if text.ends_with('0') {
            u64::MAX - 5
        } else {
            10
        }
    }
}

#[test]
fn an_accumulator_that_overflows_still_reaches_the_threshold() {
    // Discriminates: the running sum in the cut loop saturates. The first message reads
    // `u64::MAX - 5`, below the threshold of `u64::MAX`. Adding the second reads ten more:
    // a saturated sum reaches the threshold at the second message, but a wrapped one falls
    // to four and never does. So the plan must cover exactly the first two messages.
    let h = plain(3);
    let (host, view) = fixture(&h);
    let policy = EconomicPolicy { fold_range_tokens: u64::MAX, fold_keep_tail_tokens: 0, min_messages: 1, tail_down: false };
    let plan = plan_economic(&host.kernel, &h, &view, &policy, &HashSet::new(), &Edge).expect("planner");
    assert_eq!(covered(&plan), ids(&h, 0..2));
}

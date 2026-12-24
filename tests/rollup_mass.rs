//! Mass-gated rollup selection: `rollup_when_due` against the tier thresholds and
//! the share of the window.
//!
//! One file, one binary, no filesystem access. The estimator counts bytes, so a
//! summary of `n` characters is exactly `n` tokens and every mass below is exact.
//! Each test names the rule it discriminates in the comment above it.

use folder_core::budget::Estimator;
use folder_core::history::History;
use folder_core::kernel::{AcceptOutcome, Disposition, Kernel, Op, ProposalDef};
use folder_core::selection::{rollup, rollup_when_due, RollupDue, RollupGate, RollupPolicy};
use folder_core::settings::{Ratio, TierThresholds};
use folder_core::{BlockId, ProposalId};

/// One token per byte of summary text.
struct ByteCount;

impl Estimator for ByteCount {
    fn tokens(&self, text: &str) -> u64 {
        text.len() as u64
    }
}

/// A summary of `n` tokens under [`ByteCount`].
fn summary_of(n: usize) -> String {
    "s".repeat(n)
}

/// Fold the messages in `span` into one block at `tier`, the way a host would: the span
/// is covered, everything else is carried. Mirrors the unit-test helper in `selection.rs`,
/// which is private to that module.
fn fold(kernel: &mut Kernel, history: &History, id: u64, span: (usize, usize), tier: u8, summary: &str) -> BlockId {
    let view = kernel.issue_view(history).expect("a projection is issued");
    let sources = (span.0..=span.1)
        .map(|at| kernel.view(view).expect("the view is live").msg_ref_at(at).expect("the span is inside the projection"))
        .collect();
    let dispositions = history
        .items()
        .iter()
        .enumerate()
        .map(|(at, message)| {
            if at >= span.0 && at <= span.1 {
                Disposition::cover(message.id, 0)
            } else {
                Disposition::carry(message.id)
            }
        })
        .collect();
    let def = ProposalDef {
        id: ProposalId(id),
        base_view: view,
        ops: vec![Op::Fold { sources, children: Vec::new(), summary: summary.to_string(), tier }],
        dispositions,
    };
    let prepared = kernel.prepare(history, def).expect("the fold is plannable");
    match kernel.accept(history, &prepared).expect("the fold commits") {
        AcceptOutcome::Committed { blocks, .. } => blocks[0],
        other => panic!("a fold commits: {other:?}"),
    }
}

/// A history of `n` short messages, one per index.
fn history_of(n: usize) -> History {
    let mut history = History::new();
    for at in 0..n {
        history.append(format!("message {}", at + 1));
    }
    history
}

/// A gate with the given tier-1 and tier-2 thresholds and a share of one in ten. Tier 3
/// is named too, so only tier 4 and above are unnamed.
fn gate(t1: u64, t2: u64, share: Ratio) -> RollupGate {
    RollupGate { thresholds: TierThresholds { t1, t2, t3: u64::MAX }, tier_mass_share: share, leaf_tier: 1 }
}

/// Two adjacent tier-1 summaries of `each` tokens over messages 0 and 1 of a 2-message
/// history: the only candidate group, with a tier-1 mass of `2 * each`.
fn two_tier1_children(each: usize) -> (Kernel, History, BlockId, BlockId) {
    let history = history_of(2);
    let mut kernel = Kernel::new(&history);
    let first = fold(&mut kernel, &history, 1, (0, 0), 1, &summary_of(each));
    let second = fold(&mut kernel, &history, 2, (1, 1), 1, &summary_of(each));
    (kernel, history, first, second)
}

fn policy() -> RollupPolicy {
    RollupPolicy { max_children: 4 }
}

// The absolute threshold is met (20 >= 15), but 1/10 of a 1000-token window is 100
// tokens and the tier holds 20. A large window must not merge early just because one
// tier has crossed its absolute threshold.
#[test]
fn a_large_window_is_not_due_when_the_share_is_short() {
    let (kernel, history, _, _) = two_tier1_children(10);
    let outcome = rollup_when_due(&kernel, &history, &policy(), &gate(15, 0, Ratio::new(1, 10)), 1_000, &ByteCount);
    assert_eq!(
        outcome,
        RollupDue::BelowShare { tier: 1, mass: 20, view_tokens: 1_000, share: Ratio::new(1, 10) },
        "the threshold is met, the share of a 1000-token window is not"
    );
}

// Both conditions hold, so the group is due and the rollup is the one `rollup` picks.
#[test]
fn a_group_is_due_when_threshold_and_share_are_both_met() {
    let (kernel, history, first, second) = two_tier1_children(10);
    let outcome = rollup_when_due(&kernel, &history, &policy(), &gate(15, 0, Ratio::new(1, 10)), 100, &ByteCount);
    let RollupDue::Due(due) = outcome else {
        panic!("threshold 15 and share 2/10 are both met: {outcome:?}");
    };
    assert_eq!(due.children, vec![first, second], "the due rollup names the adjacent children");
    assert_eq!(due.tier, 2, "one tier above the tier-1 children");
    assert_eq!(Some(due), rollup(&kernel, &history, &policy()), "the same group `rollup` picks");
}

// Exact equality on the absolute threshold is due; one token more is not.
#[test]
fn the_absolute_threshold_is_inclusive() {
    let (kernel, history, _, _) = two_tier1_children(10);
    // Share of the window is zero, so only the threshold decides.
    let at = rollup_when_due(&kernel, &history, &policy(), &gate(20, 0, Ratio::ZERO), 1_000, &ByteCount);
    assert!(matches!(at, RollupDue::Due(_)), "mass 20 meets threshold 20: {at:?}");

    let above = rollup_when_due(&kernel, &history, &policy(), &gate(21, 0, Ratio::ZERO), 1_000, &ByteCount);
    assert_eq!(
        above,
        RollupDue::BelowThreshold { tier: 1, mass: 20, threshold: 21 },
        "mass 20 is one short of threshold 21"
    );
}

// Exact equality on the share is due; one token more of window is not. 20 tokens is
// exactly 1/2 of a 40-token window and one short of 1/2 of 41.
#[test]
fn the_share_is_inclusive() {
    let (kernel, history, _, _) = two_tier1_children(10);
    let at = rollup_when_due(&kernel, &history, &policy(), &gate(0, 0, Ratio::new(1, 2)), 40, &ByteCount);
    assert!(matches!(at, RollupDue::Due(_)), "mass 20 is exactly 1/2 of 40: {at:?}");

    let above = rollup_when_due(&kernel, &history, &policy(), &gate(0, 0, Ratio::new(1, 2)), 41, &ByteCount);
    assert_eq!(
        above,
        RollupDue::BelowShare { tier: 1, mass: 20, view_tokens: 41, share: Ratio::new(1, 2) },
        "mass 20 is one short of 1/2 of 41"
    );
}

// A tier with no named threshold is never due, even with no share and a huge window.
// Tier 4 is outside the three named rungs, so `for_tier` returns nothing for it.
#[test]
fn a_tier_with_no_named_threshold_is_never_due() {
    let history = history_of(2);
    let mut kernel = Kernel::new(&history);
    fold(&mut kernel, &history, 1, (0, 0), 4, &summary_of(1_000));
    fold(&mut kernel, &history, 2, (1, 1), 4, &summary_of(1_000));
    let outcome = rollup_when_due(&kernel, &history, &policy(), &gate(0, 0, Ratio::ZERO), 1, &ByteCount);
    assert_eq!(outcome, RollupDue::UnnamedTier { tier: 4 }, "tier 4 has no threshold in the gate");
}

// The first adjacent group is not due, so the scan must go on to the later one. Group A
// is two tier-2 blocks over messages 0 and 1, with mass 2 against threshold 10. Message 2
// is a gap, so group B is two tier-1 blocks over messages 3 and 4, with mass 20 against
// threshold 15. Only group B is due. `rollup` still returns group A, the first group.
#[test]
fn a_first_group_that_is_not_due_does_not_end_the_scan() {
    let history = history_of(5);
    let mut kernel = Kernel::new(&history);
    let a_first = fold(&mut kernel, &history, 1, (0, 0), 2, &summary_of(1));
    let a_second = fold(&mut kernel, &history, 2, (1, 1), 2, &summary_of(1));
    let b_first = fold(&mut kernel, &history, 3, (3, 3), 1, &summary_of(10));
    let b_second = fold(&mut kernel, &history, 4, (4, 4), 1, &summary_of(10));

    let gate = gate(15, 10, Ratio::new(1, 10));
    let outcome = rollup_when_due(&kernel, &history, &policy(), &gate, 100, &ByteCount);
    let RollupDue::Due(due) = outcome else {
        panic!("group B holds mass 20 against threshold 15: {outcome:?}");
    };
    assert_eq!(due.children, vec![b_first, b_second], "the later group is the one that is due");

    let first_group = rollup(&kernel, &history, &policy()).expect("the first group of two is still picked");
    assert_eq!(first_group.children, vec![a_first, a_second], "`rollup` keeps taking the first group");
}

// Neighbours of different tiers never merge, however much they hold. With one block of
// each tier there is no group of two, so there is no candidate at all.
#[test]
fn neighbours_of_different_tiers_are_not_a_group() {
    let history = history_of(2);
    let mut kernel = Kernel::new(&history);
    fold(&mut kernel, &history, 1, (0, 0), 1, &summary_of(100));
    fold(&mut kernel, &history, 2, (1, 1), 2, &summary_of(100));
    let outcome = rollup_when_due(&kernel, &history, &policy(), &gate(0, 0, Ratio::ZERO), 1_000, &ByteCount);
    assert_eq!(outcome, RollupDue::NoCandidate);
}

// A merged block standing in front of two leaves must not hold them back: the leaves are
// their own group and are judged by their own tier.
#[test]
fn a_higher_block_does_not_hold_back_the_leaves_behind_it() {
    let history = history_of(3);
    let mut kernel = Kernel::new(&history);
    let _parent = fold(&mut kernel, &history, 1, (0, 0), 2, &summary_of(1));
    let first = fold(&mut kernel, &history, 2, (1, 1), 1, &summary_of(10));
    let second = fold(&mut kernel, &history, 3, (2, 2), 1, &summary_of(10));
    let outcome = rollup_when_due(&kernel, &history, &policy(), &gate(15, 500, Ratio::ZERO), 1_000, &ByteCount);
    let RollupDue::Due(due) = outcome else {
        panic!("the two leaves hold 20 against a threshold of 15: {outcome:?}");
    };
    assert_eq!(due.children, vec![first, second]);
    assert_eq!(due.tier, 2, "one tier above its children");
}

// A host may store its leaves at tier 0. Told so, the gate judges them by `t1` and their
// merges by `t2`; told otherwise, tier 0 has no rung and is never due.
#[test]
fn a_host_that_stores_leaves_at_tier_zero_names_it() {
    let history = history_of(2);
    let mut kernel = Kernel::new(&history);
    fold(&mut kernel, &history, 1, (0, 0), 0, &summary_of(10));
    fold(&mut kernel, &history, 2, (1, 1), 0, &summary_of(10));
    let ask = |t1, leaf_tier| {
        let gate = RollupGate { leaf_tier, ..gate(t1, u64::MAX, Ratio::ZERO) };
        rollup_when_due(&kernel, &history, &policy(), &gate, 1_000, &ByteCount)
    };
    assert!(matches!(ask(20, 0), RollupDue::Due(_)), "mass 20 reaches t1");
    assert_eq!(ask(21, 0), RollupDue::BelowThreshold { tier: 0, mass: 20, threshold: 21 });
    assert_eq!(ask(20, 1), RollupDue::UnnamedTier { tier: 0 });
}

// Nothing to roll up: a single block is not a group, and a cap below two switches the
// policy off, even when the gate would pass.
#[test]
fn no_candidate_or_a_switched_off_policy_is_never_due() {
    let history = history_of(1);
    let mut kernel = Kernel::new(&history);
    let _only = fold(&mut kernel, &history, 1, (0, 0), 1, &summary_of(100));
    let lenient = gate(0, 0, Ratio::ZERO);
    assert_eq!(
        rollup_when_due(&kernel, &history, &policy(), &lenient, 1, &ByteCount),
        RollupDue::NoCandidate,
        "one block is not a group"
    );

    let (kernel, history, _, _) = two_tier1_children(10);
    let off = RollupPolicy { max_children: 1 };
    assert_eq!(
        rollup_when_due(&kernel, &history, &off, &lenient, 1, &ByteCount),
        RollupDue::NoCandidate,
        "a cap of one switches rollup selection off"
    );
}

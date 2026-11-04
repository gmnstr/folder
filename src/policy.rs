//! Compression policy: given what the model currently sees, decide which span the
//! host should ask the kernel to fold next.
//!
//! The kernel accepts a proposal or refuses it; it does not choose one. Choosing is
//! a policy decision with a cost model behind it, and that cost model belongs to the
//! host. Keeping the decision here means the kernel's contract stays "what is
//! accounted for", which is checkable, and the policy stays "what is worth folding
//! next", which a host can replace without touching authority.
//!
//! The rules encoded are the ones the kernel would otherwise refuse, or that would
//! lose meaning:
//!
//! * never propose a span that starts at a summary — a range cannot cover a block;
//! * never draw a span across a message the projection hides — the range would take
//!   in material the proposal never dispositioned;
//! * never split an indivisible group;
//! * never fold the recent tail the model is still working with;
//! * require at least a pair, because a one-message summary saves nothing.

use crate::history::History;
use crate::kernel::{MsgRef, RangePoint, RenderSlot, RenderView};
use crate::MsgId;

/// The span a policy recommends, in the form `Op::FoldRange` takes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoldCandidate {
    pub start: RangePoint,
    pub end: RangePoint,
    /// Messages the fold would cover, oldest first. The host needs them to write the
    /// dispositions, and asking it to recompute the span would let the two disagree.
    pub covered: Vec<MsgId>,
}

/// The oldest foldable span in `view`, leaving the last `keep_recent` slots alone.
///
/// `None` means there is nothing worth folding: the foldable prefix is shorter than
/// two messages, it is not a span the kernel would accept, or the projection already
/// begins with a summary.
pub fn next_fold(history: &History, view: &RenderView, keep_recent: usize) -> Option<FoldCandidate> {
    let end = view.slots.len().checked_sub(keep_recent)?;
    let run = foldable_prefix(view, end)?;
    let first = *run.first()?;
    let last = *run.last()?;
    if !foldable_span(history, &run) {
        return None;
    }
    let covered = run.iter().map(|msg| msg.id).collect();
    Some(FoldCandidate { start: RangePoint::Msg(first.clone()), end: RangePoint::Msg(last.clone()), covered })
}

/// The leading run of message slots of `view`, cut at `end`. Stops at the first
/// summary: a range may not cover a block, and the prefix is already compressed.
fn foldable_prefix(view: &RenderView, end: usize) -> Option<Vec<&MsgRef>> {
    let mut run: Vec<&MsgRef> = Vec::new();
    for slot in view.slots.iter().take(end) {
        match slot {
            RenderSlot::Message { msg } => run.push(msg),
            RenderSlot::Summary { .. } => break,
        }
    }
    (run.len() >= 2).then_some(run)
}

/// Whether `run` is a span the kernel would accept as it stands: its messages are
/// adjacent in the history, and every group it touches lies wholly inside it.
///
/// Adjacency is not implied by the projection. A message the projection omits leaves
/// no slot but keeps its order token, so the messages on either side of it stand next
/// to each other while the history still holds the omitted one between them. A range
/// drawn across that gap sweeps material the proposal never dispositioned, and the
/// kernel refuses it as `RangeError::NotContiguous`. A covered message cannot cause
/// the same gap here: its block would emit a summary at the earliest message it
/// covers, which stops the prefix before the run reaches the gap.
///
/// Group membership is equally unconstrained. A host that learns the rest of a group
/// late declares a rewrite, and a rewrite may put an unrelated message between the
/// halves; a group in the run with a member outside it is then split, which the
/// kernel refuses as `RangeError::BoundarySplitsGroup`. Both edges count, so every
/// touched group is checked rather than the run's last message alone.
fn foldable_span(history: &History, run: &[&MsgRef]) -> bool {
    let (first, last) = (run[0].seq, run[run.len() - 1].seq);
    if last.0 - first.0 + 1 != run.len() as u64 {
        return false;
    }
    run.iter().all(|msg| match history.get(msg.id).and_then(|m| m.group) {
        None => true,
        Some(group) => history.members(group).into_iter().all(|m| m.seq >= first && m.seq <= last),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel::{Disposition, Fault, Kernel, Op, ProposalDef, RangeError};

    fn history_of(texts: &[&str]) -> History {
        let mut h = History::new();
        for t in texts {
            h.append(*t);
        }
        h
    }

    #[test]
    fn the_tail_is_never_proposed() {
        let h = history_of(&["a", "b", "c", "d"]);
        let mut k = Kernel::new(&h);
        let v = k.issue_render_view(&h).unwrap();
        let view = v;
        let candidate = next_fold(&h, &view, 2).expect("a pair is foldable");
        assert_eq!(candidate.covered.len(), 2, "only the prefix, not the kept tail");
        assert_eq!(candidate.covered[0], MsgId(1));
        assert_eq!(next_fold(&h, &view, 4), None, "keeping everything leaves nothing");
    }

    #[test]
    fn a_span_that_would_split_a_group_is_not_proposed() {
        let mut h = History::new();
        h.append("a");
        h.append_grouped(vec![("call".to_string(), Some(crate::GroupId(9))), ("result".to_string(), Some(crate::GroupId(9)))])
            .unwrap();
        let mut k = Kernel::new(&h);
        let v = k.issue_render_view(&h).unwrap();
        let view = v;
        assert_eq!(next_fold(&h, &view, 1), None, "cutting the group is not an option");
        let candidate = next_fold(&h, &view, 0).expect("the whole thing is one group plus one");
        assert_eq!(candidate.covered.len(), 3);
    }

    #[test]
    fn a_one_message_prefix_is_not_worth_a_summary() {
        let h = history_of(&["a", "b"]);
        let mut k = Kernel::new(&h);
        let v = k.issue_render_view(&h).unwrap();
        let view = v;
        assert_eq!(next_fold(&h, &view, 1), None);
    }

    #[test]
    fn a_projection_that_starts_with_a_summary_proposes_nothing() {
        let h = history_of(&["a", "b", "c", "d"]);
        let mut k = Kernel::new(&h);
        let view = k.issue_view(&h).unwrap();
        let v = k.view(view).unwrap();
        let ops = vec![crate::kernel::Op::FoldRange {
            range: crate::kernel::FoldRange {
                start: v.msg_ref_at(0).unwrap().into(),
                end: v.msg_ref_at(1).unwrap().into(),
            },
            children: vec![],
            summary: "the opening pair".to_string(),
            tier: 1,
        }];
        let dispositions: Vec<crate::kernel::Disposition> = h
            .items()
            .iter()
            .enumerate()
            .map(|(i, m)| if i < 2 { crate::kernel::Disposition::cover(m.id, 0) } else { crate::kernel::Disposition::carry(m.id) })
            .collect();
        let def = crate::kernel::ProposalDef { id: crate::ProposalId(1), base_view: view, ops, dispositions };
        let p = k.prepare(&h, def).unwrap();
        k.accept(&h, &p).unwrap();
        let rendered = k.issue_render_view(&h).unwrap();
        assert_eq!(next_fold(&h, &rendered, 0), None);
    }

    /// A message may be retained *and* covered: `Disposition::pinned_cover` keeps it
    /// verbatim while a block still represents it. That state is legal, and it is the
    /// one a projection-only advisor cannot see: the message arrives as an ordinary
    /// `RenderSlot::Message`, so only the slot order stops a proposal over it.
    ///
    /// The block emits its one summary at the earliest message it covers, which is
    /// the first slot here, so the foldable prefix is already empty. This test pins
    /// that dependency: were the summary ever emitted later, the advisor would offer
    /// a span the kernel refuses, so the projection shape is asserted directly.
    #[test]
    fn a_message_a_block_still_represents_is_not_proposed_again() {
        let h = history_of(&["a", "b", "c", "d"]);
        let mut k = Kernel::new(&h);
        let view = k.issue_view(&h).unwrap();
        let v = k.view(view).unwrap();
        let ops = vec![Op::FoldRange {
            range: crate::kernel::FoldRange { start: v.msg_ref_at(0).unwrap().into(), end: v.msg_ref_at(1).unwrap().into() },
            children: vec![],
            summary: "the pinned pair".to_string(),
            tier: 1,
        }];
        let dispositions: Vec<Disposition> = h
            .items()
            .iter()
            .enumerate()
            .map(|(i, m)| {
                if i < 2 {
                    Disposition::pinned_cover(m.id, 0)
                } else {
                    Disposition::carry(m.id)
                }
            })
            .collect();
        let def = ProposalDef { id: crate::ProposalId(1), base_view: view, ops, dispositions };
        let p = k.prepare(&h, def).unwrap();
        k.accept(&h, &p).unwrap();

        let rendered = k.issue_render_view(&h).unwrap();
        assert_eq!(rendered.slots.len(), 5, "four messages verbatim, one summary: {rendered:?}");
        assert!(matches!(rendered.slots[0], RenderSlot::Message { .. }), "the pinned message still stands verbatim");
        assert!(matches!(rendered.slots[1], RenderSlot::Summary { .. }), "the summary stands at the earliest message it covers");

        assert_eq!(next_fold(&h, &rendered, 0), None, "the covered pair is not offered again");
        assert_eq!(next_fold(&h, &rendered, 2), None, "and not with a tail kept either");

        let again = k.issue_view(&h).unwrap();
        let view = k.view(again).unwrap();
        let ops = vec![Op::Fold {
            sources: vec![view.msg_ref_at(0).unwrap().clone(), view.msg_ref_at(1).unwrap().clone()],
            children: vec![],
            summary: "the same pair again".to_string(),
            tier: 1,
        }];
        let def = ProposalDef { id: crate::ProposalId(2), base_view: again, ops, dispositions: Vec::new() };
        let err = k.prepare(&h, def).expect_err("re-folding represented material is refused");
        assert!(
            matches!(err, Fault::Range { err: RangeError::OverlapsCommitted { .. }, .. }),
            "expected an overlap refusal, got {err:?}"
        );
    }

    /// A group is indivisible at both edges, and its members need not be adjacent:
    /// a host that learns the rest of a group late declares a rewrite, and the
    /// rewritten order may place an unrelated message between the halves. The span
    /// that stops after the first half looks group-free by its last slot, and only a
    /// check of every touched group refuses it.
    #[test]
    fn a_group_whose_halves_are_not_adjacent_is_not_split() {
        let mut h = History::new();
        h.append("a");
        h.append_grouped(vec![
            ("call".to_string(), Some(crate::GroupId(9))),
            ("result".to_string(), Some(crate::GroupId(9))),
        ])
        .unwrap();
        h.append("note");
        let authored: Vec<crate::history::Authored> =
            h.items().iter().map(crate::history::Authored::carry).collect();
        // a, call, note, result: the group is now {Seq(2), Seq(4)}.
        h.rewrite(&[authored[0].clone(), authored[1].clone(), authored[3].clone(), authored[2].clone()]).unwrap();

        let mut k = Kernel::new(&h);
        let view = k.issue_render_view(&h).unwrap();
        assert_eq!(next_fold(&h, &view, 1), None, "the first half alone is not a span");
        let whole = next_fold(&h, &view, 0).expect("the whole history holds the group entire");
        assert_eq!(whole.covered.len(), 4);

        let again = k.issue_view(&h).unwrap();
        let v = k.view(again).unwrap();
        let ops = vec![Op::FoldRange {
            range: crate::kernel::FoldRange {
                start: v.msg_ref_at(0).unwrap().into(),
                end: v.msg_ref_at(2).unwrap().into(),
            },
            children: vec![],
            summary: "a and the call".to_string(),
            tier: 1,
        }];
        let dispositions: Vec<Disposition> = h
            .items()
            .iter()
            .enumerate()
            .map(|(i, m)| if i < 3 { Disposition::cover(m.id, 0) } else { Disposition::carry(m.id) })
            .collect();
        let def = ProposalDef { id: crate::ProposalId(2), base_view: again, ops, dispositions };
        let err = k.prepare(&h, def).expect_err("a span that cuts the group is refused");
        assert!(
            matches!(err, Fault::Range { err: RangeError::BoundarySplitsGroup { .. }, .. }),
            "expected a group-split refusal, got {err:?}"
        );
    }

    /// An omitted message leaves no slot but keeps its order token, so the messages on
    /// either side of it stand next to each other in the projection with no summary
    /// anywhere before them. The pair looks foldable, but the range between them also
    /// covers the omitted message, which the proposal never dispositioned — the kernel
    /// refuses that span as `NotContiguous`, so the policy must not offer it.
    #[test]
    fn a_message_the_projection_omits_is_not_folded_around() {
        let h = history_of(&["one", "two", "three", "four", "five"]);
        let mut k = Kernel::new(&h);
        let view = k.issue_view(&h).unwrap();
        let dispositions: Vec<Disposition> = h
            .items()
            .iter()
            .enumerate()
            .map(|(i, m)| {
                if i == 2 {
                    Disposition::omit(m.id, crate::kernel::OmitReason::PolicyBudget)
                } else {
                    Disposition::retain(m.id)
                }
            })
            .collect();
        let def = ProposalDef { id: crate::ProposalId(1), base_view: view, ops: vec![], dispositions };
        let p = k.prepare(&h, def).unwrap();
        k.accept(&h, &p).unwrap();

        let rendered = k.issue_render_view(&h).unwrap();
        assert_eq!(rendered.slots.len(), 4, "the omitted message has no slot: {rendered:?}");
        assert!(matches!(rendered.slots[0], RenderSlot::Message { .. }));
        assert!(matches!(rendered.slots[1], RenderSlot::Message { .. }));
        assert!(
            next_fold(&h, &rendered, 0).is_none(),
            "the span between two visible messages would cover the omitted one"
        );

        // The span the old check would have offered is the one the kernel refuses.
        let again = k.issue_view(&h).unwrap();
        let v = k.view(again).unwrap();
        let ops = vec![Op::FoldRange {
            range: crate::kernel::FoldRange {
                start: v.msg_ref_at(0).unwrap().into(),
                end: v.msg_ref_at(3).unwrap().into(),
            },
            children: vec![],
            summary: "one to five".to_string(),
            tier: 1,
        }];
        let dispositions: Vec<Disposition> = h
            .items()
            .iter()
            .enumerate()
            .map(|(i, m)| {
                if i == 2 {
                    Disposition::omit(m.id, crate::kernel::OmitReason::PolicyBudget)
                } else {
                    Disposition::cover(m.id, 0)
                }
            })
            .collect();
        let def = ProposalDef { id: crate::ProposalId(2), base_view: again, ops, dispositions };
        let err = k.prepare(&h, def).expect_err("a range over an omitted message is refused");
        assert!(
            matches!(err, Fault::Range { err: RangeError::NotContiguous { .. }, .. }),
            "expected a gap refusal, got {err:?}"
        );
    }
}

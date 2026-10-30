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
/// two messages, it ends inside a group, or the projection already begins with a
/// summary.
pub fn next_fold(history: &History, view: &RenderView, keep_recent: usize) -> Option<FoldCandidate> {
    let end = view.slots.len().checked_sub(keep_recent)?;
    let run = foldable_prefix(view, end)?;
    let first = *run.first()?;
    let last = *run.last()?;
    if continues(history, last) {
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

/// Whether the group of `msg` also contains a message after it, i.e. whether the
/// group continues past the end of the span.
fn continues(history: &History, msg: &MsgRef) -> bool {
    let Some(message) = history.get(msg.id) else { return false };
    let Some(group) = message.group else { return false };
    history.members(group).into_iter().any(|m| m.seq > message.seq)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel::Kernel;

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
}

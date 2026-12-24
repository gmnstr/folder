//! Retrieval: read back what a summary stands for, without changing what was
//! accepted.
//!
//! Restoration in the kernel is an eligibility flag, not a rendering change: a
//! restored block is still summarised in the projection, it may simply be refolded.
//! Showing the material again is a *read*, and reads do not belong in the
//! authoritative state — if they did, "what the model saw" would depend on how many
//! times a host asked, and two hosts that asked differently would disagree about
//! accepted history.
//!
//! So this module is a pure function of accepted state plus the caller's choice of
//! depth. It never mutates, never issues capabilities, and never writes a commit.
//!
//! One tier up is the useful default: the material the summary replaced, with any
//! nested summaries left folded. A nested block is normally one this consumed, because
//! the kernel retires a child into its parent rather than keeping two live summaries
//! over one span. A block reached through `copy_of` is the exception — it is retired
//! into the rollup the decomposition replaced and never into the copy — and because a
//! copy stands in for its target rather than for a summary of it, its edge is read
//! transparently: one tier up of a copy is one tier up of the block it copies — the
//! same material, in the same shape. A copied block is normally retired by the time
//! the copy exists, and this module refuses retired names, so the equality is with
//! the material the two names stand for, not with a standalone read of the target
//! that the API will hand back.

use crate::history::History;
use crate::kernel::{Kernel, RenderView};
use crate::kernel::Block;
use crate::kernel::{BlockStatus, Retirement};
use crate::{BlockId, MsgId, Seq};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Depth {
    /// The block's own material: direct messages verbatim, nested blocks — live or
    /// consumed by this parent — as one summary line each. A `copy_of` edge is
    /// transparent: the copy is read exactly as the block it copies is read, at the
    /// same depth, and reports the same `tier` — the tier of the block whose
    /// material it names. A copy stands for that material; it is not a level above
    /// it.
    OneTierUp,
    /// Every message the block stands for, recursively.
    Full,
}

/// What a block stands for, rendered read-only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Retrieved {
    pub block: BlockId,
    pub tier: u8,
    /// One line per element, in projection order.
    pub lines: Vec<String>,
    /// Every message the block transitively covers, in sequence order.
    pub covers: Vec<MsgId>,
}

impl Retrieved {
    pub fn text(&self) -> String {
        self.lines.join("\n")
    }
}

/// Read the content of `block` without touching accepted state.
///
/// `None` when the block does not exist or is retired: a retired block is provenance,
/// not projection, and re-reading it would hand the caller material no longer
/// accounted for in the current epoch.
pub fn block(kernel: &Kernel, history: &History, block: BlockId, depth: Depth) -> Option<Retrieved> {
    let state = kernel.state();
    let b = state.blocks.get(&block)?;
    if !b.is_active() {
        return None;
    }
    let mut lines: Vec<(Seq, String)> = Vec::new();
    let mut covers: Vec<MsgId> = Vec::new();
    let mut seen: BTreeSet<MsgId> = BTreeSet::new();
    collect(kernel, b, depth, &mut lines, &mut covers, &mut seen);
    lines.sort_by_key(|(seq, _)| *seq);
    covers.sort_by_key(|id| history.get(*id).map(|m| m.seq.0).unwrap_or(u64::MAX));
    // `covers` is a set of messages in sequence order: the block may reach one message
    // by more than one declared edge, and naming it twice would misreport its material.
    covers.dedup();
    let tier = material_tier(kernel, b);
    Some(Retrieved { block, tier, lines: lines.into_iter().map(|(_, l)| l).collect(), covers })
}

/// The tier of the material a block names.
///
/// A pure copy (`sources` and `children` empty, one `copied` edge) stands for the
/// block it copies rather than for a level above it, so a read through it reports
/// that block's tier. Copies of copies resolve to the same origin, and the walk is
/// bounded by the block table, which `check_acyclic` keeps acyclic.
fn material_tier(kernel: &Kernel, block: &Block) -> u8 {
    let mut current = block;
    let mut seen: Vec<BlockId> = vec![block.id];
    while current.sources.is_empty() && current.children.is_empty() && current.copied.len() == 1 {
        let next = current.copied[0];
        if seen.contains(&next) {
            break;
        }
        let Some(next_block) = kernel.state().blocks.get(&next) else { break };
        seen.push(next);
        current = next_block;
    }
    current.tier
}

/// The block a projection shows at `index`, and its material.
///
/// The slot carries a [`BlockRef`] — a capability naming a store, a lifetime, an
/// epoch, an anchor and a summary generation — not a bare block id. Resolving the
/// numeric id alone would let a projection shown by one kernel read whatever the
/// kernel passed in happens to hold at that id, which is a read of someone else's
/// material. The reference is therefore validated against this kernel first, and a
/// projection that does not belong to it resolves to nothing.
pub fn at_slot(kernel: &Kernel, history: &History, view: &RenderView, index: usize, depth: Depth) -> Option<Retrieved> {
    let block = view.slot_block(index)?;
    let id = kernel.validate_block_ref(block).ok()?;
    self::block(kernel, history, id, depth)
}

/// A child of `parent` that still belongs to its material: either a live block, or
/// one this parent consumed (the kernel retires a nested block into its parent, so
/// "nested" and "consumed" are the same relation here). Copy edges are not children:
/// `collect` follows them separately, because a copy never consumes and its target is
/// retired into whatever folded it, not into the copy.
fn nested(child: &Block, parent: BlockId) -> bool {
    match &child.status {
        BlockStatus::Active => true,
        BlockStatus::Retired(Retirement::Consumed(by)) => *by == parent,
        BlockStatus::Retired(Retirement::Unfolded) => false,
        // A decomposed block was split into its own parts rather than folded into a
        // parent: its material now stands in those parts, so it is not part of any
        // parent's material.
        BlockStatus::Retired(Retirement::Decomposed { .. }) => false,
        // An invalidated block stands for material a rewrite has since changed. It is
        // a tombstone, not provenance: nothing may present its text.
        BlockStatus::Retired(Retirement::Invalidated) => false,
    }
}

fn collect(
    kernel: &Kernel,
    b: &Block,
    depth: Depth,
    lines: &mut Vec<(Seq, String)>,
    covers: &mut Vec<MsgId>,
    seen: &mut BTreeSet<MsgId>,
) {
    for source in &b.sources {
        // One line per message, not one per path: a block may reach the same message
        // through more than one declared edge — a source its child also covers, or two
        // copies of one original — and repeating it would describe the same material
        // twice. The key is the identity, so two distinct messages with equal text
        // stay two lines.
        if !seen.insert(source.id) {
            continue;
        }
        lines.push((source.seq, source.content.clone()));
        covers.push(source.id);
    }
    for child in &b.children {
        let Some(child_block) = kernel.state().blocks.get(child) else { continue };
        if !nested(child_block, b.id) {
            continue;
        }
        match depth {
            Depth::OneTierUp => {
                // A child summary with no binding position (its material is no
                // longer bound — a state only reachable through `from_state`, since
                // reconciliation invalidates such blocks) still carries material, so
                // it is rendered after positioned material instead of aborting the
                // read.
                let anchor = kernel.block_anchor(*child).unwrap_or(Seq(u64::MAX));
                let line = format!("{}: {}", child_block.id.0, child_block.summary);
                lines.push((anchor, line));
                for msg in kernel.transitive_sources(*child) {
                    covers.push(msg);
                }
            }
            Depth::Full => {
                collect(kernel, child_block, depth, lines, covers, seen);
            }
        }
    }
    // A copy edge is provenance, not consumption: the copied block was already
    // retired into the rollup this decomposition replaced (or into something else
    // entirely), so `nested` cannot gate it — checked there, a copy would disclose
    // nothing at all. The copy stands in for its target exactly, so the read continues
    // at the *same* depth: one tier up of a copy is one tier up of the block it copies,
    // and a full read of the copy is a full read of that block.
    for copied in &b.copied {
        let Some(copied_block) = kernel.state().blocks.get(copied) else { continue };
        collect(kernel, copied_block, depth, lines, covers, seen);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::History;
    use crate::kernel::{AcceptOutcome, Binding, Disposition, FoldRange, Kernel, Op, ProposalDef, RenderSlot};
    use crate::ProposalId;

    fn folded() -> (History, Kernel, BlockId) {
        let mut h = History::new();
        for t in ["first", "second", "third", "fourth"] {
            h.append(t);
        }
        let mut k = Kernel::new(&h);
        let view = k.issue_view(&h).unwrap();
        let v = k.view(view).unwrap();
        let op = Op::FoldRange {
            range: FoldRange { start: v.msg_ref_at(0).unwrap().into(), end: v.msg_ref_at(1).unwrap().into() },
            children: vec![],
            summary: "the opening pair".to_string(),
            tier: 1,
        };
        let dispositions: Vec<Disposition> = h
            .items()
            .iter()
            .enumerate()
            .map(|(i, m)| if i < 2 { Disposition::cover(m.id, 0) } else { Disposition::retain(m.id) })
            .collect();
        let p = k.prepare(&h, ProposalDef { id: ProposalId(1), base_view: view, ops: vec![op], dispositions }).unwrap();
        let id = match k.accept(&h, &p).unwrap() {
            AcceptOutcome::Committed { blocks, .. } => blocks[0],
            other => panic!("expected a commit, got {other:?}"),
        };
        (h, k, id)
    }

    #[test]
    fn one_tier_up_returns_the_material_behind_the_summary() {
        let (h, k, id) = folded();
        let got = block(&k, &h, id, Depth::OneTierUp).expect("retrievable");
        assert_eq!(got.text(), "first\nsecond");
        assert_eq!(got.covers, vec![MsgId(1), MsgId(2)]);
        assert_eq!(got.tier, 1);
    }

    #[test]
    fn retrieval_is_a_read() {
        let (h, k, id) = folded();
        let before = k.state().clone();
        let _ = block(&k, &h, id, Depth::Full);
        let _ = block(&k, &h, id, Depth::OneTierUp);
        assert_eq!(k.state(), &before, "reading changes nothing");
    }

    #[test]
    fn a_retired_block_is_not_retrievable() {
        let (h, mut k, id) = folded();
        let view = k.issue_view(&h).unwrap();
        let op = Op::Unfold { block: k.block_ref(id).unwrap() };
        let dispositions: Vec<Disposition> = h.items().iter().map(|m| Disposition::retain(m.id)).collect();
        let p = k.prepare(&h, ProposalDef { id: ProposalId(2), base_view: view, ops: vec![op], dispositions }).unwrap();
        k.accept(&h, &p).unwrap();
        assert_eq!(block(&k, &h, id, Depth::OneTierUp), None, "provenance is not projection");
    }

    #[test]
    fn a_projection_slot_resolves_to_its_block() {
        let (h, mut k, id) = folded();
        let view = k.issue_render_view(&h).unwrap();
        let rendered = view;
        let got = at_slot(&k, &h, &rendered, 0, Depth::OneTierUp).expect("slot 0 is the summary");
        assert_eq!(got.block, id);
        assert_eq!(at_slot(&k, &h, &rendered, 1, Depth::OneTierUp), None, "slot 1 is a message");
    }

    #[test]
    fn a_child_without_a_binding_position_still_renders() {
        let (h, mut k, child) = folded();
        let view = k.issue_view(&h).unwrap();
        let op = Op::Fold { sources: vec![], children: vec![child], summary: "rollup".to_string(), tier: 2 };
        let dispositions: Vec<Disposition> = h.items().iter().map(|m| Disposition::carry(m.id)).collect();
        let p = k.prepare(&h, ProposalDef { id: ProposalId(2), base_view: view, ops: vec![op], dispositions }).unwrap();
        let parent = match k.accept(&h, &p).unwrap() {
            AcceptOutcome::Committed { blocks, .. } => blocks[0],
            other => panic!("expected a commit, got {other:?}"),
        };
        // A state whose binding no longer holds the child's material is not one the
        // accepting kernel would produce, but `from_state` accepts it as structurally
        // valid; the read must still be complete rather than aborting.
        let mut state = k.state().clone();
        state.binding = Binding { epoch: state.epoch, history_rev: state.history_rev, next_id: None, items: Vec::new() };
        state.accounting.clear();
        let orphaned = Kernel::from_state(state).expect("structurally valid");
        let got = block(&orphaned, &h, parent, Depth::OneTierUp).expect("summary still renders");
        assert!(got.lines.last().expect("a line").ends_with(": the opening pair"), "lines: {:?}", got.lines);
        assert_eq!(got.covers, vec![MsgId(1), MsgId(2)], "the child's material is still reported");
    }

    #[test]
    fn a_slot_reference_from_another_store_does_not_resolve() {
        // A summary slot carries a capability, not a bare id: store, lifetime, epoch,
        // anchor and summary generation. Reading by id alone lets a projection shown
        // by one kernel read whatever the supplied kernel happens to hold at that id.
        let (h, mut k, id) = folded();
        let rendered = k.issue_render_view(&h).unwrap();
        let mut foreign = rendered.clone();
        match &mut foreign.slots[0] {
            RenderSlot::Summary { block, .. } => block.store = crate::StoreId::new(999),
            other => panic!("expected a summary slot, got {other:?}"),
        }
        assert_eq!(
            at_slot(&k, &h, &rendered, 0, Depth::OneTierUp).map(|r| r.block),
            Some(id),
            "the reference this kernel issued still resolves"
        );
        assert_eq!(
            at_slot(&k, &h, &foreign, 0, Depth::OneTierUp),
            None,
            "a reference issued by another store is not a capability here"
        );
    }
}

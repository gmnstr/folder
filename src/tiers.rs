//! Tier management: how deep a summary sits, and which tier a new or refolded block
//! may claim.
//!
//! The kernel validates one rule about tiers — a refold may not make a block
//! shallower (`Defect::TierRegression`), because "deeper compression" that moves back
//! towards verbatim text would be a restoration wearing a refold's name. Everything
//! else about tiers is naming, and naming belongs to the caller: this module gives
//! the small number of relationships a host needs so two hosts do not invent
//! incompatible scales.
//!
//! The scale is deliberately a plain `u8` with named rungs rather than an enum: a
//! block records the number it was given, and narrowing that to a closed set would
//! mean either rejecting tiers the kernel already accepted or making every host
//! agree on a vocabulary it does not need.

/// A summary of verbatim messages.
pub const SUMMARY: u8 = 1;
/// A summary of summaries: folds several `SUMMARY` blocks.
pub const ROLLUP: u8 = 2;
/// A rollup of rollups, for material that is far behind the working set.
pub const ARCHIVE: u8 = 3;

/// The deepest rung this scale names. A parent must sit strictly above its children
/// to be distinguishable from them.
pub const DEEPEST: u8 = ARCHIVE;

/// One rung deeper, saturating at [`DEEPEST`].
pub fn deeper(tier: u8) -> u8 {
    tier.saturating_add(1).min(DEEPEST)
}

/// The tier a block that consumes `children` must claim: strictly above every child,
/// so that a projection can tell a rollup from what it rolled up.
///
/// A fold with no children is a plain summary of messages and sits at [`SUMMARY`].
pub fn for_children(children: &[u8]) -> u8 {
    match children.iter().copied().max() {
        Some(deepest_child) => deeper(deepest_child),
        None => SUMMARY,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::History;
    use crate::kernel::{Disposition, FoldRange, Kernel, Op, ProposalDef};
    use crate::ProposalId;

    #[test]
    fn a_parent_sits_above_its_children() {
        assert_eq!(for_children(&[]), SUMMARY);
        assert_eq!(for_children(&[SUMMARY]), ROLLUP);
        assert_eq!(for_children(&[SUMMARY, ROLLUP]), ARCHIVE);
    }

    #[test]
    fn deeper_saturates_at_the_named_scale() {
        assert_eq!(deeper(SUMMARY), ROLLUP);
        assert_eq!(deeper(ARCHIVE), ARCHIVE);
        assert_eq!(deeper(200), DEEPEST);
    }

    #[test]
    fn the_kernel_agrees_with_the_scale() {
        // The module's claim is only useful if the kernel accepts what it computes.
        let mut h = History::new();
        for t in ["a", "b", "c", "d"] {
            h.append(t);
        }
        let mut k = Kernel::new(&h);
        let view = k.issue_view(&h).unwrap();
        let v = k.view(view).unwrap();
        let inner = Op::FoldRange {
            range: FoldRange { start: v.msg_ref_at(0).unwrap().into(), end: v.msg_ref_at(1).unwrap().into() },
            children: vec![],
            summary: "opening".to_string(),
            tier: SUMMARY,
        };
        let dispositions: Vec<Disposition> = h
            .items()
            .iter()
            .enumerate()
            .map(|(i, m)| if i < 2 { Disposition::cover(m.id, 0) } else { Disposition::retain(m.id) })
            .collect();
        let p = k.prepare(&h, ProposalDef { id: ProposalId(1), base_view: view, ops: vec![inner], dispositions }).unwrap();
        k.accept(&h, &p).unwrap();
        let tier = k.state().blocks.values().next().unwrap().tier;
        assert_eq!(tier, SUMMARY);
    }
}

//! Tier management: how deep a summary sits, and which tier a new or refolded block
//! may claim.
//!
//! The kernel enforces non-descent in two places, and that is what makes "monotone
//! along consumption" (I5) a property of kernel state rather than a convention:
//!
//! * a block that consumes children may not sit *below* a child in tier
//!   (`Defect::TierBelowChild`), so "deeper" never means "shallower" on one path;
//! * a refold may not make a block shallower (`Defect::TierRegression`), because
//!   "deeper compression" that moves back towards verbatim text would be a
//!   restoration wearing a refold's name.
//!
//! Both are re-checked over every block by `State::validate_provenance`, so a
//! durable state that descends in tier is refused at recovery exactly like a broken
//! provenance graph.
//!
//! *Strict* ascent is this module's promise, not the kernel's: [`for_children`] names
//! a parent one rung above its deepest child. A caller that declares its own tier may
//! legally tie its child, because `tier` is advisory — nothing derives behaviour from
//! it — and only the relative order matters.
//!
//! Everything else about tiers is naming, and naming belongs to the caller: this
//! module gives the small number of relationships a host needs so two hosts do not
//! invent incompatible scales.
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

/// The deepest rung this scale *names*. It is a naming boundary, not the end of the
/// scale: a parent must sit strictly above its children, and the numbers are open
/// above [`ARCHIVE`] precisely so that a rollup of archives has somewhere to go.
pub const DEEPEST: u8 = ARCHIVE;

/// One rung deeper. Never lowers a tier: an unnamed depth is still a depth, so
/// `deeper(200) == 201` and `deeper(ARCHIVE) > ARCHIVE`.
///
/// The scale is exhausted at `u8::MAX`: there is no representable tier strictly
/// above it, so a host that has reached the top must not nest that block again.
/// The kernel only rejects a parent *below* its child, so the top is the policy's
/// to report — [`for_children_checked`] reports it, and [`for_children`] is the
/// saturating convenience that cannot.
pub fn deeper(tier: u8) -> u8 {
    tier.saturating_add(1)
}

/// The tier a block that consumes `children` must claim: strictly above every child,
/// so that a projection can tell a rollup from what it rolled up.
///
/// A fold with no children is a plain summary of messages and sits at [`SUMMARY`].
///
/// This is the saturating convenience. It cannot keep its promise at the top of the
/// scale: there is no representable tier strictly above `u8::MAX`, so a child at
/// `u8::MAX` produces a *tie*. A caller that needs the guarantee to hold uses
/// [`for_children_checked`] and reports the exhaustion itself.
pub fn for_children(children: &[u8]) -> u8 {
    for_children_checked(children).unwrap_or(u8::MAX)
}

/// [`for_children`] with the top of the scale reported instead of hidden.
///
/// `None` means "no representable tier is strictly above every child", which happens
/// only when the deepest child already sits at `u8::MAX`. The kernel accepts a tie
/// (its half of I5 is non-descent), so a caller that folds in that position is not
/// stopped by the kernel — it must decide, and this is where it finds out.
pub fn for_children_checked(children: &[u8]) -> Option<u8> {
    match children.iter().copied().max() {
        Some(u8::MAX) => None,
        Some(deepest_child) => Some(deeper(deepest_child)),
        None => Some(SUMMARY),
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
        assert!(
            for_children(&[ARCHIVE]) > ARCHIVE,
            "an archive of archives is deeper than an archive"
        );
        // The checked form is the one that cannot lie: at the top of the range it
        // reports the exhaustion instead of returning a tie.
        assert_eq!(for_children_checked(&[ARCHIVE]), Some(ARCHIVE + 1));
        assert_eq!(for_children_checked(&[u8::MAX]), None);
    }

    #[test]
    fn deeper_never_lowers_a_tier() {
        assert_eq!(deeper(SUMMARY), ROLLUP);
        assert_eq!(deeper(ARCHIVE), ARCHIVE + 1);
        assert_eq!(deeper(200), 201);
        // The scale is exhausted at the top of the range: there is no tier strictly
        // above `u8::MAX`, so the saturated convenience returns a tie. A caller that
        // nests a `u8::MAX` child must accept the tie or use `for_children_checked`.
        assert_eq!(deeper(u8::MAX), u8::MAX);
        assert_eq!(for_children(&[u8::MAX]), u8::MAX);
        assert_eq!(for_children_checked(&[u8::MAX]), None);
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

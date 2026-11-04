//! Executable correspondence for the frontier-decomposition laws that
//! `docs/evidence/acp-formal-2026-11-03/AcpFormal/Decompose.lean` proves.
//!
//! Run: `cargo test --test formal_correspondence`.
//!
//! The Lean model proves these laws abstractly; this file measures that the
//! kernel at *this* commit still behaves the way the laws describe. It is the
//! calibration half, not the proof: each case pins one shape the model permits
//! or refuses and asserts the kernel's observable answer — commits, refusals
//! with their `Defect`, cover sets, block provenance and allocation counts.
//! Nothing here checks a value the Lean model leaves abstract.
//!
//! Correspondence conventions: message `n` in AcpFormal is `message n+1` here,
//! and kernel block ids are allocated in `State.next` order, so Lean's i-th
//! committed block is the i-th id here. The probes compare observable state —
//! cover sets, rendered slots, block status and provenance, allocation counts —
//! never internals the Lean model leaves abstract (view/epoch bookkeeping, tier,
//! summary text).
//!
//! Deliberate non-correspondences (documented, not probed): Lean permits
//! `copyOf` to name any earlier block including the replaced block, permits a
//! copy part to declare `sources`/`children`, and has no summary text at all;
//! the kernel refuses those as `SelfCopy`, `CopyWithSources` and
//! `CopySummaryDiffers`. Every shape asserted below is legal on both sides.
//! The kernel also requires a declared `OmitReason` where Lean has a bare
//! `omitted` flag, so withdrawals here use `PolicyBudget`.

use std::collections::BTreeMap;

use acp_txn::history::History;
use acp_txn::journal::{Host, HostError};
use acp_txn::kernel::{
    AcceptOutcome, BlockStatus, Defect, Disposition, Fault, FrontierPart, MsgRef, OmitReason, Op,
    ProjectionError, ProposalDef, Reconciliation, Rendered, Retirement,
};
use acp_txn::{BlockId, MsgId, ProposalId, Seq, ViewId};

// ---------------------------------------------------------------------------
// fixture
// ---------------------------------------------------------------------------

struct Fx {
    host: Host,
    h: History,
    next: u64,
}

impl Fx {
    fn new(n: usize) -> Fx {
        let mut h = History::new();
        for i in 0..n {
            h.append(format!("message {}", i + 1));
        }
        let host = Host::bootstrap(h.clone()).expect("bootstrap");
        Fx { host, h, next: 1 }
    }

    fn mid(&self, index: usize) -> MsgId {
        self.h.at(index).expect("message").id
    }

    fn view(&mut self) -> ViewId {
        self.host.kernel.issue_view(&self.h).expect("view")
    }

    fn at(&self, view: ViewId, index: usize) -> MsgRef {
        self.host.kernel.view(view).expect("live view").msg_ref_at(index).expect("ref")
    }

    fn block(&self, id: BlockId) -> acp_txn::kernel::Block {
        self.host.kernel.state().blocks.get(&id).expect("block").clone()
    }

    fn status(&self, id: BlockId) -> BlockStatus {
        self.block(id).status
    }

    fn covers(&self) -> BTreeMap<MsgId, BlockId> {
        self.host
            .kernel
            .state()
            .accounting
            .iter()
            .filter_map(|(m, a)| a.cover.map(|b| (*m, b)))
            .collect()
    }

    fn retained(&self) -> BTreeMap<MsgId, bool> {
        self.host
            .kernel
            .state()
            .accounting
            .iter()
            .map(|(m, a)| (*m, a.retain))
            .collect()
    }

    fn blocks_len(&self) -> usize {
        self.host.kernel.state().blocks.len()
    }

    /// Blocks a rewrite has invalidated. The kernel retires them in place as
    /// tombstones rather than deleting them, so `blocks_len()` keeps counting
    /// them and only this count says how much of the table is still live.
    fn tombstones(&self) -> usize {
        self.host
            .kernel
            .state()
            .blocks
            .values()
            .filter(|b| b.is_invalidated())
            .count()
    }

    fn next_block(&self) -> BlockId {
        BlockId(self.host.kernel.state().next_block)
    }

    fn carry_all(&self) -> Vec<Disposition> {
        self.h.items().iter().map(|m| Disposition::carry(m.id)).collect()
    }

    fn submit(
        &mut self,
        view: ViewId,
        ops: Vec<Op>,
        d: Vec<Disposition>,
    ) -> Result<AcceptOutcome, HostError> {
        let id = self.next;
        self.next += 1;
        let p = self
            .host
            .kernel
            .prepare(&self.h, ProposalDef { id: ProposalId(id), base_view: view, ops, dispositions: d })
            .map_err(HostError::Rejected)?;
        self.host.accept(&p).map(|(outcome, _)| outcome)
    }

    fn committed(&mut self, view: ViewId, ops: Vec<Op>, d: Vec<Disposition>) -> Vec<BlockId> {
        match self.submit(view, ops, d).expect("proposal accepted") {
            AcceptOutcome::Committed { blocks, .. } => blocks,
            other => panic!("expected a commit, got {other:?}"),
        }
    }

    /// `(verbatim messages, summaries as (block, sorted covers, at))`, in render order.
    fn rendered(&self) -> (Vec<MsgId>, Vec<(BlockId, Vec<MsgId>, Seq)>) {
        let mut msgs = Vec::new();
        let mut sums = Vec::new();
        for slot in self.host.kernel.render(&self.h).expect("legal projection") {
            match slot {
                Rendered::Message { msg, .. } => msgs.push(msg),
                Rendered::Summary { block, mut covers, at, .. } => {
                    covers.sort();
                    sums.push((block, covers, at));
                }
            }
        }
        (msgs, sums)
    }

    fn defect(&self, err: HostError) -> Defect {
        match err {
            HostError::Rejected(Fault::Defect(defect)) => defect,
            other => panic!("expected a plan defect, got {other:?}"),
        }
    }

    /// Rewrite one message on the host's own history — the copy `Host::reconcile`
    /// reads — and mirror the new epoch into the fixture's view history.
    fn rewrite(&mut self, index: usize, text: &str) {
        let mut authored = self.host.history.carry_all();
        authored[index].content = text.to_string();
        self.host.history.rewrite(&authored).expect("rewrite opens an epoch");
        self.h = self.host.history.clone();
    }

    fn block_ref(&self, id: BlockId) -> acp_txn::kernel::BlockRef {
        self.host.kernel.block_ref(id).expect("live block")
    }

    fn transitive(&self, id: BlockId) -> Vec<MsgId> {
        self.host.kernel.transitive_sources(id).into_iter().collect()
    }
}

/// Fold `[from..=to]` into one block covering exactly those messages.
fn fold_all(fx: &mut Fx, from: usize, to: usize, summary: &str) -> BlockId {
    let view = fx.view();
    let sources: Vec<MsgRef> = (from..=to).map(|i| fx.at(view, i)).collect();
    let d: Vec<Disposition> = (0..fx.h.items().len())
        .map(|i| {
            if (from..=to).contains(&i) {
                Disposition::cover(fx.mid(i), 0)
            } else {
                Disposition::carry(fx.mid(i))
            }
        })
        .collect();
    let op = Op::Fold { sources, children: Vec::new(), summary: summary.to_string(), tier: 1 };
    fx.committed(view, vec![op], d)[0]
}

/// Fold a parent around existing children. It covers exactly `covered`, which must
/// be a subset of the union of the children's sources plus `own`.
fn fold_rollup(
    fx: &mut Fx,
    children: Vec<BlockId>,
    own: &[usize],
    covered: &[usize],
    summary: &str,
) -> BlockId {
    let view = fx.view();
    let sources: Vec<MsgRef> = own.iter().map(|i| fx.at(view, *i)).collect();
    let d: Vec<Disposition> = (0..fx.h.items().len())
        .map(|i| {
            if covered.contains(&i) {
                Disposition::cover(fx.mid(i), 0)
            } else {
                Disposition::carry(fx.mid(i))
            }
        })
        .collect();
    // A rollup sits above its children in the tier lattice; the leaves are tier 1.
    let op = Op::Fold { sources, children, summary: summary.to_string(), tier: 2 };
    fx.committed(view, vec![op], d)[0]
}

/// A copy part inherits its member's tier: the kernel refuses a part below the
/// block it copies (`Defect::TierBelowChild`).
/// A copy part. The kernel requires it to reuse the copied block's summary
/// (`Defect::CopySummaryDiffers` otherwise), so the fixture never invents one:
/// `copy_part_with_summary` exists for the test that asserts that refusal.
fn copy_part(fx: &Fx, of: BlockId) -> FrontierPart {
    copy_part_with_summary(fx, of, &fx.block(of).summary)
}

fn copy_part_with_summary(fx: &Fx, of: BlockId, summary: &str) -> FrontierPart {
    FrontierPart {
        sources: Vec::new(),
        children: Vec::new(),
        copy_of: Some(of),
        summary: summary.to_string(),
        tier: fx.block(of).tier,
    }
}

fn withdraw(fx: &Fx, index: usize) -> Vec<Disposition> {
    (0..fx.h.items().len())
        .map(|i| {
            if i == index {
                Disposition::omit(fx.mid(i), OmitReason::PolicyBudget)
            } else {
                Disposition::carry(fx.mid(i))
            }
        })
        .collect()
}

/// Four messages rolled up as `R{ A(0,1), B(2,3) }`, `R` covering all four.
fn rollup() -> (Fx, BlockId, BlockId, BlockId) {
    let mut fx = Fx::new(4);
    let a = fold_all(&mut fx, 0, 1, "first pair");
    let b = fold_all(&mut fx, 2, 3, "second pair");
    let r = fold_rollup(&mut fx, vec![a, b], &[], &[0, 1, 2, 3], "both pairs");
    (fx, r, a, b)
}

// ---------------------------------------------------------------------------
// D1/D3 — redistribution is `current covers(R) ∩ provenance(part)`
// ---------------------------------------------------------------------------

#[test]
fn decompose_covers_equal_the_intersection_with_part_provenance() {
    let (mut fx, r, a, b) = rollup();
    let want: BTreeMap<MsgId, BlockId> =
        [(fx.mid(0), r), (fx.mid(1), r), (fx.mid(2), r), (fx.mid(3), r)].into_iter().collect();
    assert_eq!(fx.covers(), want, "the rollup covers everything before the decomposition");

    let before_status = fx.status(a);
    let view = fx.view();
    let parts = vec![copy_part(&fx, a), copy_part(&fx, b)];
    let created = fx.committed(view, vec![Op::Decompose { block: fx.block_ref(r), parts }], fx.carry_all());
    assert_eq!(created.len(), 2, "one fresh copy per part");

    // Lean `partA R 0 pt0 = [0,1]`, `partA R 0 pt1 = [2,3]`: the messages are
    // rebound to the copies and the replaced block keeps nothing.
    let want: BTreeMap<MsgId, BlockId> = [
        (fx.mid(0), created[0]),
        (fx.mid(1), created[0]),
        (fx.mid(2), created[1]),
        (fx.mid(3), created[1]),
    ]
    .into_iter()
    .collect();
    assert_eq!(fx.covers(), want);

    // Lean: the replaced block's status records the parts that stand for it.
    match fx.status(r) {
        BlockStatus::Retired(Retirement::Decomposed { into }) => assert_eq!(into, created),
        other => panic!("expected Retired(Decomposed), got {other:?}"),
    }

    // Lean `provNew`/`partProv`: a copy inherits its member's provenance and
    // consumes nothing, so the member survives.
    assert_eq!(fx.transitive(created[0]), fx.transitive(a));
    assert!(fx.block(created[0]).children.is_empty(), "a copied part consumes nothing");
    assert_eq!(fx.block(created[0]).copied, vec![a], "the copy edge is durable");
    assert_eq!(fx.status(a), before_status, "copying does not retire the member");
}

#[test]
fn intersections_are_disjoint_while_provenances_overlap() {
    // `a` holds messages 0,1. `r1` consumes `a` and adds 2,3, so its provenance
    // is 0..3 — strictly containing `a`'s. `r2` consumes `r1` and covers message
    // 2 only, so the two copies have overlapping provenance while only one of
    // them inherits any of `r2`'s coverage (Lean `d3`).
    //
    // `DisjointA` on its own admits a part whose intersection is empty and merely
    // gives it nothing; the accepted decomposition relation does not. `Legal` and
    // `LegalF` both require every part to be claimed, so
    // `Acp.no_decomposes_of_uncovered` / `Acp.no_decomposesF_of_unclaimed` refuse
    // that plan in the model, matching the kernel's refusal to allocate a block no
    // disposition covers (`Defect::UncoveredBlock`). So the disjoint case is
    // executed as that refusal; the second half shows the overlap itself is
    // refused once both parts do inherit something.
    let mut fx = Fx::new(4);
    let a = fold_all(&mut fx, 0, 1, "first pair");
    let view = fx.view();
    let sources: Vec<MsgRef> = (2..=3).map(|i| fx.at(view, i)).collect();
    let d: Vec<Disposition> = (0..4).map(|i| Disposition::cover(fx.mid(i), 0)).collect();
    let r1 = fx.committed(
        view,
        vec![Op::Fold { sources, children: vec![a], summary: "everything".to_string(), tier: 2 }],
        d,
    )[0];
    let view = fx.view();
    let d: Vec<Disposition> = (0..4)
        .map(|i| {
            if i == 2 {
                Disposition::cover(fx.mid(i), 0)
            } else {
                Disposition::omit(fx.mid(i), OmitReason::PolicyBudget)
            }
        })
        .collect();
    let r2 = fx.committed(
        view,
        vec![Op::Fold { sources: Vec::new(), children: vec![r1], summary: "third message".to_string(), tier: 3 }],
        d,
    )[0];
    assert_eq!(fx.covers().get(&fx.mid(2)), Some(&r2), "r2 holds message 2 alone");

    let view = fx.view();
    let parts = vec![copy_part(&fx, a), copy_part(&fx, r1)];
    let before = fx.covers();
    let before_next = fx.next_block();
    let err = fx
        .submit(view, vec![Op::Decompose { block: fx.block_ref(r2), parts }], fx.carry_all())
        .expect_err("a part that inherits nothing is unreachable material");
    match fx.defect(err) {
        // Lean `partA r2 0 (copy a) = []`: the intersection is empty, so nothing
        // would ever cover the first copy. Lean permits it, the kernel does not.
        Defect::UncoveredBlock { index } => assert_eq!(index, 0),
        other => panic!("expected UncoveredBlock, got {other:?}"),
    }
    assert_eq!(fx.covers(), before, "a refused plan changes no coverage");
    assert_eq!(fx.next_block(), before_next, "a refused plan allocates nothing");

    // Second half: let the rollup cover 0 and 2, so both copies inherit
    // something (`partA r2 0 = [0]`, `partA r2 1 = [0, 2]`). The provenances
    // overlap and so do the intersections, which the kernel refuses (Lean
    // `DisjointA`). `r1` is retired by the first half, so rebuild the chain.
    let mut fx = Fx::new(4);
    let a = fold_all(&mut fx, 0, 1, "first pair");
    let view = fx.view();
    let sources: Vec<MsgRef> = (2..=3).map(|i| fx.at(view, i)).collect();
    let d: Vec<Disposition> = (0..4).map(|i| Disposition::cover(fx.mid(i), 0)).collect();
    let r1 = fx.committed(
        view,
        vec![Op::Fold { sources, children: vec![a], summary: "everything".to_string(), tier: 2 }],
        d,
    )[0];
    let view = fx.view();
    let d: Vec<Disposition> = (0..4)
        .map(|i| match i {
            0 | 2 => Disposition::cover(fx.mid(i), 0),
            _ => Disposition::omit(fx.mid(i), OmitReason::PolicyBudget),
        })
        .collect();
    let r2b = fx.committed(
        view,
        vec![Op::Fold { sources: Vec::new(), children: vec![r1], summary: "first and third".to_string(), tier: 3 }],
        d,
    )[0];
    assert_eq!(fx.covers().get(&fx.mid(0)), Some(&r2b));
    assert_eq!(fx.covers().get(&fx.mid(2)), Some(&r2b));

    let view = fx.view();
    let parts = vec![copy_part(&fx, a), copy_part(&fx, r1)];
    let err = fx
        .submit(view, vec![Op::Decompose { block: fx.block_ref(r2b), parts }], fx.carry_all())
        .expect_err("overlapping intersections are refused even when every part inherits");
    match fx.defect(err) {
        Defect::FrontierOverlap { msg, first, second } => {
            assert_eq!(msg, fx.mid(0));
            assert_eq!((first, second), (0, 1));
        }
        other => panic!("expected FrontierOverlap, got {other:?}"),
    }
}

#[test]
fn full_intersection_overlap_is_refused_even_when_a_disposition_withdraws_it() {
    // `a` holds 0,1; `r1` consumes `a` and adds 2,3; `r2` consumes `r1` and
    // covers everything. Copying `a` and copying `r1` both intersect `r2`'s
    // coverage, so the full intersections overlap and the plan must be refused
    // before any disposition is consulted (Lean `DisjointA`).
    let mut fx = Fx::new(4);
    let a = fold_all(&mut fx, 0, 1, "first pair");
    let view = fx.view();
    let sources: Vec<MsgRef> = (2..=3).map(|i| fx.at(view, i)).collect();
    let d: Vec<Disposition> = (0..4).map(|i| Disposition::cover(fx.mid(i), 0)).collect();
    let r1 = fx.committed(
        view,
        vec![Op::Fold { sources, children: vec![a], summary: "everything".to_string(), tier: 2 }],
        d,
    )[0];
    let view = fx.view();
    let d: Vec<Disposition> = (0..4).map(|i| Disposition::cover(fx.mid(i), 0)).collect();
    let r2 = fx.committed(
        view,
        vec![Op::Fold { sources: Vec::new(), children: vec![r1], summary: "still everything".to_string(), tier: 3 }],
        d,
    )[0];
    assert_eq!(fx.covers().get(&fx.mid(0)), Some(&r2));
    let before = fx.covers();
    let before_next = fx.next_block();

    let view = fx.view();
    let parts = vec![copy_part(&fx, a), copy_part(&fx, r1)];
    let err = fx
        .submit(view, vec![Op::Decompose { block: fx.block_ref(r2), parts }], withdraw(&fx, 0))
        .expect_err("overlap refused even though the disposition withdraws message 0");
    match fx.defect(err) {
        Defect::FrontierOverlap { msg, first, second } => {
            assert_eq!(msg, fx.mid(0));
            assert_eq!((first, second), (0, 1));
        }
        other => panic!("expected FrontierOverlap, got {other:?}"),
    }
    // Lean "nothing is allocated on refusal".
    assert_eq!(fx.covers(), before);
    assert_eq!(fx.next_block(), before_next);
}

// ---------------------------------------------------------------------------
// D4 — dispositions may withdraw or change retention, never invent coverage
// ---------------------------------------------------------------------------

#[test]
fn a_withdrawing_disposition_removes_the_redistributed_cover() {
    let (mut fx, r, a, b) = rollup();
    let view = fx.view();
    let parts = vec![copy_part(&fx, a), copy_part(&fx, b)];
    let created = fx.committed(view, vec![Op::Decompose { block: fx.block_ref(r), parts }], withdraw(&fx, 0));

    // Lean `d1wd`: the withdrawn message loses its cover and renders nowhere.
    assert_eq!(fx.covers().get(&fx.mid(0)), None, "coverage withdrawn");
    assert_eq!(fx.covers().get(&fx.mid(1)), Some(&created[0]));
    let (msgs, sums) = fx.rendered();
    assert!(!msgs.contains(&fx.mid(0)), "an omitted message is not rendered verbatim");
    assert!(sums.iter().all(|(_, covers, _)| !covers.contains(&fx.mid(0))), "no summary covers it");
    assert_eq!(sums.len(), 2, "the other part still renders its summary");
}

#[test]
fn a_disposition_may_not_move_or_invent_frontier_coverage() {
    // (a) Move: message 0 is redistributed to part 0, so naming part 1 is refused.
    let (mut fx, r, a, b) = rollup();
    let view = fx.view();
    let parts = vec![copy_part(&fx, a), copy_part(&fx, b)];
    let d: Vec<Disposition> = (0..fx.h.items().len())
        .map(|i| {
            if i == 0 {
                Disposition::cover(fx.mid(i), 1)
            } else {
                Disposition::carry(fx.mid(i))
            }
        })
        .collect();
    let err = fx
        .submit(view, vec![Op::Decompose { block: fx.block_ref(r), parts }], d)
        .expect_err("misdirected cover refused");
    match fx.defect(err) {
        Defect::FrontierCoverInvented { msg, index } => {
            assert_eq!((msg, index), (fx.mid(0), 1));
        }
        other => panic!("expected FrontierCoverInvented, got {other:?}"),
    }

    // (b) Mint: the rollup holds messages 0 and 1 only; claiming part 0 for
    // message 2 names coverage the replaced block never had (Lean `dx`, and the
    // kernel's second `FrontierCoverInvented` arm).
    let mut fx = Fx::new(4);
    let a = fold_all(&mut fx, 0, 1, "first pair");
    let b = fold_all(&mut fx, 2, 3, "second pair");
    // The replaced block must genuinely cover 0 and 1 only. Carrying messages 2
    // and 3 through the consumption edge would remap their cover onto `r`, so the
    // parent withdraws them instead.
    let view = fx.view();
    let d: Vec<Disposition> = (0..4)
        .map(|i| {
            if i <= 1 {
                Disposition::cover(fx.mid(i), 0)
            } else {
                Disposition::omit(fx.mid(i), OmitReason::PolicyBudget)
            }
        })
        .collect();
    let r = fx.committed(
        view,
        vec![Op::Fold { sources: Vec::new(), children: vec![a, b], summary: "first pair only".to_string(), tier: 2 }],
        d,
    )[0];
    assert_eq!(fx.covers().get(&fx.mid(2)), None, "the rollup does not cover message 3");
    let view = fx.view();
    let parts = vec![copy_part(&fx, a), copy_part(&fx, b)];
    let d: Vec<Disposition> = (0..fx.h.items().len())
        .map(|i| {
            if i == 2 {
                Disposition::cover(fx.mid(i), 0)
            } else {
                Disposition::carry(fx.mid(i))
            }
        })
        .collect();
    let err = fx
        .submit(view, vec![Op::Decompose { block: fx.block_ref(r), parts }], d)
        .expect_err("minted cover refused");
    match fx.defect(err) {
        Defect::FrontierCoverInvented { msg, index } => assert_eq!((msg, index), (fx.mid(2), 0)),
        other => panic!("expected FrontierCoverInvented, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// D5 — an empty frontier is accounting-equivalent to Unfold
// ---------------------------------------------------------------------------

#[test]
fn empty_frontier_matches_unfold() {
    let (mut fx, r, _, _) = rollup();
    let mut twin = Fx::new(4);
    let a = fold_all(&mut twin, 0, 1, "first pair");
    let b = fold_all(&mut twin, 2, 3, "second pair");
    let r2 = fold_rollup(&mut twin, vec![a, b], &[], &[0, 1, 2, 3], "both pairs");

    let view = fx.view();
    let before = fx.next_block();
    let created = fx.committed(view, vec![Op::Decompose { block: fx.block_ref(r), parts: Vec::new() }], fx.carry_all());
    assert!(created.is_empty(), "no block is allocated for an empty frontier");
    assert_eq!(fx.next_block(), before, "cost: zero allocation");

    let view = twin.view();
    twin.committed(view, vec![Op::Unfold { block: twin.block_ref(r2) }], twin.carry_all());

    // Lean `decompose_empty_eq_unfold`: same accounting, same projection.
    assert_eq!(fx.covers(), twin.covers());
    let (m1, mut s1) = fx.rendered();
    let (m2, mut s2) = twin.rendered();
    s1.sort();
    s2.sort();
    assert_eq!(m1, m2, "same verbatim slots");
    assert_eq!(s1, s2, "same summary slots");
    // The retirement reason is the one thing the two paths record differently:
    // the kernel plans an empty frontier as `BlockAction::Unfold(target)`, so the
    // replaced block records `Unfolded` rather than `Decomposed { into: [] }`.
    // Lean's `decompose_empty_eq_unfold` states exactly this equivalence.
    assert_eq!(fx.status(r), BlockStatus::Retired(Retirement::Unfolded));
    assert_eq!(twin.status(r2), BlockStatus::Retired(Retirement::Unfolded));
}

// ---------------------------------------------------------------------------
// D6 — identity, multi-generation copies, exclusion closure
// ---------------------------------------------------------------------------

#[test]
fn copy_edges_stack_and_exclusion_closes_over_them() {
    let (mut fx, r, a, b) = rollup();
    let view = fx.view();
    let parts = vec![copy_part(&fx, a), copy_part(&fx, b)];
    let gen1 = fx.committed(view, vec![Op::Decompose { block: fx.block_ref(r), parts }], fx.carry_all());

    let before_status = fx.status(a);
    // Second generation: split the first copy, copying the same member again.
    let view = fx.view();
    let parts = vec![copy_part(&fx, a)];
    let gen2 = fx.committed(view, vec![Op::Decompose { block: fx.block_ref(gen1[0]), parts }], fx.carry_all());
    assert_eq!(fx.covers().get(&fx.mid(0)), Some(&gen2[0]));
    assert_eq!(fx.block(gen2[0]).copied, vec![a], "the second generation still names the member");
    assert_eq!(fx.status(a), before_status, "the member is never consumed by copying");
    assert_eq!(fx.transitive(gen2[0]), fx.transitive(a), "provenance is inherited, not recomputed");

    // Exclusion closes over copy edges. A live block still holds message 2 in its
    // transitive provenance (the copies inherit it), so a bare exclusion is
    // refused; the refusal names the copy, not the consumed original.
    let target = fx.mid(2);
    let view = fx.view();
    let d: Vec<Disposition> = (0..fx.h.items().len())
        .map(|i| {
            if i == 2 {
                Disposition::omit(fx.mid(i), OmitReason::PolicyBudget)
            } else {
                Disposition::carry(fx.mid(i))
            }
        })
        .collect();
    let err = fx
        .submit(view, vec![Op::Exclude { message: fx.at(view, 2) }], d)
        .expect_err("a live copy still declares the message in its provenance");
    match err {
        HostError::Rejected(Fault::Projection(ProjectionError::ExcludedProvenance { block, msg })) => {
            assert_eq!(msg, target);
            assert!(
                block == gen1[1] || block == gen2[0],
                "the holder is a copy block, got {block:?}"
            );
        }
        other => panic!("expected ExcludedProvenance, got {other:?}"),
    }

    // Once the holding copy is retired in the same proposal, the exclusion is
    // accepted and the message leaves the projection entirely.
    let view = fx.view();
    let d: Vec<Disposition> = (0..fx.h.items().len())
        .map(|i| {
            if i == 2 {
                Disposition::omit(fx.mid(i), OmitReason::PolicyBudget)
            } else {
                Disposition::carry(fx.mid(i))
            }
        })
        .collect();
    fx.committed(
        view,
        vec![Op::Unfold { block: fx.block_ref(gen1[1]) }, Op::Exclude { message: fx.at(view, 2) }],
        d,
    );

    let (msgs, sums) = fx.rendered();
    assert!(!msgs.contains(&target), "an excluded message is not rendered verbatim");
    assert!(sums.iter().all(|(_, covers, _)| !covers.contains(&target)), "no summary may cover it");
}

// ---------------------------------------------------------------------------
// D6b — reconciliation closes over copy edges
//
// NOTE ON STATUS: this probe is the execution-linked counterpart of
// `AcpFormal/Reconcile.lean`. The Lean model abstracts a rewrite as a set of
// changed message ids (`Chg`) and proves the invalidation closure over the
// `sources`, `children`, `consume` and `copy_of` edges. That closure is stated
// for chains of any length (`invalid_copy_chain`, `reconciled_copy_drop_chain`,
// with the equivalence under pure active copies). **This probe measures a single
// copy edge** — one member copied once, then invalidated — so it is the length-1
// instance, not a two-edge chain and not the arbitrary-length statement. The
// length-3 case has a Lean witness (`AcpFormal/CalibrationReconcile.lean`,
// `cc3`); the executable counterpart of a **chain** is the kernel's own suite
// (`tests/frontier.rs::a_chain_of_copies_drops_with_the_material_at_its_root`),
// which reconciles two copy edges across three generations and is not run here.
//
// SUPERSEDED, kept as history: when this test was written the model had no
// `Retired(Decomposed { into })` edge and no group-shape rule, so those were
// listed as outside it. They are now modelled — `Status.decomposed (into :
// List Nat)` with `Invalid.decomposed`, and `Invalid.groupShape` — and the
// decomposed edge has its own probe (`reconciliation_follows_the_decomposed_edge`,
// D19). What remains outside the model here is the epoch: `Chg` is a message-id
// set, not a snapshot pair, so this test still measures a fact the model states
// only abstractly: that the same closure holds under a real epoch rewrite, for
// the kernel's own projection and cover maps. The correspondence is asserted,
// not derived; REPORT.md records it as such.
// ---------------------------------------------------------------------------

#[test]
fn reconciliation_closes_over_copy_edges() {
    // Two independent consume chains, so that one can drop and the other survive
    // under the same rewrite.
    let mut fx = Fx::new(4);
    let a = fold_all(&mut fx, 0, 1, "first pair");
    let b = fold_all(&mut fx, 2, 3, "second pair");
    let r1 = fold_rollup(&mut fx, vec![a], &[], &[0, 1], "first pair");
    let r2 = fold_rollup(&mut fx, vec![b], &[], &[2, 3], "second pair");

    let view = fx.view();
    let parts = vec![copy_part(&fx, a)];
    let c1 = fx.committed(view, vec![Op::Decompose { block: fx.block_ref(r1), parts }], fx.carry_all());
    let view = fx.view();
    let parts = vec![copy_part(&fx, b)];
    let c2 = fx.committed(view, vec![Op::Decompose { block: fx.block_ref(r2), parts }], fx.carry_all());

    // Rewrite message 0, which lies inside the first chain's provenance only.
    fx.rewrite(0, "message one, rewritten");
    let (outcome, _) = fx.host.reconcile().expect("reconciliation runs");

    let (kept, invalidated) = match outcome {
        Reconciliation::Reconciled { kept, invalidated, .. } => (kept, invalidated),
        other => panic!("expected a reconciliation, got {other:?}"),
    };
    assert!(
        invalidated.contains(&c1[0]),
        "the copy of a rewritten member goes with it: its provenance is not what it declared"
    );
    assert!(
        !invalidated.contains(&c2[0]),
        "a copy whose provenance the rewrite did not touch is kept"
    );
    assert!(kept.contains(&c2[0]));
    assert!(kept.contains(&b), "the untouched consume chain stays whole");
}

// ---------------------------------------------------------------------------
// D7 — cost, in the shape the model can state
// ---------------------------------------------------------------------------

#[test]
fn cost_is_one_commit_and_one_block_per_part() {
    let (mut fx, r, a, b) = rollup();
    let before_blocks = fx.blocks_len();
    let before_next = fx.next_block();
    let before_covers = fx.covers();

    // A duplicated member is refused outright (Lean permits it when the
    // intersections stay empty; the kernel's `DuplicateCopy` is stricter).
    let view = fx.view();
    let dup = vec![copy_part(&fx, a), copy_part(&fx, b), copy_part(&fx, a)];
    let err = fx
        .submit(view, vec![Op::Decompose { block: fx.block_ref(r), parts: dup }], fx.carry_all())
        .expect_err("duplicated member refused");
    assert!(matches!(fx.defect(err), Defect::DuplicateCopy { .. }));
    assert_eq!(fx.blocks_len(), before_blocks, "a refused plan allocates nothing");
    assert_eq!(fx.next_block(), before_next);

    let view = fx.view();
    let parts = vec![copy_part(&fx, a), copy_part(&fx, b)];
    let created = fx.committed(view, vec![Op::Decompose { block: fx.block_ref(r), parts }], fx.carry_all());
    assert_eq!(created.len(), 2);
    assert_eq!(fx.blocks_len(), before_blocks + 2, "no hidden allocation");
    assert_eq!(fx.next_block(), BlockId(before_next.0 + 2), "ids are dense");
    // The parts carry no sources of their own: redistribution cost is per message
    // covered, not per part.
    assert!(fx.block(created[0]).sources.is_empty());

    // Cost in the only shape the model can state: exactly the messages in
    // covers(R) ∩ ⋃ provenance(parts) change cover, one write each, and no other
    // message is touched. (The Lean side states this as `decompose_cover_cases`
    // plus `decompose_next`; it does not model wall-clock cost.)
    let after_covers = fx.covers();
    let changed: Vec<MsgId> = before_covers
        .keys()
        .chain(after_covers.keys())
        .copied()
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .filter(|m| before_covers.get(m) != after_covers.get(m))
        .collect();
    let mut want = vec![fx.mid(0), fx.mid(1), fx.mid(2), fx.mid(3)];
    want.sort();
    let mut got = changed.clone();
    got.sort();
    assert_eq!(got, want, "redistribution rewrites exactly the covered messages");
}

// ---------------------------------------------------------------------------
// D8 — exclusion still closes over copies when the holder is unfolded later
// ---------------------------------------------------------------------------
//
// `copy_edges_stack_and_exclusion_closes_over_them` retires the holder in the
// same proposal as the exclusion. The invariant has to hold across separate
// proposals too: no live block may declare the message. Here the copy is
// unfolded in one commit and the message excluded in the next. The Lean
// counterpart is the same `Invalid` closure: once the holder is out of the live
// set the provenance edge is gone, so the exclusion obligation is satisfiable
// afterwards and was not satisfiable before.
#[test]
fn exclusion_after_a_later_unfold_still_closes_over_copies() {
    let (mut fx, r, a, b) = rollup();
    let view = fx.view();
    let parts = vec![copy_part(&fx, a), copy_part(&fx, b)];
    let gen1 = fx.committed(view, vec![Op::Decompose { block: fx.block_ref(r), parts }], fx.carry_all());

    let target = fx.mid(2);
    let omitted = |fx: &Fx| -> Vec<Disposition> {
        (0..fx.h.items().len())
            .map(|i| {
                if fx.mid(i) == target {
                    Disposition::omit(target, OmitReason::PolicyBudget)
                } else {
                    Disposition::carry(fx.mid(i))
                }
            })
            .collect()
    };

    // While the copy of `b` is live the exclusion is refused, naming that copy.
    let view = fx.view();
    let err = fx
        .submit(view, vec![Op::Exclude { message: fx.at(view, 2) }], omitted(&fx))
        .expect_err("a live copy still declares the message");
    match err {
        HostError::Rejected(Fault::Projection(ProjectionError::ExcludedProvenance { block, msg })) => {
            assert_eq!(msg, target);
            assert_eq!(block, gen1[1], "the refusal names the copy that declares it");
        }
        other => panic!("expected ExcludedProvenance, got {other:?}"),
    }

    // Retire the holder on its own, then exclude: the second commit must be
    // accepted because no live block declares the message any more.
    let view = fx.view();
    fx.committed(view, vec![Op::Unfold { block: fx.block_ref(gen1[1]) }], fx.carry_all());
    let view = fx.view();
    fx.committed(view, vec![Op::Exclude { message: fx.at(view, 2) }], omitted(&fx));

    let (verbatim, summaries) = fx.rendered();
    assert!(!verbatim.contains(&target), "the excluded message does not render verbatim");
    assert!(
        summaries.iter().all(|(_, covers, _)| !covers.contains(&target)),
        "no surviving summary covers the excluded message"
    );
}

// ---------------------------------------------------------------------------
// D9 — automatic redistribution is exactly the explicitly stated redistribution
// ---------------------------------------------------------------------------
//
// `Plan::redistribute` is `pub(crate)`, so an integration test cannot read the
// default map; it can compare its effect. The same rollup is decomposed twice:
// once with `carry_all()` (no disposition names a part at all) and once with
// every covered message explicitly handed to the part the model's `owner`
// selects. The resulting cover maps must agree, which is the kernel-side
// counterpart of `decomposeP` (default) and `decomposeWithdrawP` with agreeing
// dispositions producing the same state.
#[test]
fn automatic_redistribution_matches_explicit_redistribution() {
    let (mut fx, r, a, b) = rollup();
    let view = fx.view();
    let parts = vec![copy_part(&fx, a), copy_part(&fx, b)];
    let created = fx.committed(view, vec![Op::Decompose { block: fx.block_ref(r), parts }], fx.carry_all());
    let automatic = fx.covers();

    let (mut fx2, r2, c, d) = rollup();
    let view2 = fx2.view();
    let parts2 = vec![copy_part(&fx2, c), copy_part(&fx2, d)];
    let stated: Vec<Disposition> = (0..fx2.h.items().len())
        .map(|i| match i {
            0 | 1 => Disposition::cover(fx2.mid(i), 0),
            2 | 3 => Disposition::cover(fx2.mid(i), 1),
            _ => Disposition::carry(fx2.mid(i)),
        })
        .collect();
    let created2 = fx2.committed(view2, vec![Op::Decompose { block: fx2.block_ref(r2), parts: parts2 }], stated);
    let explicit = fx2.covers();

    assert_eq!(created, created2, "both fixtures allocate the same ids");
    assert_eq!(
        automatic, explicit,
        "the default redistribution is exactly the one the model's `owner` states"
    );
    assert_eq!(automatic.get(&fx.mid(0)), Some(&created[0]));
    assert_eq!(automatic.get(&fx.mid(3)), Some(&created[1]));

    // The translation is not only about covers: a carried plan and the explicit plan the model
    // writes (`Acp.carryAsDefault`, proved equal to `decomposeP`'s dispositions by
    // `Acp.decomposeP_disp_eq`) must also agree on retention and on the projection.
    assert_eq!(
        fx.retained(),
        fx2.retained(),
        "retention agrees between the carried and the explicit plan"
    );
    assert_eq!(
        fx.rendered(),
        fx2.rendered(),
        "the projection agrees, so the two encodings are observationally equal"
    );
}

// ---------------------------------------------------------------------------
// D9. The three remaining copy guards
// ---------------------------------------------------------------------------

/// `SelfCopy`, `CopyOutsideFrontier` and `CopyWithSources` are the guards that
/// `AcpFormal/Validation.lean` states as preconditions (`LegalPart`) rather than
/// as theorems: the model accepts such parts, the kernel refuses them. This test
/// measures the refusals, so the guard table in REPORT.md rests on executed
/// evidence for those arms too, not only on reading `resolve_part`.
#[test]
fn copy_guards_refuse_self_outside_frontier_and_extra_sources() {
    // Three sibling folds; `r` rolls up only the first two, so `c` stays live and
    // outside `r`'s frontier.
    let mut fx = Fx::new(6);
    let a = fold_all(&mut fx, 0, 1, "first pair");
    let b = fold_all(&mut fx, 2, 3, "second pair");
    let c = fold_all(&mut fx, 4, 5, "third pair");
    let r = fold_rollup(&mut fx, vec![a, b], &[], &[0, 1, 2, 3], "both pairs");
    let before_blocks = fx.blocks_len();
    let before_next = fx.next_block();

    // A part may not copy the block it replaces.
    let view = fx.view();
    let self_parts = vec![copy_part(&fx, r)];
    let err = fx
        .submit(
            view,
            vec![Op::Decompose {
                block: fx.block_ref(r),
                parts: self_parts,
            }],
            fx.carry_all(),
        )
        .expect_err("a self-copy is refused");
    assert!(
        matches!(fx.defect(err), Defect::SelfCopy { block, .. } if block == r),
        "the kernel refuses a part that copies the decomposed block"
    );

    // A live block outside the decomposed block's frontier is not a member.
    let view = fx.view();
    let outside_parts = vec![copy_part(&fx, c)];
    let err = fx
        .submit(
            view,
            vec![Op::Decompose {
                block: fx.block_ref(r),
                parts: outside_parts,
            }],
            fx.carry_all(),
        )
        .expect_err("a copy outside the frontier is refused");
    assert!(
        matches!(fx.defect(err), Defect::CopyOutsideFrontier { .. }),
        "the kernel requires the copied block to be a frontier member"
    );

    // A copy part may not also declare sources of its own.
    let view = fx.view();
    let widened = vec![FrontierPart {
        sources: vec![fx.at(view, 0)],
        children: Vec::new(),
        copy_of: Some(a),
        summary: fx.block(a).summary.clone(),
        tier: fx.block(a).tier,
    }];
    let err = fx
        .submit(
            view,
            vec![Op::Decompose {
                block: fx.block_ref(r),
                parts: widened,
            }],
            fx.carry_all(),
        )
        .expect_err("a copy part may not carry sources");
    assert!(
        matches!(fx.defect(err), Defect::CopyWithSources { .. }),
        "the kernel refuses a copy part that declares sources of its own"
    );

    // Every refusal happened before ids were allocated.
    assert_eq!(fx.blocks_len(), before_blocks);
    assert_eq!(fx.next_block(), before_next);
}

/// A copy reuses the copied block's summary; re-summarising is refused.
///
/// A copy stands for the block it copies, so a caller-supplied text would let the
/// copy and its provenance describe the same material differently while both
/// stayed committed. The kernel therefore requires the copy part's summary to
/// equal the member's, and this test pins both sides of that rule on one plan
/// shape: the mismatched text is refused with `Defect::CopySummaryDiffers` and
/// allocates nothing, the member's own text commits.
#[test]
fn a_copy_that_resummarises_its_member_is_refused() {
    let mut fx = Fx::new(6);
    let a = fold_all(&mut fx, 0, 1, "first pair");
    let b = fold_all(&mut fx, 2, 3, "second pair");
    let r = fold_rollup(&mut fx, vec![a, b], &[], &[0, 1, 2, 3], "both pairs");

    let view = fx.view();
    let before_blocks = fx.blocks_len();
    let before_next = fx.next_block();

    // (1) Same provenance, invented text: refused before any id is allocated.
    let invented = vec![FrontierPart {
        sources: Vec::new(),
        children: Vec::new(),
        copy_of: Some(a),
        summary: "the first pair, re-summarised".to_string(),
        tier: fx.block(a).tier,
    }];
    let err = fx
        .submit(
            view,
            vec![Op::Decompose { block: fx.block_ref(r), parts: invented }],
            fx.carry_all(),
        )
        .expect_err("a copy part may not choose its own summary");
    match fx.defect(err) {
        Defect::CopySummaryDiffers { part, block, .. } => {
            assert_eq!(part, 0, "the defect names the offending part");
            assert_eq!(block, a, "the defect names the member whose text must be reused");
        }
        other => panic!("expected CopySummaryDiffers, got {other:?}"),
    }
    assert_eq!(fx.blocks_len(), before_blocks, "a refusal allocates no block");
    assert_eq!(fx.next_block(), before_next, "a refusal allocates no id");

    // (2) The member's own text is the one the copy carries.
    let reused = vec![copy_part(&fx, a), copy_part(&fx, b)];
    let created = fx.committed(
        view,
        vec![Op::Decompose { block: fx.block_ref(r), parts: reused }],
        fx.carry_all(),
    );
    assert_eq!(created.len(), 2, "the reuse plan commits both parts");
    assert_eq!(
        fx.block(created[0]).summary,
        fx.block(a).summary,
        "the copy carries the copied block's summary verbatim"
    );
    assert_eq!(
        fx.block(created[0]).copied,
        vec![a],
        "and keeps the copy edge that the summary stands for"
    );
}

/// The nonempty requirement, measured on both sides of the same plan shape.
///
/// Lean: `Acp.no_decomposes_of_uncovered` says a part with an empty intersection
/// (`A = covers(block) ∩ provenance(part) = []`) leaves the plan without any legal successor,
/// and `Acp.decomposes_of_legal` says a plan whose parts all take something over has one. The
/// kernel is asked for the same two plans here: the first is refused with
/// `Defect::UncoveredBlock` and allocates nothing, the second commits.
#[test]
fn empty_intersection_is_refused_and_nonempty_is_accepted() {
    let mut fx = Fx::new(6);
    let a = fold_all(&mut fx, 0, 1, "first pair");
    let b = fold_all(&mut fx, 2, 3, "second pair");
    let r = fold_rollup(&mut fx, vec![a, b], &[], &[0, 1, 2, 3], "both pairs");

    let view = fx.view();
    let before_blocks = fx.blocks_len();
    let before_next = fx.next_block();

    // (1) Message 4 is covered by no block, so the part's intersection with `covers(r)` is empty.
    let empty = vec![FrontierPart {
        sources: vec![fx.at(view, 4)],
        children: Vec::new(),
        copy_of: None,
        summary: "takes nothing".to_string(),
        tier: fx.block(r).tier,
    }];
    let err = fx
        .submit(
            view,
            vec![Op::Decompose { block: fx.block_ref(r), parts: empty }],
            fx.carry_all(),
        )
        .expect_err("a part with an empty intersection is refused");
    match fx.defect(err) {
        Defect::UncoveredBlock { index } => assert_eq!(index, 0),
        other => panic!("expected UncoveredBlock, got {other:?}"),
    }
    assert_eq!(fx.blocks_len(), before_blocks, "a refusal allocates no block");
    assert_eq!(fx.next_block(), before_next, "a refusal allocates no id");

    // (2) The same shape with a nonempty intersection commits.
    let nonempty = vec![FrontierPart {
        sources: vec![fx.at(view, 0)],
        children: Vec::new(),
        copy_of: None,
        summary: "takes message one".to_string(),
        tier: fx.block(r).tier,
    }];
    let created = fx.committed(
        view,
        vec![Op::Decompose { block: fx.block_ref(r), parts: nonempty }],
        fx.carry_all(),
    );
    assert_eq!(created.len(), 1);
    assert_eq!(
        fx.covers().get(&fx.mid(0)),
        Some(&created[0]),
        "the message r covered moves to the part that took it over"
    );
    match fx.status(r) {
        BlockStatus::Retired(Retirement::Decomposed { into }) => assert_eq!(into, created),
        other => panic!("expected a decomposition, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// D13 — a copy of a frontier member *that has children* inherits the member's
// transitive provenance.
//
// `Acp.partProv` reads `S.prov`, which for a block with children is the block's own sources plus
// the provenance of each consumed child; the kernel's `pending_coverage` reaches the same set
// through `transitive_sources`. D9 shows the frontier guard refusing a member that is outside
// the frontier; this measures the accepted path for a member that is inside it and is not a
// leaf, so the copy must inherit grandchildren too without consuming them.
// ---------------------------------------------------------------------------

#[test]
fn copy_of_a_member_with_children_inherits_transitive_provenance() {
    let mut fx = Fx::new(4);
    let view = fx.view();
    let left = fold_all(&mut fx, 0, 1, "left half");
    let right = fold_all(&mut fx, 2, 3, "right half");
    let inner = fx.committed(
        view,
        vec![Op::Fold {
            sources: Vec::new(),
            children: vec![left, right],
            summary: "both halves".to_string(),
            tier: 2,
        }],
        fx.carry_all(),
    )[0];
    let inner_sources = fx.transitive(inner);
    assert_eq!(inner_sources.len(), 4, "the inner rollup carries all four messages");
    for i in 0..4 {
        assert!(
            inner_sources.contains(&fx.mid(i)),
            "the inner rollup's provenance includes message {i}"
        );
    }

    let view = fx.view();
    let outer = fx.committed(
        view,
        vec![Op::Fold {
            sources: Vec::new(),
            children: vec![inner],
            summary: "the whole rollup".to_string(),
            tier: 3,
        }],
        fx.carry_all(),
    )[0];

    let view = fx.view();
    let parts = vec![copy_part(&fx, inner)];
    let created = fx.committed(view, vec![Op::Decompose { block: fx.block_ref(outer), parts }], fx.carry_all());
    assert_eq!(created.len(), 1);
    assert_eq!(
        fx.transitive(created[0]),
        fx.transitive(inner),
        "the copy inherits the member's transitive provenance, grandchildren included"
    );
    assert!(
        fx.block(created[0]).children.is_empty(),
        "a copy names a `copied` edge and consumes nothing, so the children are not re-consumed"
    );
    assert_eq!(fx.block(created[0]).copied, vec![inner]);
    assert!(fx.block(created[0]).sources.is_empty());
    let expected: BTreeMap<MsgId, BlockId> = (0..4).map(|i| (fx.mid(i), created[0])).collect();
    assert_eq!(
        fx.covers(),
        expected,
        "the copy takes over exactly the coverage the replaced block held"
    );
    assert!(
        matches!(fx.status(outer), BlockStatus::Retired(Retirement::Decomposed { ref into }) if into == &created),
        "the replaced block names its part"
    );
}

/// D14: overlapping provenance is legal when the overlap lies *outside* the replaced block's
/// current coverage.
///
/// Messages 0, 1, 2 exist. Member `a` covers 0 with provenance `{0, 2}`; member `b` covers 1
/// with provenance `{1, 2}`; the replaced block `r` consumes both and covers `{0, 1}` only.
/// The intersections are `{0}` and `{1}` — nonempty, disjoint — although `partProv(a)` and
/// `partProv(b)` share message 2, which `r` never covered.
///
/// Lean counterpart: `Acp.ValidationExamples` section "Overlap outside the replaced block's
/// coverage is legal" (`Legal sO 2 [o0, o1]`, `Decomposes sO 2 [o0, o1] …`).
#[test]
fn overlapping_provenance_outside_coverage_is_accepted() {
    let mut fx = Fx::new(3);
    let view = fx.view();
    let leaf = |fx: &Fx, covered: usize, shared: usize| -> Vec<Disposition> {
        (0..fx.h.items().len())
            .map(|i| {
                if i == covered {
                    Disposition::cover(fx.mid(i), 0)
                } else if i == shared {
                    Disposition::omit(fx.mid(i), OmitReason::PolicyBudget)
                } else {
                    Disposition::carry(fx.mid(i))
                }
            })
            .collect()
    };
    let a = fx.committed(
        view,
        vec![Op::Fold {
            sources: vec![fx.at(view, 0), fx.at(view, 2)],
            children: Vec::new(),
            summary: "first and shared".to_string(),
            tier: 1,
        }],
        leaf(&fx, 0, 2),
    )[0];
    let b = fx.committed(
        view,
        vec![Op::Fold {
            sources: vec![fx.at(view, 1), fx.at(view, 2)],
            children: Vec::new(),
            summary: "second and shared".to_string(),
            tier: 1,
        }],
        leaf(&fx, 1, 2),
    )[0];
    let parent_disp: Vec<Disposition> = (0..fx.h.items().len())
        .map(|i| match i {
            0 | 1 => Disposition::cover(fx.mid(i), 0),
            _ => Disposition::omit(fx.mid(i), OmitReason::PolicyBudget),
        })
        .collect();
    let r = fx.committed(
        view,
        vec![Op::Fold {
            sources: Vec::new(),
            children: vec![a, b],
            summary: "both pairs, first two only".to_string(),
            tier: 2,
        }],
        parent_disp,
    )[0];
    assert_eq!(
        fx.covers().get(&fx.mid(2)),
        None,
        "the replaced block never covered the shared message"
    );
    assert!(
        fx.transitive(a).contains(&fx.mid(2)) && fx.transitive(b).contains(&fx.mid(2)),
        "both provenances contain the shared message"
    );

    let parts = vec![
        copy_part(&fx, a),
        copy_part(&fx, b),
    ];
    let created = fx.committed(view, vec![Op::Decompose { block: fx.block_ref(r), parts }], fx.carry_all());
    assert_eq!(created.len(), 2, "one part per member");
    assert_eq!(
        fx.covers().get(&fx.mid(0)),
        Some(&created[0]),
        "the first member takes the first covered message"
    );
    assert_eq!(
        fx.covers().get(&fx.mid(1)),
        Some(&created[1]),
        "the second member takes the second covered message"
    );
    assert_eq!(
        fx.covers().get(&fx.mid(2)),
        None,
        "the shared message is in both provenances and in neither intersection"
    );
    assert_eq!(fx.block(created[0]).copied, vec![a]);
    assert_eq!(fx.block(created[1]).copied, vec![b]);
    assert!(
        matches!(fx.status(r), BlockStatus::Retired(Retirement::Decomposed { ref into }) if into == &created),
        "the replaced block names both parts"
    );
}

/// D15: the same provenances are refused when the shared message *is* in the replaced block's
/// coverage — the intersections then overlap at it. This is the negative twin of D14 and the
/// kernel side of `Acp.disjoint_home_unique`.
#[test]
fn overlap_inside_coverage_is_refused() {
    let mut fx = Fx::new(3);
    let view = fx.view();
    let leaf = |fx: &Fx, covered: usize| -> Vec<Disposition> {
        (0..fx.h.items().len())
            .map(|i| {
                if i == covered {
                    Disposition::cover(fx.mid(i), 0)
                } else if i == 2 {
                    Disposition::omit(fx.mid(i), OmitReason::PolicyBudget)
                } else {
                    Disposition::carry(fx.mid(i))
                }
            })
            .collect()
    };
    let a = fx.committed(
        view,
        vec![Op::Fold {
            sources: vec![fx.at(view, 0), fx.at(view, 2)],
            children: Vec::new(),
            summary: "first and shared".to_string(),
            tier: 1,
        }],
        leaf(&fx, 0),
    )[0];
    let b = fx.committed(
        view,
        vec![Op::Fold {
            sources: vec![fx.at(view, 1), fx.at(view, 2)],
            children: Vec::new(),
            summary: "second and shared".to_string(),
            tier: 1,
        }],
        leaf(&fx, 1),
    )[0];
    let all_three: Vec<Disposition> = (0..fx.h.items().len())
        .map(|i| Disposition::cover(fx.mid(i), 0))
        .collect();
    let r = fx.committed(
        view,
        vec![Op::Fold {
            sources: Vec::new(),
            children: vec![a, b],
            summary: "both pairs and the shared message".to_string(),
            tier: 2,
        }],
        all_three,
    )[0];
    assert_eq!(fx.covers().get(&fx.mid(2)), Some(&r));

    let before_blocks = fx.blocks_len();
    let parts = vec![
        copy_part(&fx, a),
        copy_part(&fx, b),
    ];
    let err = fx
        .submit(view, vec![Op::Decompose { block: fx.block_ref(r), parts }], fx.carry_all())
        .expect_err("both intersections contain the shared message");
    assert!(
        matches!(fx.defect(err), Defect::FrontierOverlap { msg, .. } if msg == fx.mid(2)),
        "the overlap is reported at the shared message"
    );
    assert_eq!(fx.blocks_len(), before_blocks, "a refused plan allocates nothing");
}

// D16 — the kernel's `UncoveredBlock` is not "empty intersection", it is "nothing claims the
// part". A part that consumes a live child is claimed by the carried messages whose current
// cover is that child (`claim`, src/kernel.rs:1855-1910), so such a part may take over nothing
// from the redistribution and still be accepted.
//
// Lean counterpart: the *delimitation* only. `Acp.LegalPart` requires `children = []`, so
// `Acp.no_decomposes_of_uncovered` speaks about the modelled family and says nothing about this
// plan. The kernel's extra acceptance is measured here, not proved.
#[test]
fn child_consuming_part_may_take_nothing_from_redistribution() {
    let mut fx = Fx::new(4);
    let c = fold_all(&mut fx, 0, 1, "first pair");
    let r = fold_all(&mut fx, 2, 3, "second pair");
    let view = fx.view();

    // The part inherits only the child's provenance `{0, 1}`, and the replaced block covers
    // `{2, 3}`: the redistributed intersection is empty.
    let parts = vec![FrontierPart {
        sources: Vec::new(),
        children: vec![c],
        copy_of: None,
        summary: "takes the first pair".to_string(),
        tier: 2,
    }];
    let created = fx.committed(
        view,
        vec![Op::Decompose { block: fx.block_ref(r), parts }],
        fx.carry_all(),
    );
    assert_eq!(created.len(), 1, "one part, one block");

    // The child's messages move to the new block through the consumption edge.
    assert_eq!(fx.covers().get(&fx.mid(0)), Some(&created[0]));
    assert_eq!(fx.covers().get(&fx.mid(1)), Some(&created[0]));
    assert_eq!(fx.block(created[0]).children, vec![c], "the child is recorded");
    assert!(matches!(
        fx.status(c),
        BlockStatus::Retired(Retirement::Consumed(by)) if by == created[0]
    ));

    // The replaced block's own messages are withdrawn and retained, not re-covered.
    assert_eq!(fx.covers().get(&fx.mid(2)), None);
    assert_eq!(fx.covers().get(&fx.mid(3)), None);
    assert_eq!(fx.retained().get(&fx.mid(2)), Some(&true));
    assert_eq!(fx.retained().get(&fx.mid(3)), Some(&true));
}

// D17 — the negative twin of D16. Three plans, differing only in what is handed to a part:
//   (a) a part with no sources, no children and no copy is refused by the structural guard
//       `Defect::EmptySources { op }`, which is the kernel's "a part must consume something" rule;
//   (b) a part that declares sources whose coverage the dispositions withdraw is structurally
//       fine but *unclaimed*: `claim` inserts no entry for it (`d.cover == None` returns early,
//       src/kernel.rs:1884-1887) and `check_accounting` refuses the plan with
//       `Defect::UncoveredBlock { index }`;
//   (c) the same plan without the withdrawals commits, so the refusal is about the claim and not
//       about the plan's shape.
//
// Lean counterpart: `Acp.LegalF` requires every part to be `Claimed`, and
// `Acp.no_decomposesF_of_unclaimed` turns a missing claim into `¬ DecomposesF`; the calibration
// witness `Acp.FamilyExamples.not_claimed_empty_part` is the model side of (b). (a) has no model
// counterpart: a structurally empty part is never refused as such in the model, it is simply
// `Claimed`-free and therefore refused through `LegalF` — same verdict, different reason.
#[test]
fn part_claimed_by_neither_redistribution_nor_a_consumed_child_is_refused() {
    let mut fx = Fx::new(4);
    let a = fold_all(&mut fx, 0, 1, "first pair");
    let r = fold_all(&mut fx, 2, 3, "second pair");
    let view = fx.view();
    let tier = fx.block(r).tier;
    let before_blocks = fx.blocks_len();
    let before_next = fx.next_block();

    // (a) Structurally empty part: nothing to consume, nothing to copy, no sources.
    let hollow = vec![FrontierPart {
        sources: Vec::new(),
        children: Vec::new(),
        copy_of: None,
        summary: "takes nothing".to_string(),
        tier,
    }];
    let err = fx
        .submit(
            view,
            vec![Op::Decompose { block: fx.block_ref(r), parts: hollow }],
            fx.carry_all(),
        )
        .expect_err("a part with nothing declared is refused");
    match fx.defect(err) {
        Defect::EmptySources { op } => assert_eq!(op, 0),
        other => panic!("expected EmptySources, got {other:?}"),
    }
    assert_eq!(fx.blocks_len(), before_blocks, "a refusal allocates no block");
    assert_eq!(fx.next_block(), before_next, "a refusal allocates no id");

    // (b) The part declares exactly the replaced block's coverage, but both dispositions
    // withdraw it, so no message is handed to the part and nothing claims it.
    let parts = vec![FrontierPart {
        sources: vec![fx.at(view, 2), fx.at(view, 3)],
        children: Vec::new(),
        copy_of: None,
        summary: "takes the second pair".to_string(),
        tier,
    }];
    let withdrawn: Vec<Disposition> = (0..fx.h.items().len())
        .map(|i| {
            if i >= 2 {
                Disposition::omit(fx.mid(i), OmitReason::PolicyBudget)
            } else {
                Disposition::carry(fx.mid(i))
            }
        })
        .collect();
    let err = fx
        .submit(
            view,
            vec![Op::Decompose { block: fx.block_ref(r), parts: parts.clone() }],
            withdrawn,
        )
        .expect_err("a part nothing claims is refused");
    match fx.defect(err) {
        Defect::UncoveredBlock { index } => assert_eq!(index, 0),
        other => panic!("expected UncoveredBlock, got {other:?}"),
    }
    assert_eq!(fx.blocks_len(), before_blocks, "a refusal allocates no block");
    assert_eq!(fx.next_block(), before_next, "a refusal allocates no id");
    assert!(matches!(fx.status(r), BlockStatus::Active), "the replaced block stays live");
    assert!(matches!(fx.status(a), BlockStatus::Active), "the untouched block stays live");

    // (c) The very same plan, redistributed instead of withdrawn, commits.
    let created = fx.committed(
        view,
        vec![Op::Decompose { block: fx.block_ref(r), parts }],
        fx.carry_all(),
    );
    assert_eq!(created.len(), 1, "one part, one block");
    assert_eq!(fx.covers().get(&fx.mid(2)), Some(&created[0]));
    assert_eq!(fx.covers().get(&fx.mid(3)), Some(&created[0]));
}

// D19 — the decomposed edge is durable for reconciliation too.
//
// `AcpFormal/Reconcile.lean`'s `Invalid.decomposed` arm says a block retired as
// `Decomposed { into }` is invalid as soon as one of the parts that stand for it is. The copy edge
// is measured by `reconciliation_closes_over_copy_edges`; this test measures the other edge, which
// the model calls `Reason.decomposed` (`Acp.Invalid` rule 2 of 6).
#[test]
fn reconciliation_follows_the_decomposed_edge() {
    let (mut fx, r, _a, _b) = rollup();
    let view = fx.view();
    // Two fold parts over the rollup's own coverage: messages 0,1 and 2,3.
    let parts = vec![
        FrontierPart {
            sources: vec![fx.at(view, 0), fx.at(view, 1)],
            children: Vec::new(),
            copy_of: None,
            summary: "first pair".to_string(),
            tier: 2,
        },
        FrontierPart {
            sources: vec![fx.at(view, 2), fx.at(view, 3)],
            children: Vec::new(),
            copy_of: None,
            summary: "second pair".to_string(),
            tier: 2,
        },
    ];
    let created = fx.committed(
        view,
        vec![Op::Decompose { block: fx.block_ref(r), parts }],
        fx.carry_all(),
    );
    match fx.status(r) {
        BlockStatus::Retired(Retirement::Decomposed { into }) => assert_eq!(into, created),
        other => panic!("expected Retired(Decomposed), got {other:?}"),
    }

    // Rewrite message 0, which lies inside the first part's provenance only.
    fx.rewrite(0, "message one, rewritten");
    let (outcome, _) = fx.host.reconcile().expect("reconciliation runs");
    let (kept, invalidated) = match outcome {
        Reconciliation::Reconciled { kept, invalidated, .. } => (kept, invalidated),
        other => panic!("expected a reconciliation, got {other:?}"),
    };
    assert!(
        invalidated.contains(&created[0]),
        "a part whose declared sources no longer match the history goes"
    );
    assert!(
        invalidated.contains(&r),
        "the block retired as `Decomposed {{ into }}` goes with the part that stood for it"
    );
    assert!(!invalidated.contains(&created[1]), "the part the rewrite did not touch is kept");
    assert!(kept.contains(&created[1]));
}

// D20 — a caller may not *name* a part for a message the replaced block did not cover.
//
// `Acp.Admissible` (`AcpFormal/Family.lean`) says an explicit cover may name a part only when
// `owner` sends the message there, and `Acp.not_admissible_child_naming` is the model witness that
// the consumed-child route is unreachable by naming. The kernel is stricter than the state
// relation: `claim` refuses a named part outright when the message has no redistributed default
// (`else if parts.contains(&index) { FrontierCoverInvented }`, src/kernel.rs:1895-1904). This test
// measures both halves on the same plan: the child's messages must be *carried*, and naming them is
// refused before anything is allocated.
#[test]
fn a_consumed_childs_messages_reach_their_part_by_carry_not_by_naming() {
    let mut fx = Fx::new(5);
    let b = fold_all(&mut fx, 3, 4, "untouched pair");
    let a = fold_all(&mut fx, 1, 2, "first pair");

    // Part 0 takes over `a`'s own coverage; part 1 consumes the independent live block `b`, whose
    // messages `{3, 4}` are outside `a`'s coverage — so part 1 inherits nothing by redistribution.
    let plan = |fx: &Fx, view: ViewId| {
        vec![
            FrontierPart {
                sources: vec![fx.at(view, 1), fx.at(view, 2)],
                children: Vec::new(),
                copy_of: None,
                summary: "first pair".to_string(),
                tier: 2,
            },
            FrontierPart {
                sources: Vec::new(),
                children: vec![b],
                copy_of: None,
                summary: "takes the untouched pair".to_string(),
                tier: 2,
            },
        ]
    };

    // (a) Naming part 1 for a message the replaced block never covered is refused outright.
    let view = fx.view();
    let before_blocks = fx.blocks_len();
    let before_next = fx.next_block();
    let naming: Vec<Disposition> = (0..fx.h.items().len())
        .map(|i| match i {
            1 | 2 => Disposition::cover(fx.mid(i), 0),
            3 => Disposition::cover(fx.mid(i), 1),
            _ => Disposition::carry(fx.mid(i)),
        })
        .collect();
    let err = fx
        .submit(view, vec![Op::Decompose { block: fx.block_ref(a), parts: plan(&fx, view) }], naming)
        .expect_err("naming a part outside the replaced coverage is refused");
    match fx.defect(err) {
        Defect::FrontierCoverInvented { msg, index } => {
            assert_eq!(msg, fx.mid(3));
            assert_eq!(index, 1);
        }
        other => panic!("expected FrontierCoverInvented, got {other:?}"),
    }
    assert_eq!(fx.blocks_len(), before_blocks, "a refusal allocates no block");
    assert_eq!(fx.next_block(), before_next, "a refusal allocates no id");

    // (b) The same plan, carried, commits: `claim` reaches part 1 through the consumed child.
    let created = fx.committed(view, vec![Op::Decompose { block: fx.block_ref(a), parts: plan(&fx, view) }], fx.carry_all());
    assert_eq!(created.len(), 2, "one block per part");
    assert_eq!(fx.covers().get(&fx.mid(1)), Some(&created[0]));
    assert_eq!(fx.covers().get(&fx.mid(2)), Some(&created[0]));
    assert_eq!(fx.covers().get(&fx.mid(3)), Some(&created[1]), "the child's coverage follows it");
    assert_eq!(fx.covers().get(&fx.mid(4)), Some(&created[1]));
    assert!(matches!(
        fx.status(b),
        BlockStatus::Retired(Retirement::Consumed(by)) if by == created[1]
    ));
}

// D21 — reconciliation follows the *consumed-parent* edge.
//
// `Acp.Invalid.consumed` (`AcpFormal/Reconcile.lean`) invalidates a block whose own retirement names a
// parent that is dropped or missing; the kernel rule is the first arm of `block_invalidated`
// (`src/kernel.rs:1318-1339`). The case is easy to miss because a consumed child is normally also a
// `children` entry of its parent, and then the *child* rule fires first. Here the child is invalidated
// for a reason of its own: its parent drops on a source rewrite the child never held.
#[test]
fn reconciliation_follows_the_consumed_parent_edge() {
    let mut fx = Fx::new(6);
    let a = fold_all(&mut fx, 0, 1, "first pair");
    // `b` consumes the live block `a` and folds its own tail on top of it.
    let b = fold_rollup(&mut fx, vec![a], &[2, 3], &[0, 1, 2, 3], "first pair plus the tail");
    let tail = fold_all(&mut fx, 4, 5, "unrelated tail");
    match fx.status(a) {
        BlockStatus::Retired(Retirement::Consumed(by)) => assert_eq!(by, b),
        other => panic!("expected Retired(Consumed), got {other:?}"),
    }

    // Message 2 is covered by `b` and by nothing else: `a`'s own sources never change.
    fx.rewrite(2, "third message, rewritten");
    let (outcome, _) = fx.host.reconcile().expect("reconciliation runs");
    let (kept, invalidated) = match outcome {
        Reconciliation::Reconciled { kept, invalidated, .. } => (kept, invalidated),
        other => panic!("expected a reconciliation, got {other:?}"),
    };
    assert!(invalidated.contains(&b), "the block holding the rewritten source goes");
    assert!(
        invalidated.contains(&a),
        "the block consumed by `b` goes with its parent, although its own sources are untouched"
    );
    assert!(!kept.contains(&a));
    assert!(!kept.contains(&b));
    assert!(kept.contains(&tail), "a block outside both edges is kept");
}

// D22 — a consumed child never survives without its parent.
//
// The consumed arm of `block_invalidated` (`src/kernel.rs:1318-1339`) tests
// `dropped.contains(parent) || !state.blocks.contains_key(parent)`. The first half is measured by D21.
// The second half is a **guard**, not a reachable state: `state.blocks.retain` inside `reconcile`
// (`src/kernel.rs:1278`) is the only place a block is ever removed, the drop loop iterates to a fixed
// point (`src/kernel.rs:1254-1268`), and a durable state carrying a consumed child with an absent parent
// is refused at load by `State::validate_provenance` -> `check_retirement_status`, which returns
// `Defect::ConflictingBlockOps` when the named parent is missing (`src/kernel.rs:2160-2172`).
//
// So the honest executable claim is the invariant itself: after every reconciliation, every surviving
// `Retired(Consumed(parent))` names a block that survives. The model counterpart is
// `Acp.reconciled_consumed_parent_live` (`AcpFormal/Reconcile.lean`), whose `hp` hypothesis is where that
// load-time rule lives.
fn assert_no_dangling_consumer(fx: &Fx) {
    let state = fx.host.kernel.state();
    for (id, block) in state.blocks.iter() {
        if let BlockStatus::Retired(Retirement::Consumed(parent)) = block.status {
            assert!(
                state.blocks.contains_key(&parent),
                "{id:?} is retired into {parent:?}, which is not in the state"
            );
        }
    }
}

#[test]
fn a_consumed_child_never_survives_without_its_parent() {
    let mut fx = Fx::new(6);
    let a = fold_all(&mut fx, 0, 1, "first pair");
    let b = fold_rollup(&mut fx, vec![a], &[2, 3], &[0, 1, 2, 3], "first pair plus the tail");
    let _tail = fold_all(&mut fx, 4, 5, "unrelated tail");

    // (a) A rewrite outside the consumed edge leaves the pair live: `a` still names `b`.
    fx.rewrite(4, "fifth message, rewritten");
    let (outcome, _) = fx.host.reconcile().expect("reconciliation runs");
    let kept = match outcome {
        Reconciliation::Reconciled { kept, .. } => kept,
        other => panic!("expected a reconciliation, got {other:?}"),
    };
    assert!(kept.contains(&a) && kept.contains(&b), "an unrelated rewrite keeps the pair");
    assert!(matches!(
        fx.status(a),
        BlockStatus::Retired(Retirement::Consumed(by)) if by == b
    ));
    assert_no_dangling_consumer(&fx);

    // (b) A rewrite inside `b` drops the parent; the child must not be left behind.
    fx.rewrite(2, "third message, rewritten");
    let (outcome, _) = fx.host.reconcile().expect("reconciliation runs");
    let (kept, invalidated) = match outcome {
        Reconciliation::Reconciled { kept, invalidated, .. } => (kept, invalidated),
        other => panic!("expected a reconciliation, got {other:?}"),
    };
    assert!(invalidated.contains(&b), "the block holding the rewritten source goes");
    assert!(invalidated.contains(&a), "its consumed child goes with it");
    assert!(!kept.contains(&a) && !kept.contains(&b));
    assert_no_dangling_consumer(&fx);
    // Invalidation retires, it does not delete: all three blocks stay in the table as
    // tombstones so that names pointing at them keep resolving, and none of them is live.
    assert_eq!(fx.tombstones(), 3, "every block is retired in place as a tombstone");
    assert!(
        matches!(fx.status(a), BlockStatus::Retired(Retirement::Invalidated))
            && matches!(fx.status(b), BlockStatus::Retired(Retirement::Invalidated)),
        "the consumed pair is invalidated, not merely unlisted"
    );
    assert!(
        fx.host.kernel.state().blocks.values().all(|blk| !blk.is_active()),
        "no block survives both rounds as a live block"
    );
}

// D23 — how many covers a decomposition commit actually rewrites, over all three families.
//
// `coverMoves` (AcpFormal/Cost.lean) counts a message once when the commit rewrites its cover:
//   (i)  redistribution — the replaced block covered it and a part takes it over;
//   (ii) withdrawal     — the replaced block covered it and no part takes it over, so the split
//                        leaves no target and `remap` clears the cover (`Fate::Split` with no
//                        `redistribute` entry);
//   (iii) consumed parent — it is carried and its cover sits on a block this commit consumes, so
//                        it moves to the consuming part's block (`Fate::Parent`).
// `coverRewrites` counts only (i), which is why it is a lower bound
// (`Acp.coverRewrites_le_coverMoves`) and why `Acp.coverMoves_le_hist` is the non-double-counting
// bound. The plan below is the model's `cmBase`: redistribute nothing, consume one block, and let
// the replaced block's own coverage fall away — every message moves, and no message moves twice.
#[test]
fn every_cover_that_moves_is_counted_once() {
    let mut fx = Fx::new(4);
    let c = fold_all(&mut fx, 0, 1, "first pair");
    let r = fold_all(&mut fx, 2, 3, "second pair");
    let view = fx.view();

    // Before: `{0, 1}` sit on the consumed block, `{2, 3}` on the replaced block.
    let before = fx.covers();
    assert_eq!(before.get(&fx.mid(0)), Some(&c));
    assert_eq!(before.get(&fx.mid(1)), Some(&c));
    assert_eq!(before.get(&fx.mid(2)), Some(&r));
    assert_eq!(before.get(&fx.mid(3)), Some(&r));

    let parts = vec![FrontierPart {
        sources: Vec::new(),
        children: vec![c],
        copy_of: None,
        summary: "takes the first pair".to_string(),
        tier: 2,
    }];
    let created = fx.committed(
        view,
        vec![Op::Decompose { block: fx.block_ref(r), parts }],
        fx.carry_all(),
    );

    let after = fx.covers();

    // Family (ii): the withdrawal clears them — the split has no target and no part took them.
    assert_eq!(after.get(&fx.mid(2)), None, "no part inherited these");
    assert_eq!(after.get(&fx.mid(3)), None, "no part inherited these");
    // Family (iii): the consumed block's messages follow it to the part that consumed it.
    assert_eq!(after.get(&fx.mid(0)), Some(&created[0]));
    assert_eq!(after.get(&fx.mid(1)), Some(&created[0]));

    // Four messages, four rewrites, each counted once: both other families are real traffic that
    // `coverRewrites` alone would report as zero.
    let moved = (0..4)
        .filter(|i| before.get(&fx.mid(*i)) != after.get(&fx.mid(*i)))
        .count();
    assert_eq!(moved, 4, "every cover moved, and none moved twice");
    assert_eq!(created.len(), 1, "one part, one block");
}

// D24 — the child a part consumes must be live. `check_children` (src/kernel.rs:1766-1789)
// accepts only `Some(b) if b.is_active()`; a live-epoch but retired child is refused as
// `Defect::RetiredChild`, and one consumed by another op of the same proposal is refused as
// `Defect::DuplicateChild` (a single `consumed` map spans the whole proposal, `:1385`).
//
// Lean counterpart: `Acp.LiveChild` (`AcpFormal/Family.lean`) and `Acp.LegalK`, which requires it
// of every declared child. `Acp.LegalF` bounds a child only by `c < S.next`, so the model's
// earlier family accepts this plan — the gap the kernel's `RetiredChild` rule exposes. The model
// witness is `Acp.FamilyExamples`'s `¬ LiveChild fUsed 1` (`AcpFormal/CalibrationFamily.lean`).
#[test]
fn a_retired_child_is_refused() {
    let mut fx = Fx::new(6);
    let c = fold_all(&mut fx, 0, 1, "first pair");
    let _r = fold_rollup(&mut fx, vec![c], &[2, 3], &[0, 1, 2, 3], "first pair plus the tail");
    let t = fold_all(&mut fx, 4, 5, "unrelated tail");

    assert!(
        matches!(fx.status(c), BlockStatus::Retired(Retirement::Consumed(_))),
        "the child is consumed, hence retired"
    );

    let view = fx.view();
    let before_blocks = fx.blocks_len();
    let before_next = fx.next_block();
    let parts = vec![FrontierPart {
        sources: vec![fx.at(view, 4), fx.at(view, 5)],
        children: vec![c],
        copy_of: None,
        summary: "takes the unrelated tail and a dead child".to_string(),
        tier: 2,
    }];
    let err = fx
        .submit(view, vec![Op::Decompose { block: fx.block_ref(t), parts }], fx.carry_all())
        .expect_err("a retired child cannot be consumed");
    assert_eq!(
        fx.defect(err),
        Defect::RetiredChild { op: 0, block: c },
        "the kernel names the retired child"
    );
    assert_eq!(fx.blocks_len(), before_blocks, "a refused plan allocates nothing");
    assert_eq!(fx.next_block(), before_next, "a refused plan takes no id");
}

/// D25: the same live child declared by two parts of one proposal. The kernel's `consumed` map is
/// shared across the whole proposal, so the second insertion is `Defect::DuplicateChild` — which
/// is why the model needs `Acp.NoDupChild` rather than per-part `Nodup` alone. The model witness is
/// `Acp.FamilyExamples`'s `¬ NoDupChild [⟨[], none, [0]⟩, ⟨[], none, [0]⟩]`.
#[test]
fn the_same_child_cannot_be_consumed_twice_in_one_proposal() {
    let mut fx = Fx::new(6);
    let c = fold_all(&mut fx, 0, 1, "first pair");
    let r = fold_all(&mut fx, 2, 3, "second pair");
    let _t = fold_all(&mut fx, 4, 5, "unrelated tail");

    let view = fx.view();
    let before_blocks = fx.blocks_len();
    let part = |summary: &str, source: MsgRef| FrontierPart {
        sources: vec![source],
        children: vec![c],
        copy_of: None,
        summary: summary.to_string(),
        tier: 2,
    };
    let parts = vec![
        part("first half, consuming the pair", fx.at(view, 2)),
        part("second half, same pair", fx.at(view, 3)),
    ];
    let err = fx
        .submit(view, vec![Op::Decompose { block: fx.block_ref(r), parts }], fx.carry_all())
        .expect_err("one child cannot be consumed twice");
    assert_eq!(
        fx.defect(err),
        Defect::DuplicateChild { op: 0, block: c },
        "the kernel names the doubly consumed child"
    );
    assert_eq!(fx.blocks_len(), before_blocks, "a refused plan allocates nothing");
}

// D26 — two different things are called "the default", and the kernel keeps them apart.
//
// `accepted` reads an *absent* accounting entry as retained (`src/kernel.rs:1239-1241`), which is
// what a message a commit never covered ends up with: retained, coverless and omitted-free, and
// therefore rendered verbatim. That is the default-retention path this probe measures first.
//
// A message whose summary is invalidated is *not* that case. `reconcile` clears the cover of a
// dropped block, then deletes every entry that is unretained, coverless and unomitted
// (`:1292-1300`), so the message has no entry at all — and `projection` refuses to present it,
// with `ProjectionError::Unaccounted` (`:700-712`), rather than silently re-reading it as
// retained. Re-projection (bootstrap or recovery) is what supplies the default again, and that is
// outside one live host's transitions.
//
// Lean counterparts: `Acp.ReconciledK` (`AcpFormal/Reconcile.lean`) states the kernel's
// post-reconcile invariant over *surviving* entries and `Acp.reconciledK_visible_of_cover_none`
// turns it into visibility. The model's `reconcileWith` keeps the entry with `retain := false`
// instead of deleting it, so the model's post-reconcile state is *not* `ReconciledK` — that
// negative witness is `Acp.ReconcileExamples`'s `rk0` example, and it is deliberate: the model
// over-approximates the ledger, while the observable outcome (no summary; the message is not
// silently retained as part of a block) agrees.
#[test]
fn a_cleared_cover_leaves_an_explicit_gap_not_a_retained_message() {
    let mut fx = Fx::new(4);
    let r = fold_all(&mut fx, 0, 1, "first pair");

    let (_msgs, sums) = fx.rendered();
    assert_eq!(sums.len(), 1);
    assert_eq!(sums[0].0, r);
    assert_eq!(sums[0].1, vec![fx.mid(0), fx.mid(1)], "the pair is covered by the fold");
    assert_eq!(fx.retained().get(&fx.mid(0)), Some(&false), "covered, not retained");
    assert_eq!(
        fx.retained().get(&fx.mid(2)),
        Some(&true),
        "a message no commit covered carries the default: retained, coverless, unomitted"
    );

    // Rewrite a source of the summary: `r` loses its provenance and is invalidated.
    fx.rewrite(0, "first message, rewritten");
    let _ = fx.host.reconcile().expect("reconciliation runs");

    // The invalidated block is retired in place, not deleted: it stays resolvable but
    // can never render, be copied or be consumed again, so it is a tombstone with new
    // epoch rather than a live block.
    assert_eq!(fx.tombstones(), 1, "the invalidated block is retired in place, not deleted");
    assert!(
        matches!(fx.status(r), BlockStatus::Retired(Retirement::Invalidated)),
        "the fold that covered the pair is a tombstone, got {:?}",
        fx.status(r)
    );
    assert_eq!(fx.covers().get(&fx.mid(0)), None, "its cover is cleared");
    assert_eq!(
        fx.retained().get(&fx.mid(0)),
        None,
        "the cleared, unretained, unomitted entry is deleted, not kept"
    );

    // The deleted entry is not a silent retention: projection refuses the gap outright.
    let projected = fx.host.kernel.projection();
    assert!(
        matches!(projected, Err(ProjectionError::Unaccounted(m)) if m == fx.mid(0)),
        "the kernel reports the gap instead of presenting the message as retained, got {projected:?}"
    );
}

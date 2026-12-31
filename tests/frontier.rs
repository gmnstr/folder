//! Frontier decomposition: atomic, caller-directed splitting of one block's
//! coverage across fresh parts, plus `copy_of` provenance edges.
//!
//! The properties under test, as the frozen design states them:
//!
//! * a decomposition is one all-or-nothing op; nothing is allocated on refusal;
//! * the messages the replaced block currently covers are **redistributed** to the
//!   part whose provenance contains them, without the caller restating them;
//! * the intersections `covered(replaced) ∩ provenance(part)` are pairwise
//!   disjoint, even though the provenances may overlap;
//! * a disposition may withdraw or change the retention of a redistributed
//!   message, but may not invent coverage the replaced block never had;
//! * a `copy_of` part inherits the copied block's provenance, does not re-consume
//!   it (and may copy a member the rollup already retired), and stacks across
//!   generations;
//! * an empty frontier is accounting-equivalent to `Unfold`;
//! * exclusion, identity and reconciliation close over copy edges;
//! * the renderer enforces emission-position uniqueness only — provenance order is
//!   not a position, so two blocks may share an anchor.

use std::collections::{BTreeMap, BTreeSet};

use folder_core::history::History;
use folder_core::journal::{Host, HostError};
use folder_core::kernel::{
    AcceptOutcome, Accounted, BlockStatus, Defect, Disposition, Fault, FrontierPart, Kernel, MsgRef, OmitReason,
    Op, ProjectionError, ProposalDef, RenderSlot, Rendered, Retirement, State,
};
use folder_core::discovery::{self, Query};
use folder_core::retrieval::{self, Depth};
use folder_core::kernel::{MAX_RETAINED_VIEWS, RefError};
use folder_core::store::{decode_state, encode_state};
use folder_core::store::codec::{decode_state_v1, encode_state_v1};
use folder_core::{BlockId, MsgId, ProposalId, Seq, ViewId};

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
        let host = Host::bootstrap(h.clone()).unwrap();
        Fx { host, h, next: 1 }
    }

    fn mid(&self, index: usize) -> MsgId {
        self.h.at(index).unwrap().id
    }

    fn seq(&self, index: usize) -> Seq {
        self.h.at(index).unwrap().seq
    }

    fn view(&mut self) -> ViewId {
        self.host.kernel.issue_view(&self.h).unwrap()
    }

    fn at(&self, view: ViewId, index: usize) -> MsgRef {
        self.host.kernel.view(view).unwrap().msg_ref_at(index).unwrap()
    }

    fn block(&self, id: BlockId) -> &folder_core::kernel::Block {
        &self.host.kernel.state().blocks[&id]
    }

    fn status(&self, id: BlockId) -> BlockStatus {
        self.block(id).status.clone()
    }

    fn accounted(&self, index: usize) -> Option<Accounted> {
        self.host.kernel.state().accounting.get(&self.mid(index)).copied()
    }

    fn ids(&self) -> Vec<MsgId> {
        self.h.items().iter().map(|m| m.id).collect()
    }

    fn carry_all(&self) -> Vec<Disposition> {
        self.ids().into_iter().map(Disposition::carry).collect()
    }

    /// Rewrite one message on the host's own history — the copy `Host::reconcile`
    /// reads — and mirror the new epoch into the fixture's view history.
    fn rewrite(&mut self, index: usize, text: &str) {
        let mut authored = self.host.history.carry_all();
        authored[index].content = text.to_string();
        self.host.history.rewrite(&authored).expect("rewrite opens an epoch");
        self.h = self.host.history.clone();
    }

    fn submit(&mut self, view: ViewId, ops: Vec<Op>, d: Vec<Disposition>) -> Result<AcceptOutcome, HostError> {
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
        match self.submit(view, ops, d).expect("proposal is accepted") {
            AcceptOutcome::Committed { blocks, .. } => blocks,
            other => panic!("expected a commit, got {other:?}"),
        }
    }

    /// The rendered slots, as (message, seq) verbatim and (block, at, first_seq) summaries.
    fn rendered(&self) -> (Vec<(MsgId, Seq)>, Vec<(BlockId, Seq, Seq)>) {
        let mut v = Vec::new();
        let mut b = Vec::new();
        for item in self.host.kernel.render(&self.h).unwrap() {
            match item {
                Rendered::Message { msg, seq, .. } => v.push((msg, seq)),
                Rendered::Summary { block, at, first_seq, .. } => b.push((block, at, first_seq)),
            }
        }
        (v, b)
    }

    fn anchor(&self, block: BlockId) -> Seq {
        let sources = self.host.kernel.transitive_sources(block);
        sources.iter().filter_map(|m| self.h.get(*m).map(|m| m.seq)).min().unwrap()
    }

    fn defect(&self, err: HostError) -> Defect {
        match err {
            HostError::Rejected(Fault::Defect(defect)) => defect,
            other => panic!("expected a plan defect, got {other:?}"),
        }
    }
}

/// Fold `[from..=to]` of `h` into one block, covering every source.
fn fold_all(fx: &mut Fx, from: usize, to: usize, summary: &str, tier: u8) -> BlockId {
    let view = fx.view();
    let sources: Vec<MsgRef> = (from..=to).map(|i| fx.at(view, i)).collect();
    let d: Vec<Disposition> = fx.ids()
        .into_iter()
        .map(|m| {
            let covered = (from..=to).any(|i| fx.mid(i) == m);
            if covered {
                Disposition::cover(m, 0)
            } else {
                Disposition::carry(m)
            }
        })
        .collect();
    let ops = vec![Op::Fold { sources, children: Vec::new(), summary: summary.to_string(), tier }];
    fx.committed(view, ops, d)[0]
}

fn part(sources: Vec<MsgRef>, summary: &str, tier: u8) -> FrontierPart {
    FrontierPart { sources, children: Vec::new(), copy_of: None, summary: summary.to_string(), tier }
}

fn copy_part(of: BlockId, summary: &str, tier: u8) -> FrontierPart {
    FrontierPart { sources: Vec::new(), children: Vec::new(), copy_of: Some(of), summary: summary.to_string(), tier }
}

/// A copy part that reuses its target's summary, which is what the kernel requires.
fn copied(fx: &Fx, of: BlockId, tier: u8) -> FrontierPart {
    let summary = fx.block(of).summary.clone();
    FrontierPart { sources: Vec::new(), children: Vec::new(), copy_of: Some(of), summary, tier }
}

#[test]
fn decompose_redistributes_the_current_coverage() {
    let mut fx = Fx::new(6);
    let rollup = fold_all(&mut fx, 1, 4, "first half of the conversation", 1);

    let view = fx.view();
    let bref = fx.host.kernel.block_ref(rollup).expect("block is active");
    let parts = vec![part(vec![fx.at(view, 1), fx.at(view, 2)], "one", 2), part(vec![fx.at(view, 3), fx.at(view, 4)], "two", 2)];
    let created = fx.committed(view, vec![Op::Decompose { block: bref, parts }], fx.carry_all());
    assert_eq!(created.len(), 2);

    // The replaced block records what replaced it.
    match fx.status(rollup) {
        BlockStatus::Retired(Retirement::Decomposed { into }) => assert_eq!(into, created),
        other => panic!("expected Decomposed, got {other:?}"),
    }

    // Coverage moved without a single explicit cover: the caller stated nothing.
    assert_eq!(fx.accounted(1).unwrap().cover, Some(created[0]));
    assert_eq!(fx.accounted(2).unwrap().cover, Some(created[0]));
    assert_eq!(fx.accounted(3).unwrap().cover, Some(created[1]));
    assert_eq!(fx.accounted(4).unwrap().cover, Some(created[1]));
    // Messages the rollup never covered were never in play.
    assert_eq!(fx.accounted(0).unwrap().cover, None);
    assert_eq!(fx.accounted(5).unwrap().cover, None);

    let (verbatim, summaries) = fx.rendered();
    assert_eq!(verbatim, vec![(fx.mid(0), fx.seq(0)), (fx.mid(5), fx.seq(5))]);
    let at: Vec<Seq> = summaries.iter().map(|(_, at, _)| *at).collect();
    assert_eq!(at, vec![fx.seq(1), fx.seq(3)]);
}

#[test]
fn copy_part_inherits_provenance_without_reconsuming_the_child() {
    let mut fx = Fx::new(6);
    let left = fold_all(&mut fx, 1, 2, "left half", 1);
    let right = fold_all(&mut fx, 3, 4, "right half", 1);

    // A rollup consumes both halves.
    let view = fx.view();
    let d: Vec<Disposition> = fx.ids()
        .into_iter()
        .map(|m| {
            let covered = (1..=4).any(|i| fx.mid(i) == m);
            if covered {
                Disposition::cover(m, 0)
            } else {
                Disposition::carry(m)
            }
        })
        .collect();
    let ops = vec![Op::Fold { sources: Vec::new(), children: vec![left, right], summary: "both halves".to_string(), tier: 2 }];
    let rollup = fx.committed(view, ops, d)[0];
    assert_eq!(fx.status(left), BlockStatus::Retired(Retirement::Consumed(rollup)));

    // Splitting the rollup back into its halves copies them: the halves stay
    // consumed by the rollup, and nothing is revived.
    let view = fx.view();
    let bref = fx.host.kernel.block_ref(rollup).unwrap();
    let parts = vec![copied(&fx, right, 2), copied(&fx, left, 2)];
    let created = fx.committed(view, vec![Op::Decompose { block: bref, parts }], fx.carry_all());
    assert_eq!(created.len(), 2);

    assert_eq!(fx.block(created[0]).copied, vec![right]);
    assert_eq!(fx.block(created[1]).copied, vec![left]);
    // Still retired by the same parent: copying is not consuming.
    assert_eq!(fx.status(left), BlockStatus::Retired(Retirement::Consumed(rollup)));
    assert_eq!(fx.status(right), BlockStatus::Retired(Retirement::Consumed(rollup)));

    assert_eq!(fx.accounted(1).unwrap().cover, Some(created[1]));
    assert_eq!(fx.accounted(3).unwrap().cover, Some(created[0]));

    let (_, summaries) = fx.rendered();
    assert_eq!(summaries.len(), 2);
}

#[test]
fn copy_must_name_a_member_of_the_frontier() {
    let mut fx = Fx::new(8);
    let stranger = fold_all(&mut fx, 6, 7, "unrelated tail", 1);
    let left = fold_all(&mut fx, 1, 2, "left half", 1);
    let right = fold_all(&mut fx, 3, 4, "right half", 1);

    let view = fx.view();
    let d: Vec<Disposition> = fx.ids()
        .into_iter()
        .map(|m| {
            let covered = (1..=4).any(|i| fx.mid(i) == m);
            if covered {
                Disposition::cover(m, 0)
            } else {
                Disposition::carry(m)
            }
        })
        .collect();
    let ops = vec![Op::Fold { sources: Vec::new(), children: vec![left, right], summary: "both halves".to_string(), tier: 2 }];
    let rollup = fx.committed(view, ops, d)[0];

    let view = fx.view();
    let bref = fx.host.kernel.block_ref(rollup).unwrap();
    let parts = vec![copied(&fx, stranger, 2)];
    let err = fx.submit(view, vec![Op::Decompose { block: bref, parts }], fx.carry_all()).unwrap_err();
    match fx.defect(err) {
        Defect::CopyOutsideFrontier { block, .. } => assert_eq!(block, stranger),
        other => panic!("expected CopyOutsideFrontier, got {other:?}"),
    }
}

/// A part whose intersection with the replaced block's current covers is empty,
/// and which consumes no block, is a coverless block: the whole decomposition is
/// refused before any id is allocated (contract §8.7). The same plan shape with a
/// non-empty intersection commits, so the refusal is about the claim and not about
/// the plan's shape.
#[test]
fn a_part_that_takes_nothing_over_is_refused() {
    let mut fx = Fx::new(6);
    let rollup = fold_all(&mut fx, 1, 4, "first four", 1);

    // Message 5 is covered by no block, so this part's intersection with the
    // rollup's covers is empty and it consumes no block.
    let view = fx.view();
    let bref = fx.host.kernel.block_ref(rollup).unwrap();
    let parts = vec![part(vec![fx.at(view, 5)], "takes nothing", 2)];
    let before_blocks = fx.host.kernel.state().blocks.len();
    let before_next = fx.host.kernel.state().next_block;

    let err = fx.submit(view, vec![Op::Decompose { block: bref, parts }], fx.carry_all()).unwrap_err();
    match fx.defect(err) {
        Defect::UncoveredBlock { index } => assert_eq!(index, 0),
        other => panic!("expected UncoveredBlock, got {other:?}"),
    }
    assert_eq!(fx.host.kernel.state().blocks.len(), before_blocks, "a refusal allocates no block");
    assert_eq!(fx.host.kernel.state().next_block, before_next, "a refusal allocates no id");
    assert_eq!(fx.status(rollup), BlockStatus::Active);

    // The same shape with a non-empty intersection commits.
    let view = fx.view();
    let bref = fx.host.kernel.block_ref(rollup).unwrap();
    let parts = vec![part(vec![fx.at(view, 1)], "takes message two", 2)];
    let created = fx.committed(view, vec![Op::Decompose { block: bref, parts }], fx.carry_all());
    assert_eq!(created.len(), 1);
    assert_eq!(fx.accounted(1).unwrap().cover, Some(created[0]));
    // Messages the part did not take over get their own text back.
    assert_eq!(fx.accounted(2).unwrap().cover, None);
    assert!(fx.accounted(2).unwrap().retain);
    // The withdrawal is not just bookkeeping: the covered message renders
    // verbatim again while the part's summary stands at its own slot, so the
    // retired rollup leaves no dangling cover behind.
    let (verbatim, summaries) = fx.rendered();
    assert!(verbatim.contains(&(fx.mid(2), fx.seq(2))), "the withdrawn message stands verbatim again");
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].0, created[0]);
}

#[test]
fn overlaps_in_the_intersections_are_refused_even_when_provenances_overlap() {
    let mut fx = Fx::new(6);
    let rollup = fold_all(&mut fx, 1, 4, "first four", 1);

    let view = fx.view();
    let bref = fx.host.kernel.block_ref(rollup).unwrap();
    // Both parts claim message 3 in their provenance; the rollup covered it, so
    // redistribution would have to hand it to both.
    let parts = vec![
        part(vec![fx.at(view, 1), fx.at(view, 2), fx.at(view, 3)], "one", 2),
        part(vec![fx.at(view, 2), fx.at(view, 3), fx.at(view, 4)], "two", 2),
    ];
    let err = fx.submit(view, vec![Op::Decompose { block: bref, parts }], fx.carry_all()).unwrap_err();
    match fx.defect(err) {
        Defect::FrontierOverlap { msg, .. } => assert_eq!(msg, fx.mid(2)),
        other => panic!("expected FrontierOverlap, got {other:?}"),
    }
}

#[test]
fn a_disposition_may_withdraw_redistributed_coverage() {
    let mut fx = Fx::new(4);
    let rollup = fold_all(&mut fx, 1, 2, "first two", 1);

    let view = fx.view();
    let bref = fx.host.kernel.block_ref(rollup).unwrap();
    let parts = vec![part(vec![fx.at(view, 1), fx.at(view, 2)], "again", 2)];
    let d: Vec<Disposition> = fx.ids()
        .into_iter()
        .map(|m| if m == fx.mid(1) { Disposition::retain(m) } else { Disposition::carry(m) })
        .collect();
    let created = fx.committed(view, vec![Op::Decompose { block: bref, parts }], d);

    let withdrawn = fx.accounted(1).unwrap();
    assert_eq!(withdrawn.cover, None);
    assert!(withdrawn.retain);
    assert_eq!(fx.accounted(2).unwrap().cover, Some(created[0]));

    let (verbatim, summaries) = fx.rendered();
    assert_eq!(verbatim, vec![(fx.mid(0), fx.seq(0)), (fx.mid(1), fx.seq(1)), (fx.mid(3), fx.seq(3))]);
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].1, fx.seq(2));
}

#[test]
fn a_disposition_may_not_invent_frontier_coverage() {
    let mut fx = Fx::new(6);
    let rollup = fold_all(&mut fx, 1, 2, "first two", 1);

    // The rollup never covered message 3, so no part of its decomposition may
    // start covering it; a caller that wants that must fold the message itself.
    let view = fx.view();
    let bref = fx.host.kernel.block_ref(rollup).unwrap();
    let parts = vec![part(vec![fx.at(view, 1), fx.at(view, 2), fx.at(view, 3)], "three", 2)];
    let d: Vec<Disposition> = fx.ids()
        .into_iter()
        .map(|m| if m == fx.mid(3) { Disposition::cover(m, 0) } else { Disposition::carry(m) })
        .collect();
    let err = fx.submit(view, vec![Op::Decompose { block: bref, parts }], d).unwrap_err();
    match fx.defect(err) {
        Defect::FrontierCoverInvented { msg, index } => {
            assert_eq!(msg, fx.mid(3));
            assert_eq!(index, 0);
        }
        other => panic!("expected FrontierCoverInvented, got {other:?}"),
    }
}

/// A part that shares nothing with the replaced block's current covers is still a
/// legal part when it consumes a block: `resolve_part` delegates a non-copy part to
/// `resolve_fold`, so a part is an ordinary fold. Nothing is redistributed to it —
/// the intersection is empty — and `claim`'s carry arm hands it the messages whose
/// accepted cover names the block it consumed. The material it acquires was never
/// represented by the replaced block; it belongs to the block the part took.
#[test]
fn a_part_may_take_its_coverage_from_a_block_it_consumes() {
    let mut fx = Fx::new(6);
    let left = fold_all(&mut fx, 1, 2, "first pair", 1);
    let right = fold_all(&mut fx, 3, 4, "second pair", 1);

    let view = fx.view();
    let bref = fx.host.kernel.block_ref(left).unwrap();
    let parts = vec![
        part(vec![fx.at(view, 1), fx.at(view, 2)], "one", 2),
        FrontierPart {
            sources: Vec::new(),
            children: vec![right],
            copy_of: None,
            summary: "the pair it consumes".to_string(),
            tier: 2,
        },
    ];
    let created = fx.committed(view, vec![Op::Decompose { block: bref, parts }], fx.carry_all());
    assert_eq!(created.len(), 2);

    // Redistributed material stays where the intersection said it would.
    assert_eq!(fx.accounted(1).unwrap().cover, Some(created[0]));
    assert_eq!(fx.accounted(2).unwrap().cover, Some(created[0]));
    // Nothing crossed over from the replaced block: the consumed block supplied it.
    assert_eq!(fx.accounted(3).unwrap().cover, Some(created[1]));
    assert_eq!(fx.accounted(4).unwrap().cover, Some(created[1]));
    assert_eq!(fx.accounted(0).unwrap().cover, None);
    assert_eq!(fx.accounted(5).unwrap().cover, None);

    assert!(fx.block(created[1]).sources.is_empty());
    assert_eq!(fx.block(created[1]).children, vec![right]);
    match fx.status(right) {
        BlockStatus::Retired(Retirement::Consumed(by)) => assert_eq!(by, created[1]),
        other => panic!("expected Consumed, got {other:?}"),
    }
}

#[test]
fn a_disposition_may_not_move_redistributed_coverage_to_another_part() {
    let mut fx = Fx::new(4);
    let rollup = fold_all(&mut fx, 1, 2, "first two", 1);

    let view = fx.view();
    let bref = fx.host.kernel.block_ref(rollup).unwrap();
    let parts = vec![part(vec![fx.at(view, 1)], "one", 2), part(vec![fx.at(view, 2)], "two", 2)];
    let d: Vec<Disposition> = fx.ids()
        .into_iter()
        .map(|m| if m == fx.mid(1) { Disposition::cover(m, 1) } else { Disposition::carry(m) })
        .collect();
    let err = fx.submit(view, vec![Op::Decompose { block: bref, parts }], d).unwrap_err();
    match fx.defect(err) {
        Defect::FrontierCoverInvented { msg, index } => {
            assert_eq!(msg, fx.mid(1));
            assert_eq!(index, 1);
        }
        other => panic!("expected FrontierCoverInvented, got {other:?}"),
    }
}

#[test]
fn an_empty_frontier_is_accounting_equivalent_to_unfold() {
    let mut unfolded = Fx::new(4);
    let a = fold_all(&mut unfolded, 1, 2, "first two", 1);
    let mut decomposed = Fx::new(4);
    let b = fold_all(&mut decomposed, 1, 2, "first two", 1);
    assert_eq!(a, b);

    let view = unfolded.view();
    let bref = unfolded.host.kernel.block_ref(a).unwrap();
    unfolded.committed(view, vec![Op::Unfold { block: bref }], unfolded.carry_all());

    let view = decomposed.view();
    let bref = decomposed.host.kernel.block_ref(b).unwrap();
    decomposed.committed(view, vec![Op::Decompose { block: bref, parts: Vec::new() }], decomposed.carry_all());

    assert_eq!(unfolded.status(a), BlockStatus::Retired(Retirement::Unfolded));
    assert_eq!(decomposed.status(b), unfolded.status(a));
    for index in 0..4 {
        assert_eq!(unfolded.accounted(index), decomposed.accounted(index), "accounting differs at {index}");
    }
    assert_eq!(unfolded.rendered(), decomposed.rendered());
    assert_eq!(unfolded.host.kernel.state().kernel_rev, decomposed.host.kernel.state().kernel_rev);
    assert_eq!(unfolded.host.kernel.state().commit_rev, decomposed.host.kernel.state().commit_rev);
}

#[test]
fn emission_positions_must_be_unique_but_anchors_need_not_be() {
    let mut fx = Fx::new(4);
    // Two blocks sharing their first source, each covering a different message.
    let view = fx.view();
    let left = part(vec![fx.at(view, 1), fx.at(view, 2)], "second message", 1);
    let right = part(vec![fx.at(view, 1), fx.at(view, 3)], "third message", 1);
    let d: Vec<Disposition> = fx.ids()
        .into_iter()
        .map(|m| {
            if m == fx.mid(2) {
                Disposition::cover(m, 0)
            } else if m == fx.mid(3) {
                Disposition::cover(m, 1)
            } else {
                Disposition::carry(m)
            }
        })
        .collect();
    let ops = vec![
        Op::Fold { sources: left.sources, children: Vec::new(), summary: left.summary, tier: left.tier },
        Op::Fold { sources: right.sources, children: Vec::new(), summary: right.summary, tier: right.tier },
    ];
    let created = fx.committed(view, ops, d);
    assert_eq!(fx.anchor(created[0]), fx.seq(1));
    assert_eq!(fx.anchor(created[0]), fx.anchor(created[1]));

    // Reference identity is provenance, not a claim on a position: two capabilities
    // carry the same anchor and both still resolve, because `validate_block_ref`
    // compares each block with its own provenance and consults no other block.
    for block in &created {
        let reference = fx.host.kernel.block_ref(*block).expect("an active block has a capability");
        assert_eq!(reference.anchor, fx.seq(1));
        assert_eq!(fx.host.kernel.validate_block_ref(&reference), Ok(*block));
    }

    let (verbatim, summaries) = fx.rendered();
    assert_eq!(verbatim, vec![(fx.mid(0), fx.seq(0)), (fx.mid(1), fx.seq(1))]);
    let at: Vec<Seq> = summaries.iter().map(|(_, at, _)| *at).collect();
    assert_eq!(at, vec![fx.seq(2), fx.seq(3)]);
    for (_, _, first_seq) in &summaries {
        assert_eq!(*first_seq, fx.seq(1));
    }
}

#[test]
fn a_second_generation_copy_reaches_through_a_part() {
    let mut fx = Fx::new(6);
    let left = fold_all(&mut fx, 1, 2, "left half", 1);
    let right = fold_all(&mut fx, 3, 4, "right half", 1);

    let view = fx.view();
    let d: Vec<Disposition> = fx.ids()
        .into_iter()
        .map(|m| {
            if (1..=4).any(|i| fx.mid(i) == m) {
                Disposition::cover(m, 0)
            } else {
                Disposition::carry(m)
            }
        })
        .collect();
    let ops = vec![Op::Fold { sources: Vec::new(), children: vec![left, right], summary: "both halves".to_string(), tier: 2 }];
    let rollup = fx.committed(view, ops, d)[0];

    let view = fx.view();
    let bref = fx.host.kernel.block_ref(rollup).unwrap();
    let parts = vec![copied(&fx, left, 2), copied(&fx, right, 2)];
    let parts = fx.committed(view, vec![Op::Decompose { block: bref, parts }], fx.carry_all());
    let (left_part, right_part) = (parts[0], parts[1]);

    // Roll the copies up, then copy the original halves *through* the parts.
    let view = fx.view();
    let d: Vec<Disposition> = fx.ids()
        .into_iter()
        .map(|m| {
            if (1..=4).any(|i| fx.mid(i) == m) {
                Disposition::cover(m, 0)
            } else {
                Disposition::carry(m)
            }
        })
        .collect();
    let ops = vec![Op::Fold {
        sources: Vec::new(),
        children: vec![left_part, right_part],
        summary: "both halves again".to_string(),
        tier: 3,
    }];
    let second = fx.committed(view, ops, d)[0];

    let view = fx.view();
    let bref = fx.host.kernel.block_ref(second).unwrap();
    // Both parts copy, so nothing re-attributes material the parts still hold;
    // the second generation reaches `left` through `left_part.copied`.
    let parts = vec![copied(&fx, left, 3), copied(&fx, right, 3)];
    let created = fx.committed(view, vec![Op::Decompose { block: bref, parts }], fx.carry_all());
    assert_eq!(fx.block(created[0]).copied, vec![left]);
    assert_eq!(fx.block(created[1]).copied, vec![right]);
    assert_eq!(fx.accounted(1).unwrap().cover, Some(created[0]));
    assert_eq!(fx.accounted(3).unwrap().cover, Some(created[1]));
}

#[test]
fn exclusion_closes_over_copy_edges() {
    let mut fx = Fx::new(6);
    let left = fold_all(&mut fx, 1, 2, "left half", 1);
    let right = fold_all(&mut fx, 3, 4, "right half", 1);

    let view = fx.view();
    let d: Vec<Disposition> = fx.ids()
        .into_iter()
        .map(|m| {
            if (1..=4).any(|i| fx.mid(i) == m) {
                Disposition::cover(m, 0)
            } else {
                Disposition::carry(m)
            }
        })
        .collect();
    let ops = vec![Op::Fold { sources: Vec::new(), children: vec![left, right], summary: "both halves".to_string(), tier: 2 }];
    let rollup = fx.committed(view, ops, d)[0];

    let view = fx.view();
    let bref = fx.host.kernel.block_ref(rollup).unwrap();
    let parts = vec![copied(&fx, right, 2), copied(&fx, left, 2)];
    let created = fx.committed(view, vec![Op::Decompose { block: bref, parts }], fx.carry_all());
    let (right_part, left_part) = (created[0], created[1]);

    // Excluding a message the copied block carries: the copy's provenance is the
    // copied block's provenance, so the copy must stop rendering with it.
    let view = fx.view();
    let message = fx.at(view, 3);
    let d: Vec<Disposition> = fx.ids()
        .into_iter()
        .map(|m| if m == fx.mid(3) { Disposition::omit(m, OmitReason::PolicyBudget) } else { Disposition::carry(m) })
        .collect();
    let ops = vec![
        Op::Exclude { message },
        Op::Unfold { block: fx.host.kernel.block_ref(right_part).unwrap() },
    ];
    fx.committed(view, ops, d);

    let (verbatim, summaries) = fx.rendered();
    assert!(!verbatim.iter().any(|(m, _)| *m == fx.mid(3)));
    assert!(!summaries.iter().any(|(b, _, _)| *b == right_part));
    assert!(summaries.iter().any(|(b, _, _)| *b == left_part));
    assert!(fx.host.kernel.state().excluded.contains(&fx.mid(3)));
}

#[test]
fn a_refused_decomposition_allocates_nothing() {
    let mut fx = Fx::new(6);
    let stranger = fold_all(&mut fx, 4, 5, "tail", 1);
    let rollup = fold_all(&mut fx, 1, 3, "head", 1);
    let before = fx.host.kernel.state().clone();

    let view = fx.view();
    let bref = fx.host.kernel.block_ref(rollup).unwrap();
    let parts = vec![part(vec![fx.at(view, 1)], "one", 2), copied(&fx, stranger, 2)];
    let err = fx.submit(view, vec![Op::Decompose { block: bref, parts }], fx.carry_all()).unwrap_err();
    assert!(matches!(fx.defect(err), Defect::CopyOutsideFrontier { .. }));

    // Nothing was consumed, retired or numbered by the refusal.
    assert_eq!(fx.status(rollup), BlockStatus::Active);
    assert_eq!(fx.host.kernel.state().next_block, before.next_block);
    assert_eq!(fx.host.kernel.state().kernel_rev, before.kernel_rev);
    assert_eq!(fx.host.kernel.state().blocks.len(), before.blocks.len());
}

#[test]
fn a_decomposed_state_survives_the_encoder_and_recovery() {
    let mut fx = Fx::new(6);
    let rollup = fold_all(&mut fx, 1, 4, "first four", 1);
    let view = fx.view();
    let bref = fx.host.kernel.block_ref(rollup).unwrap();
    let parts = vec![part(vec![fx.at(view, 1), fx.at(view, 2)], "one", 2), part(vec![fx.at(view, 3), fx.at(view, 4)], "two", 2)];
    let created = fx.committed(view, vec![Op::Decompose { block: bref, parts }], fx.carry_all());

    let bytes = encode_state(fx.host.kernel.state());
    let decoded = decode_state(&bytes).expect("canonical bytes decode");
    assert_eq!(encode_state(&decoded), bytes, "decoding is canonical");

    let recovered = Kernel::from_state(decoded).expect("recovery accepts a decomposed state");
    match recovered.state().blocks[&rollup].status {
        BlockStatus::Retired(Retirement::Decomposed { ref into }) => assert_eq!(*into, created),
        ref other => panic!("expected Decomposed, got {other:?}"),
    }
    assert_eq!(recovered.state().blocks[&created[0]].copied, Vec::<BlockId>::new());
    assert_eq!(
        recovered.render(&fx.h).unwrap().len(),
        fx.host.kernel.render(&fx.h).unwrap().len()
    );

    // The journal's own replay is the same state.
    let replayed: State = fx.host.log.recover().expect("the log replays");
    assert_eq!(encode_state(&replayed), bytes);
    Kernel::from_state(replayed).expect("replaying a decomposed commit recovers");
}

#[test]
fn the_frontier_variants_survive_the_encoder() {
    // Discriminates: the stage-4 variants are *encoded*, not merely accepted in
    // memory. `a_decomposed_state_survives_the_encoder_and_recovery` splits into
    // folding parts, so it writes `copy_of: None` and an empty `copied` list; and
    // every projection the suite otherwise persists is message-only, so the
    // summary slot has no round trip of its own.
    let mut fx = Fx::new(6);
    let left = fold_all(&mut fx, 1, 2, "left half", 1);
    let right = fold_all(&mut fx, 3, 4, "right half", 1);

    let view = fx.view();
    let d: Vec<Disposition> = fx
        .ids()
        .into_iter()
        .map(|m| {
            if (1..=4).any(|i| fx.mid(i) == m) {
                Disposition::cover(m, 0)
            } else {
                Disposition::carry(m)
            }
        })
        .collect();
    let ops = vec![Op::Fold {
        sources: Vec::new(),
        children: vec![left, right],
        summary: "both halves".to_string(),
        tier: 2,
    }];
    let rollup = fx.committed(view, ops, d)[0];

    let view = fx.view();
    let bref = fx.host.kernel.block_ref(rollup).expect("the rollup is active");
    let parts = vec![copied(&fx, right, 2), copied(&fx, left, 2)];
    let created = fx.committed(view, vec![Op::Decompose { block: bref, parts }], fx.carry_all());
    let copies = fx.host.kernel.state().clone();

    // A recorded projection that holds a summary slot: the branch no other
    // persisted state reaches, because the fold is committed after every view
    // the suite issues.
    let shown = fx.host.kernel.issue_render_view(&fx.h).expect("render view");
    assert!(
        shown.slots.iter().any(|slot| matches!(slot, RenderSlot::Summary { .. })),
        "the fixture is meant to project a summary"
    );
    let projected = fx.host.kernel.state().clone();

    let rows: [(&str, State); 2] = [
        ("a decomposition into copy parts", copies.clone()),
        ("a recorded projection with a summary slot", projected.clone()),
    ];
    for (label, state) in rows {
        let bytes = encode_state(&state);
        let decoded = decode_state(&bytes).unwrap_or_else(|err| panic!("{label}: canonical bytes decode: {err:?}"));
        assert_eq!(encode_state(&decoded), bytes, "{label}: decoding is canonical");
        assert_eq!(decoded, state, "{label}: every field survives the round trip");
        Kernel::from_state(decoded).unwrap_or_else(|err| panic!("{label}: recovery accepts the decoded state: {err:?}"));
    }

    // The rows are only discriminating if the branches they name carried data.
    assert_eq!(copies.blocks[&created[0]].copied, vec![right], "the copy edge was written");
    assert_eq!(copies.blocks[&created[1]].copied, vec![left], "and the other one");
    match &copies.blocks[&rollup].status {
        BlockStatus::Retired(Retirement::Decomposed { into }) => assert_eq!(into, &created),
        other => panic!("expected Decomposed, got {other:?}"),
    }
    let replayed = decode_state(&encode_state(&projected)).expect("the projection decodes");
    assert!(
        replayed.rendered[&shown.id].slots.iter().any(|slot| matches!(slot, RenderSlot::Summary { .. })),
        "the summary slot is what the round trip carried"
    );
}

#[test]
fn the_previous_payload_encoding_still_decodes() {
    let mut fx = Fx::new(4);
    let block = fold_all(&mut fx, 1, 2, "first two", 1);
    let state = fx.host.kernel.state().clone();

    let v1 = encode_state_v1(&state);
    let decoded = decode_state_v1(&v1).expect("the old encoding decodes as itself");
    assert_eq!(decoded, state);
    assert_eq!(decoded.blocks[&block].copied, Vec::<BlockId>::new());

    // The two encodings are distinguishable, never guessed.
    assert_ne!(encode_state(&state), v1);

    // A state written in the old encoding recovers under the same kernel.
    let rebuilt = Kernel::from_state(decoded).expect("an old state recovers");
    assert_eq!(rebuilt.state(), fx.host.kernel.state());
}

#[test]
fn reconciliation_drops_copies_with_what_they_copied() {
    let mut fx = Fx::new(6);
    let left = fold_all(&mut fx, 1, 2, "left half", 1);
    let right = fold_all(&mut fx, 3, 4, "right half", 1);

    let view = fx.view();
    let d: Vec<Disposition> = fx.ids()
        .into_iter()
        .map(|m| {
            if (1..=4).any(|i| fx.mid(i) == m) {
                Disposition::cover(m, 0)
            } else {
                Disposition::carry(m)
            }
        })
        .collect();
    let ops = vec![Op::Fold { sources: Vec::new(), children: vec![left, right], summary: "both halves".to_string(), tier: 2 }];
    let rollup = fx.committed(view, ops, d)[0];

    let view = fx.view();
    let bref = fx.host.kernel.block_ref(rollup).unwrap();
    let parts = vec![copied(&fx, left, 2), copied(&fx, right, 2)];
    let created = fx.committed(view, vec![Op::Decompose { block: bref, parts }], fx.carry_all());

    // The shape an operator most fears is a loop — the rollup is retired into parts
    // that copy the children it consumed — so recovery has to accept it before the
    // rewrite even happens.
    Kernel::from_state(fx.host.kernel.state().clone())
        .expect("a decomposition that copies its own retired children loads");
    assert_eq!(fx.status(left), BlockStatus::Retired(Retirement::Consumed(rollup)));
    assert_eq!(fx.status(rollup), BlockStatus::Retired(Retirement::Decomposed { into: created.clone() }));

    // Rewrite the copied material: everything that copies it must go with it.
    fx.rewrite(1, "message two, rewritten");
    let (outcome, _) = fx.host.reconcile().expect("reconciliation runs");
    let invalidated = match outcome {
        folder_core::kernel::Reconciliation::Reconciled { invalidated, .. } => invalidated,
        other => panic!("expected a reconciliation, got {other:?}"),
    };
    assert!(invalidated.contains(&created[0]), "the copy of the rewritten block drops");
    assert!(invalidated.contains(&rollup), "the rollup that replaced the copied block drops too");
}

#[test]
fn reconciliation_keeps_a_decomposition_whose_parts_survive() {
    let mut fx = Fx::new(6);
    let rollup = fold_all(&mut fx, 1, 4, "first four", 1);
    let view = fx.view();
    let bref = fx.host.kernel.block_ref(rollup).unwrap();
    let parts = vec![part(vec![fx.at(view, 1), fx.at(view, 2)], "one", 2), part(vec![fx.at(view, 3), fx.at(view, 4)], "two", 2)];
    let created = fx.committed(view, vec![Op::Decompose { block: bref, parts }], fx.carry_all());

    // A rewrite that leaves the decomposed provenance untouched drops nothing:
    // the first message is outside the parts' provenance.
    fx.rewrite(0, "lead-in, rewritten");
    let (outcome, _) = fx.host.reconcile().unwrap();
    match outcome {
        folder_core::kernel::Reconciliation::Reconciled { kept, .. } => {
            assert!(kept.contains(&created[0]));
            assert!(kept.contains(&created[1]));
        }
        other => panic!("expected a reconciliation, got {other:?}"),
    }
}

#[test]
fn carried_dispositions_follow_the_redistribution() {
    let mut fx = Fx::new(4);
    let rollup = fold_all(&mut fx, 1, 2, "first two", 1);
    let view = fx.view();
    let bref = fx.host.kernel.block_ref(rollup).unwrap();
    let parts = vec![part(vec![fx.at(view, 1)], "one", 2), part(vec![fx.at(view, 2)], "two", 2)];
    let created = fx.committed(view, vec![Op::Decompose { block: bref, parts }], fx.carry_all());

    // A carry inherits the accepted disposition *and* follows the split: the old
    // cover named the rollup, which no longer exists as a covering block.
    let first = fx.accounted(1).unwrap();
    assert_eq!(first.cover, Some(created[0]));
    assert!(!first.retain);
    let second = fx.accounted(2).unwrap();
    assert_eq!(second.cover, Some(created[1]));

    // A second decomposition of a part keeps working the same way.
    let view = fx.view();
    let bref = fx.host.kernel.block_ref(created[0]).unwrap();
    let parts = vec![part(vec![fx.at(view, 1)], "one again", 2)];
    let nested = fx.committed(view, vec![Op::Decompose { block: bref, parts }], fx.carry_all());
    assert_eq!(fx.accounted(1).unwrap().cover, Some(nested[0]));
    assert_eq!(fx.accounted(2).unwrap().cover, Some(created[1]));
}

#[test]
fn an_unaccounted_message_is_still_refused() {
    let mut fx = Fx::new(4);
    let rollup = fold_all(&mut fx, 1, 2, "first two", 1);
    let view = fx.view();
    let bref = fx.host.kernel.block_ref(rollup).unwrap();
    let parts = vec![part(vec![fx.at(view, 1), fx.at(view, 2)], "again", 2)];
    // Message 0 has no disposition and is not redistributed.
    let d: Vec<Disposition> = fx.ids().into_iter().map(Disposition::carry).filter(|x| x.msg != fx.mid(0)).collect();
    // `prepare` resolves the plan before the commit-time disposition check, so the
    // missing entry surfaces as the plan defect that it is.
    let err = fx.submit(view, vec![Op::Decompose { block: bref, parts }], d).unwrap_err();
    match fx.defect(err) {
        Defect::Unaccounted(msg) => assert_eq!(msg, fx.mid(0)),
        other => panic!("expected Unaccounted, got {other:?}"),
    }
}

#[test]
fn a_copy_part_cannot_also_declare_sources() {
    let mut fx = Fx::new(6);
    let left = fold_all(&mut fx, 1, 2, "left half", 1);
    let right = fold_all(&mut fx, 3, 4, "right half", 1);
    let view = fx.view();
    let d: Vec<Disposition> = fx.ids()
        .into_iter()
        .map(|m| {
            if (1..=4).any(|i| fx.mid(i) == m) {
                Disposition::cover(m, 0)
            } else {
                Disposition::carry(m)
            }
        })
        .collect();
    let ops = vec![Op::Fold { sources: Vec::new(), children: vec![left, right], summary: "both halves".to_string(), tier: 2 }];
    let rollup = fx.committed(view, ops, d)[0];

    let view = fx.view();
    let bref = fx.host.kernel.block_ref(rollup).unwrap();
    let mut bad = copied(&fx, left, 2);
    bad.sources = vec![fx.at(view, 1)];
    let err = fx.submit(view, vec![Op::Decompose { block: bref, parts: vec![bad] }], fx.carry_all()).unwrap_err();
    assert!(matches!(fx.defect(err), Defect::CopyWithSources { .. }));
}

#[test]
fn a_block_may_be_copied_by_two_generations() {
    let mut fx = Fx::new(6);
    let left = fold_all(&mut fx, 1, 2, "left half", 1);
    let right = fold_all(&mut fx, 3, 4, "right half", 1);

    let roll_up = |fx: &mut Fx, children: Vec<BlockId>, tier: u8, summary: &str| -> BlockId {
        let view = fx.view();
        let d: Vec<Disposition> = fx.ids()
            .into_iter()
            .map(|m| {
                if (1..=4).any(|i| fx.mid(i) == m) {
                    Disposition::cover(m, 0)
                } else {
                    Disposition::carry(m)
                }
            })
            .collect();
        let ops = vec![Op::Fold { sources: Vec::new(), children, summary: summary.to_string(), tier }];
        fx.committed(view, ops, d)[0]
    };

    let first = roll_up(&mut fx, vec![left, right], 2, "both halves");
    let view = fx.view();
    let bref = fx.host.kernel.block_ref(first).unwrap();
    let parts = vec![copied(&fx, left, 2), copied(&fx, right, 2)];
    let copies = fx.committed(view, vec![Op::Decompose { block: bref, parts }], fx.carry_all());

    let second = roll_up(&mut fx, copies.clone(), 3, "both halves again");
    let view = fx.view();
    let bref = fx.host.kernel.block_ref(second).unwrap();
    // The same block is copied a second time, in a later generation.
    let parts = vec![copied(&fx, left, 3), part(vec![fx.at(view, 3), fx.at(view, 4)], "right a third time", 3)];
    let third = fx.committed(view, vec![Op::Decompose { block: bref, parts }], fx.carry_all());
    assert_eq!(fx.block(third[0]).copied, vec![left]);
    assert_eq!(fx.block(copies[0]).copied, vec![left]);
    assert_eq!(fx.accounted(1).unwrap().cover, Some(third[0]));
}

/// Exclusion over `copy_of` has to be transitive, and transitivity only shows up once
/// a copy names another copy: the two-generation test above copies the *same*
/// original twice, which is a fan-out, not a chain. Here each hop copies the block
/// the previous hop produced, so the root's material is reachable from the tail only
/// through the middle, and reconciliation has to walk both edges before it can say
/// the material is gone.
#[test]
fn a_chain_of_copies_drops_with_the_material_at_its_root() {
    let mut fx = Fx::new(6);
    let left = fold_all(&mut fx, 0, 1, "left half", 1);
    let other = fold_all(&mut fx, 2, 3, "unrelated half", 1);

    let roll_up = |fx: &mut Fx, children: Vec<BlockId>, tier: u8, summary: &str| -> BlockId {
        let view = fx.view();
        let d = fx.carry_all();
        let ops = vec![Op::Fold { sources: Vec::new(), children, summary: summary.to_string(), tier }];
        fx.committed(view, ops, d)[0]
    };

    // left <- first <- second. A copy must name something inside the frontier of the
    // block being decomposed, so each hop is wrapped in a rollup over its source.
    let wrapped_left = roll_up(&mut fx, vec![left], 2, "left, rolled up");
    let view = fx.view();
    let d = fx.carry_all();
    let bref = fx.host.kernel.block_ref(wrapped_left).unwrap();
    let parts = vec![copied(&fx, left, 2)];
    let first = fx.committed(view, vec![Op::Decompose { block: bref, parts }], d)[0];

    let wrapped_copy = roll_up(&mut fx, vec![first], 3, "the copy, rolled up");
    let view = fx.view();
    let d = fx.carry_all();
    let bref = fx.host.kernel.block_ref(wrapped_copy).unwrap();
    let parts = vec![copied(&fx, first, 3)];
    let second = fx.committed(view, vec![Op::Decompose { block: bref, parts }], d)[0];

    // Each hop records one edge, and the tail reaches the original's material only
    // through the middle link.
    assert_eq!(fx.block(first).copied, vec![left], "the first hop copies the original");
    assert_eq!(fx.block(second).copied, vec![first], "the second hop copies the copy");
    assert!(fx.host.kernel.transitive_sources(second).contains(&fx.mid(0)));
    assert!(fx.host.kernel.transitive_sources(second).contains(&fx.mid(1)));
    assert_eq!(fx.accounted(0).unwrap().cover, Some(second));

    // Recovery accepts the chain as built, before the rewrite.
    Kernel::from_state(fx.host.kernel.state().clone()).expect("a chain of copies loads");

    // Rewrite the root's material. Every link drops in turn: the original because its
    // text changed, each copy because it names a block that dropped, each rollup
    // because the part that replaced it dropped.
    fx.rewrite(0, "message one, rewritten");
    let (outcome, _) = fx.host.reconcile().expect("reconciliation runs");
    let (kept, invalidated) = match outcome {
        folder_core::kernel::Reconciliation::Reconciled { kept, invalidated, .. } => (kept, invalidated),
        other => panic!("expected a reconciliation, got {other:?}"),
    };
    assert!(invalidated.contains(&left), "the rewritten original drops");
    assert!(invalidated.contains(&first), "the copy of the original is invalidated with it");
    assert!(invalidated.contains(&second), "the copy of the copy drops transitively");
    assert!(invalidated.contains(&wrapped_left), "the rollup that the first copy replaced drops");
    assert!(invalidated.contains(&wrapped_copy), "the rollup that the second copy replaced drops");
    assert_eq!(kept, vec![other], "material that copied nothing survives");

    // The chain's coverage is gone with it, and the unrelated block still covers its own.
    assert!(fx.accounted(0).is_none());
    assert!(fx.accounted(1).is_none());
    assert_eq!(fx.accounted(2).unwrap().cover, Some(other));
    assert_eq!(fx.accounted(3).unwrap().cover, Some(other));

    // The reconciled state is one recovery can adopt: nothing live names a dropped
    // block. The invalidated blocks stay in the table as tombstones, keeping the
    // names in their own provenance resolvable.
    let recovered = Kernel::from_state(fx.host.kernel.state().clone()).expect("the reconciled chain loads");
    assert_eq!(recovered.state().blocks.len(), 6, "nothing is deleted");
    assert!(recovered.state().blocks.contains_key(&other));
    assert!(recovered.state().blocks[&second].is_invalidated(), "the chain's tail is a tombstone");
    assert!(!recovered.state().blocks[&other].is_invalidated());
}

/// A block may reach one message by two declared edges: `check_overlap` exempts a block
/// named as a child, so a fold may declare a source that the block it consumes already
/// covers. That is an ordinary accepted state, and a full read of it must still describe
/// each message once — `covers` is a set, so the lines are one per message too.
#[test]
fn a_message_reached_by_two_edges_is_read_once() {
    let mut fx = Fx::new(3);
    let left = fold_all(&mut fx, 0, 1, "left half", 1);

    let view = fx.view();
    let first = fx.at(view, 0);
    let d = vec![
        Disposition::cover(fx.mid(0), 0),
        Disposition::cover(fx.mid(1), 0),
        Disposition::carry(fx.mid(2)),
    ];
    let parent = fx.committed(
        view,
        vec![Op::Fold {
            sources: vec![first],
            children: vec![left],
            summary: "the first message of the left half, named twice".to_string(),
            tier: 2,
        }],
        d,
    )[0];

    assert_eq!(fx.block(parent).sources.len(), 1, "the parent names one message of its own");
    assert_eq!(fx.block(parent).children, vec![left], "and consumes the block that also covers it");
    let read = retrieval::block(&fx.host.kernel, &fx.h, parent, Depth::Full).expect("the parent is active");
    assert_eq!(read.text(), "message 1\nmessage 2", "each message is described once, not once per edge");
    assert_eq!(read.covers, vec![fx.mid(0), fx.mid(1)]);
}

/// Two distinct messages may carry identical text. The read keys on identity, so both
/// survive: a text-keyed dedupe would silently drop one of them.
#[test]
fn two_messages_with_one_text_are_both_read() {
    let mut fx = Fx::new(2);
    fx.rewrite(0, "same words");
    fx.rewrite(1, "same words");
    // A rewrite opens an epoch; reconciliation re-binds the kernel to it. There are no
    // blocks yet, so nothing is invalidated.
    fx.host.reconcile().expect("the rewritten history reconciles");
    let block = fold_all(&mut fx, 0, 1, "two lines that read alike", 1);

    let read = retrieval::block(&fx.host.kernel, &fx.h, block, Depth::Full).expect("the block is active");
    assert_eq!(read.text(), "same words\nsame words", "identity, not text, decides what repeats");
    assert_eq!(read.covers.len(), 2);
}

/// A copy stands in for the block it copies, so a read of it is a read of that block at
/// the same depth: one tier up of a copy is one tier up of its target — the same lines,
/// the same covers, the same nesting — and the material `covers` reports is the material
/// the read returns. The target is normally retired into the rollup the decomposition
/// replaced, which is why the read cannot reach it as a consumed child and why it also
/// has no standalone read of its own: the copy edge is followed instead, and the copy is
/// the readable name for that material. The tier a read reports is the tier of the block
/// the caller named, so a copy reports its own.
#[test]
fn a_copy_is_readable_as_the_material_it_names() {
    let mut fx = Fx::new(4);
    let left = fold_all(&mut fx, 0, 1, "left half", 1);

    let view = fx.view();
    let d = fx.carry_all();
    let ops = vec![Op::Fold {
        sources: Vec::new(),
        children: vec![left],
        summary: "left, rolled up".to_string(),
        tier: 2,
    }];
    let wrapped = fx.committed(view, ops, d)[0];
    assert_eq!(fx.status(left), BlockStatus::Retired(Retirement::Consumed(wrapped)));

    let view = fx.view();
    let d = fx.carry_all();
    let bref = fx.host.kernel.block_ref(wrapped).unwrap();
    let parts = vec![copied(&fx, left, 2)];
    let copy = fx.committed(view, vec![Op::Decompose { block: bref, parts }], d)[0];
    assert_eq!(fx.block(copy).copied, vec![left]);
    assert_eq!(fx.accounted(0).unwrap().cover, Some(copy));

    // One tier up of a copy is one tier up of the block it copies: the copy edge is
    // transparent, so the read reaches the copied material itself rather than
    // summarising the block again.
    let one = retrieval::block(&fx.host.kernel, &fx.h, copy, Depth::OneTierUp).expect("the copy is active");
    assert_eq!(one.text(), "message 1\nmessage 2");
    assert_eq!(one.covers, vec![fx.mid(0), fx.mid(1)]);
    // The read reports the tier of the material the copy names, not the tier of the
    // wrapper that names it: the copy part sits at tier 2 above a tier-1 block, and
    // one tier up of the copy is one tier up of that block, tier included.
    assert_eq!(fx.block(copy).tier, 2, "the copy part sits above the block it copies");
    assert_eq!(one.tier, fx.block(left).tier, "a copy reports the tier of the material it names");
    // A retired target has no read of its own, so the copy is the only name for this
    // material: the equality above is with the material, not with a read the API
    // refuses to give.
    assert!(
        retrieval::block(&fx.host.kernel, &fx.h, left, Depth::OneTierUp).is_none(),
        "a retired block is provenance, not projection"
    );
    assert_eq!(
        one.covers,
        fx.host.kernel.transitive_sources(left).into_iter().collect::<Vec<_>>(),
        "the copy stands for exactly the material the copied block names"
    );

    // Full depth reaches the same material the copy's provenance names.
    let full = retrieval::block(&fx.host.kernel, &fx.h, copy, Depth::Full).expect("the copy is active");
    assert_eq!(full.text(), "message 1\nmessage 2");
    assert_eq!(full.covers, vec![fx.mid(0), fx.mid(1)]);
    assert_eq!(full.tier, fx.block(left).tier, "depth does not change the tier of the material");

    // What `inspect` advertises for a shown block, `search` must be able to honour:
    // the same material is found behind the copy's summary.
    let inspection = discovery::inspect(&fx.host.kernel, &fx.h, copy).expect("the copy is inspectable");
    assert_eq!(inspection.disclosure, discovery::Disclosure::Shown);
    assert_eq!(inspection.depths, vec![Depth::OneTierUp, Depth::Full]);
    let hits = discovery::search(&fx.host.kernel, &fx.h, &Query::behind_summary(copy, "message 1"))
        .expect("search runs");
    assert_eq!(hits.found.len(), 1, "the copy's material is behind its summary");
    assert_eq!(hits.found[0].text, "message 1\nmessage 2");
}

#[test]
fn a_copy_of_a_copy_reads_the_same_material_and_tier() {
    // Two independent copies of one block: the second copies the block the first
    // decomposition produced, so its wrapper tier is higher again. A read through
    // either must answer with the same material and the same tier, because both name
    // the block at the root of the chain.
    let mut fx = Fx::new(4);
    let left = fold_all(&mut fx, 0, 1, "left half", 1);
    let view = fx.view();
    let ops = vec![Op::Fold { sources: Vec::new(), children: vec![left], summary: "left, rolled up".to_string(), tier: 2 }];
    let wrapped = fx.committed(view, ops, fx.carry_all())[0];

    let view = fx.view();
    let bref = fx.host.kernel.block_ref(wrapped).unwrap();
    let first = fx.committed(view, vec![Op::Decompose { block: bref, parts: vec![copied(&fx, left, 2)] }], fx.carry_all())[0];
    // The second rollup consumes the first copy, so read it while it is still live.
    let one = retrieval::block(&fx.host.kernel, &fx.h, first, Depth::OneTierUp).expect("the first copy is active");

    let view = fx.view();
    let ops = vec![Op::Fold { sources: Vec::new(), children: vec![first], summary: "the copy, rolled up".to_string(), tier: 3 }];
    let second_rollup = fx.committed(view, ops, fx.carry_all())[0];

    let view = fx.view();
    let bref = fx.host.kernel.block_ref(second_rollup).unwrap();
    let second = fx.committed(view, vec![Op::Decompose { block: bref, parts: vec![copied(&fx, first, 3)] }], fx.carry_all())[0];

    let two = retrieval::block(&fx.host.kernel, &fx.h, second, Depth::OneTierUp).expect("the second copy is active");
    assert_eq!(one.text(), two.text(), "both copies name the same material");
    assert_eq!(one.covers, two.covers);
    assert_eq!(one.tier, two.tier, "both copies report the tier of the block at the root of the chain");
    assert_eq!(one.tier, fx.block(left).tier);
    assert_eq!(fx.block(second).tier, 3, "the second wrapper sits higher still");
}

#[test]
fn decomposing_a_block_the_proposal_also_unfolds_is_refused() {
    let mut fx = Fx::new(4);
    let rollup = fold_all(&mut fx, 1, 2, "first two", 1);
    let view = fx.view();
    let bref = fx.host.kernel.block_ref(rollup).unwrap();
    let parts = vec![part(vec![fx.at(view, 1), fx.at(view, 2)], "again", 2)];
    let ops = vec![
        Op::Decompose { block: bref, parts },
        Op::Unfold { block: fx.host.kernel.block_ref(rollup).unwrap() },
    ];
    let err = fx.submit(view, ops, fx.carry_all()).unwrap_err();
    assert!(matches!(fx.defect(err), Defect::ConflictingBlockOps(id) if id == rollup));
}

#[test]
fn history_helpers_keep_the_fixtures_honest() {
    // Guards the test harness itself: the maps the assertions read must be keyed
    // by the same messages the history holds.
    let fx = Fx::new(3);
    let ids: Vec<MsgId> = fx.ids();
    for (index, id) in ids.iter().enumerate() {
        assert_eq!(fx.mid(index), *id);
        assert_eq!(fx.seq(index), fx.h.get(*id).unwrap().seq);
    }
    let _: BTreeMap<MsgId, Disposition> = BTreeMap::new();
}

#[test]
fn several_exclusions_in_one_proposal_are_accepted_together() {
    // A caller that excludes a group names every member in the same proposal. The
    // group is atomic: the whole ledger lands or none of it does, and a block whose
    // provenance quotes an excluded identity must stop rendering in the same
    // transaction — here both carriers are unfolded with their own refs.
    let mut fx = Fx::new(6);
    let left = fold_all(&mut fx, 1, 2, "first pair", 1);
    let right = fold_all(&mut fx, 3, 4, "second pair", 1);
    assert_eq!(fx.status(left), BlockStatus::Active);
    assert_eq!(fx.status(right), BlockStatus::Active);

    let view = fx.view();
    let first = fx.at(view, 1);
    let second = fx.at(view, 4);
    let left_ref = fx.host.kernel.block_ref(left).expect("left ref");
    let right_ref = fx.host.kernel.block_ref(right).expect("right ref");
    let d: Vec<Disposition> = fx
        .ids()
        .into_iter()
        .map(|m| {
            if m == fx.mid(1) || m == fx.mid(4) {
                Disposition::omit(m, OmitReason::PolicyBudget)
            } else {
                Disposition::carry(m)
            }
        })
        .collect();
    let ops = vec![
        Op::Unfold { block: left_ref },
        Op::Exclude { message: first },
        Op::Exclude { message: second },
        Op::Unfold { block: right_ref },
    ];
    fx.committed(view, ops, d);

    assert_eq!(fx.host.kernel.state().excluded, BTreeSet::from([fx.mid(1), fx.mid(4)]));
    assert_eq!(fx.status(left), BlockStatus::Retired(Retirement::Unfolded));
    assert_eq!(fx.status(right), BlockStatus::Retired(Retirement::Unfolded));
    let (verbatim, summaries) = fx.rendered();
    assert!(!verbatim.iter().any(|(m, _)| *m == fx.mid(1) || *m == fx.mid(4)), "excluded material never prints");
    assert!(summaries.is_empty(), "the unfolded carriers no longer summarise anything");
    assert!(verbatim.iter().any(|(m, _)| *m == fx.mid(2)), "the sibling of an excluded message still prints");
    assert!(fx.host.kernel.transitive_sources(left).contains(&fx.mid(1)));
    assert!(fx.host.kernel.transitive_sources(right).contains(&fx.mid(4)));
}

#[test]
fn an_exclusion_that_would_strand_a_block_is_refused_and_publishes_nothing() {
    let mut fx = Fx::new(4);
    let left = fold_all(&mut fx, 0, 1, "left half", 1);
    let _right = fold_all(&mut fx, 2, 3, "right half", 1);

    // Issuing the view is itself a kernel write (the view is recorded), so the
    // pre-attempt snapshot is taken after it: what the refused commit must leave
    // untouched is the state as the caller actually saw it.
    let view2 = fx.view();
    let before = fx.host.kernel.state().clone();
    let mut d = fx.carry_all();
    d[1] = Disposition::omit(fx.mid(1), OmitReason::PolicyBudget);
    let err = fx
        .submit(view2, vec![Op::Exclude { message: fx.at(view2, 1) }], d)
        .expect_err("a block that still summarises an excluded identity cannot stand");

    match err {
        HostError::Rejected(Fault::Projection(ProjectionError::ExcludedProvenance { block, msg })) => {
            assert_eq!(block, left);
            assert_eq!(msg, fx.mid(1));
        }
        other => panic!("expected an excluded-provenance refusal, got {other:?}"),
    }

    // The refusal happened after publication, so the state the caller sees must be
    // the one it had before the attempt — no revision advanced, no exclusion kept.
    assert_eq!(fx.host.kernel.state(), &before);
    assert!(fx.host.kernel.state().excluded.is_empty());
    assert_eq!(fx.host.log.last_commit_rev(), Some(before.commit_rev));
}

/// Invalidation retires a block in place instead of deleting it, so a name that
/// points at it stays resolvable. The representative case for finding R1: a block
/// B′ whose own provenance is untouched and which copies or consumes nothing that
/// was invalidated survives, while the block that produced the rewritten material
/// and everything downstream of it becomes a tombstone.
#[test]
fn b_prime_survives_a_rewrite_that_invalidates_its_producer() {
    let mut fx = Fx::new(6);
    let producer = fold_all(&mut fx, 0, 1, "the producer", 1);
    let b_prime = fold_all(&mut fx, 2, 3, "b prime", 1);

    let view = fx.view();
    let d = fx.carry_all();
    let ops = vec![Op::Fold {
        sources: Vec::new(),
        children: vec![producer],
        summary: "the producer, rolled up".to_string(),
        tier: 2,
    }];
    let top = fx.committed(view, ops, d)[0];
    assert_eq!(fx.status(producer), BlockStatus::Retired(Retirement::Consumed(top)));

    // The producer's material changes. It is invalidated by its own provenance, and
    // the rollup that consumed it is invalidated through the consumption edge.
    fx.rewrite(0, "message one, rewritten");
    let (outcome, _) = fx.host.reconcile().expect("reconciliation runs");
    let (kept, invalidated) = match outcome {
        folder_core::kernel::Reconciliation::Reconciled { kept, invalidated, .. } => (kept, invalidated),
        other => panic!("expected a reconciliation, got {other:?}"),
    };
    assert!(invalidated.contains(&producer), "the producer's own provenance changed");
    assert!(invalidated.contains(&top), "the rollup consumed the invalidated producer");
    assert_eq!(kept, vec![b_prime], "B′ depends on nothing that was invalidated");

    // B′ is still live, still covers its own material, and is still addressable.
    assert!(fx.block(b_prime).is_active());
    assert_eq!(fx.accounted(2).unwrap().cover, Some(b_prime));
    assert_eq!(fx.accounted(3).unwrap().cover, Some(b_prime));
    assert!(fx.host.kernel.block_ref(b_prime).is_some(), "a live block keeps its reference");

    // The invalidated pair is retired, not removed: nothing in the table vanished,
    // and the recovery gate accepts the state with both tombstones in it.
    assert_eq!(fx.host.kernel.state().blocks.len(), 3, "no block was deleted");
    assert!(fx.block(producer).is_invalidated());
    assert!(fx.block(top).is_invalidated());
    assert!(fx.host.kernel.block_ref(producer).is_none(), "a tombstone is not addressable");
    let recovered = Kernel::from_state(fx.host.kernel.state().clone()).expect("tombstones load");
    assert_eq!(recovered.state().blocks.len(), 3);
}

/// Retiring rather than deleting is what makes an ordinary retired intermediate
/// legal inside a live block's provenance: the child was consumed, not invalidated,
/// and a surviving parent may keep naming it.
#[test]
fn a_live_block_may_name_a_retired_intermediate() {
    let mut fx = Fx::new(6);
    let left = fold_all(&mut fx, 0, 1, "left half", 1);
    let right = fold_all(&mut fx, 2, 3, "right half", 1);

    let view = fx.view();
    let d = fx.carry_all();
    let ops = vec![Op::Fold {
        sources: Vec::new(),
        children: vec![left, right],
        summary: "both halves".to_string(),
        tier: 2,
    }];
    let rollup = fx.committed(view, ops, d)[0];

    // A rewrite elsewhere leaves every source of both halves untouched.
    fx.rewrite(4, "message five, rewritten");
    let (outcome, _) = fx.host.reconcile().expect("reconciliation runs");
    let invalidated = match outcome {
        folder_core::kernel::Reconciliation::Reconciled { invalidated, .. } => invalidated,
        other => panic!("expected a reconciliation, got {other:?}"),
    };
    assert!(invalidated.is_empty(), "nothing depended on the rewritten message yet");

    assert!(fx.block(rollup).is_active());
    assert_eq!(
        fx.block(rollup).children,
        vec![left, right],
        "the live parent keeps naming the children it consumed"
    );
    assert_eq!(fx.status(left), BlockStatus::Retired(Retirement::Consumed(rollup)));
    assert_eq!(fx.status(right), BlockStatus::Retired(Retirement::Consumed(rollup)));
    Kernel::from_state(fx.host.kernel.state().clone()).expect("retired intermediates are legal provenance");
}

/// The negative case for the same rule: a *live* block may not name an invalidated
/// block. Invalidation cascades, so this state can only be forged, and the recovery
/// gate must refuse it rather than adopt a live block whose provenance is a
/// tombstone.
#[test]
fn recovery_refuses_a_live_block_that_names_an_invalidated_block() {
    let mut fx = Fx::new(4);
    let left = fold_all(&mut fx, 0, 1, "left half", 1);

    let view = fx.view();
    let d = fx.carry_all();
    let ops = vec![Op::Fold {
        sources: Vec::new(),
        children: vec![left],
        summary: "left, rolled up".to_string(),
        tier: 2,
    }];
    let rollup = fx.committed(view, ops, d)[0];
    Kernel::from_state(fx.host.kernel.state().clone()).expect("the accepted state loads");

    let mut forged = fx.host.kernel.state().clone();
    forged.blocks.get_mut(&left).expect("the child is in the table").status =
        BlockStatus::Retired(Retirement::Invalidated);
    match Kernel::from_state(forged) {
        Err(Fault::Defect(Defect::DependsOnInvalidated { block, dependency })) => {
            assert_eq!(block, rollup);
            assert_eq!(dependency, left);
        }
        other => panic!("expected a dependency-on-invalidated refusal, got {other:?}"),
    }
}

/// Invalidation cascades through `copied` and `consumed` edges only, and it reaches
/// both kinds of dependent: the rollup the copy replaced, and the copy itself. A
/// block with no such edge to the invalidated material survives untouched.
#[test]
fn a_copy_of_an_invalidated_block_is_invalidated() {
    let mut fx = Fx::new(6);
    let left = fold_all(&mut fx, 0, 1, "left half", 1);
    let other = fold_all(&mut fx, 2, 3, "other half", 1);

    let roll_up = |fx: &mut Fx, children: Vec<BlockId>, tier: u8, summary: &str| -> BlockId {
        let view = fx.view();
        let d = fx.carry_all();
        let ops = vec![Op::Fold { sources: Vec::new(), children, summary: summary.to_string(), tier }];
        fx.committed(view, ops, d)[0]
    };

    let wrapped_left = roll_up(&mut fx, vec![left], 2, "left, rolled up");
    let view = fx.view();
    let d = fx.carry_all();
    let bref = fx.host.kernel.block_ref(wrapped_left).unwrap();
    let left_copy = fx.committed(view, vec![Op::Decompose { block: bref, parts: vec![copied(&fx, left, 2)] }], d)[0];

    let wrapped_other = roll_up(&mut fx, vec![other], 2, "other, rolled up");
    let view = fx.view();
    let d = fx.carry_all();
    let bref = fx.host.kernel.block_ref(wrapped_other).unwrap();
    let other_copy = fx.committed(view, vec![Op::Decompose { block: bref, parts: vec![copied(&fx, other, 2)] }], d)[0];

    // The copied material changes: the original is invalid by provenance, the copy by
    // its copy edge, and the rollup the copy replaced by its decomposed parts.
    fx.rewrite(0, "message one, rewritten");
    let (outcome, _) = fx.host.reconcile().expect("reconciliation runs");
    let (kept, invalidated) = match outcome {
        folder_core::kernel::Reconciliation::Reconciled { kept, invalidated, .. } => (kept, invalidated),
        other => panic!("expected a reconciliation, got {other:?}"),
    };
    assert!(invalidated.contains(&left));
    assert!(invalidated.contains(&left_copy), "the copy is invalidated with what it copied");
    assert!(invalidated.contains(&wrapped_left), "the rollup the copy replaced is invalidated with the part");
    assert!(!invalidated.contains(&other), "the untouched original survives");
    assert!(!invalidated.contains(&other_copy), "a copy of untouched material survives");
    assert_eq!(kept, vec![other, wrapped_other, other_copy], "only the unaffected chain stays live");

    assert!(fx.block(left_copy).is_invalidated());
    assert!(fx.block(other_copy).is_active());
    assert_eq!(fx.accounted(2).unwrap().cover, Some(other_copy));
    Kernel::from_state(fx.host.kernel.state().clone()).expect("the reconciled state loads");
}

/// A copy stands for the block it copies, so it has to reuse that block's summary
/// text. Discarding a caller-supplied summary silently would be worse than refusing
/// it, so the refusal is explicit.
#[test]
fn a_copy_must_reuse_the_summary_of_the_block_it_copies() {
    let mut fx = Fx::new(4);
    let left = fold_all(&mut fx, 0, 1, "left half", 1);

    let view = fx.view();
    let d = fx.carry_all();
    let ops = vec![Op::Fold {
        sources: Vec::new(),
        children: vec![left],
        summary: "left, rolled up".to_string(),
        tier: 2,
    }];
    let wrapped = fx.committed(view, ops, d)[0];

    let view = fx.view();
    let bref = fx.host.kernel.block_ref(wrapped).unwrap();
    let parts = vec![copy_part(left, "a summary of its own", 2)];
    let err = fx.submit(view, vec![Op::Decompose { block: bref, parts }], fx.carry_all()).unwrap_err();
    match fx.defect(err) {
        Defect::CopySummaryDiffers { block, .. } => assert_eq!(block, left),
        other => panic!("expected a copy-summary refusal, got {other:?}"),
    }
    // Nothing was allocated by the refused proposal.
    assert_eq!(fx.host.kernel.state().blocks.len(), 2, "the rollup and the block it consumed");
}

/// Invalidity is durable: a second reconciliation reports the tombstones it already
/// had as *already* invalidated, not as newly so, and never revives them.
#[test]
fn a_second_reconciliation_reports_nothing_newly_invalidated() {
    let mut fx = Fx::new(6);
    let left = fold_all(&mut fx, 0, 1, "left half", 1);
    let other = fold_all(&mut fx, 2, 3, "other half", 1);

    fx.rewrite(0, "message one, rewritten");
    let (outcome, _) = fx.host.reconcile().expect("reconciliation runs");
    let invalidated = match outcome {
        folder_core::kernel::Reconciliation::Reconciled { invalidated, .. } => invalidated,
        other => panic!("expected a reconciliation, got {other:?}"),
    };
    assert_eq!(invalidated, vec![left], "the block over the rewritten message is newly invalid");

    fx.rewrite(4, "message five, rewritten");
    let (outcome, _) = fx.host.reconcile().expect("reconciliation runs again");
    let (kept, invalidated) = match outcome {
        folder_core::kernel::Reconciliation::Reconciled { kept, invalidated, .. } => (kept, invalidated),
        other => panic!("expected a reconciliation, got {other:?}"),
    };
    assert!(invalidated.is_empty(), "a tombstone is already invalid, not newly so");
    assert_eq!(kept, vec![other], "the tombstone is not kept and not revived");
    assert!(fx.block(left).is_invalidated());
    assert!(fx.block(other).is_active());
    Kernel::from_state(fx.host.kernel.state().clone()).expect("the second pass loads");
}

/// The dependency rule is not limited to live blocks. A consumed child vouches for the
/// block that consumed it, so if that block was invalidated the child cannot remain a
/// valid retirement record: the same rewrite that invalidated the consumer would have
/// invalidated the child. Only a forged state can hold this, and recovery refuses it.
#[test]
fn recovery_refuses_a_retired_block_that_names_an_invalidated_parent() {
    let mut fx = Fx::new(4);
    let left = fold_all(&mut fx, 0, 1, "left half", 1);

    let view = fx.view();
    let d = fx.carry_all();
    let rollup = fx.committed(
        view,
        vec![Op::Fold {
            sources: Vec::new(),
            children: vec![left],
            summary: "left, rolled up".to_string(),
            tier: 2,
        }],
        d,
    )[0];
    assert_eq!(
        fx.status(left),
        BlockStatus::Retired(Retirement::Consumed(rollup)),
        "the child records its consumer"
    );
    Kernel::from_state(fx.host.kernel.state().clone()).expect("the accepted state loads");

    let mut forged = fx.host.kernel.state().clone();
    forged.blocks.get_mut(&rollup).expect("the consumer is in the table").status =
        BlockStatus::Retired(Retirement::Invalidated);
    match Kernel::from_state(forged) {
        Err(Fault::Defect(Defect::DependsOnInvalidated { block, dependency })) => {
            assert_eq!(block, left, "the consumer's invalidated name reaches the child");
            assert_eq!(dependency, rollup);
        }
        other => panic!("expected a dependency-on-invalidated refusal, got {other:?}"),
    }
}

/// A retired copy keeps its copy edge, so an invalidated copy target must be refused
/// there too, even though the copy itself never renders again.
#[test]
fn recovery_refuses_a_retired_copy_that_names_an_invalidated_block() {
    let mut fx = Fx::new(4);
    let left = fold_all(&mut fx, 0, 1, "left half", 1);

    let view = fx.view();
    let d = fx.carry_all();
    let wrapped = fx.committed(
        view,
        vec![Op::Fold {
            sources: Vec::new(),
            children: vec![left],
            summary: "left, rolled up".to_string(),
            tier: 2,
        }],
        d,
    )[0];
    let view = fx.view();
    let d = fx.carry_all();
    let copy = fx.committed(
        view,
        vec![Op::Decompose {
            block: fx.host.kernel.block_ref(wrapped).expect("the rollup is active"),
            parts: vec![copied(&fx, left, 2)],
        }],
        d,
    )[0];
    assert_eq!(fx.block(copy).copied, vec![left], "the copy names what it copies");

    // Invalidate the copy target and every consumer of it, leaving the copy as the one
    // surviving block that still names the tombstone.
    let mut forged = fx.host.kernel.state().clone();
    forged.blocks.get_mut(&left).expect("the copy target is in the table").status =
        BlockStatus::Retired(Retirement::Invalidated);
    forged.blocks.get_mut(&wrapped).expect("the rollup is in the table").status =
        BlockStatus::Retired(Retirement::Invalidated);
    forged.blocks.get_mut(&copy).expect("the copy is in the table").status =
        BlockStatus::Retired(Retirement::Unfolded);
    match Kernel::from_state(forged) {
        Err(Fault::Defect(Defect::DependsOnInvalidated { block, dependency })) => {
            assert_eq!(block, copy);
            assert_eq!(dependency, left);
        }
        other => panic!("expected a dependency-on-invalidated refusal, got {other:?}"),
    }
}

/// The control: ordinary retirement is not invalidity. A valid state that holds a
/// tombstone elsewhere still loads with its retired intermediates intact — the child
/// names the block that consumed it and that block is alive.
#[test]
fn recovery_accepts_retired_intermediates_whose_dependencies_are_valid() {
    let mut fx = Fx::new(6);
    let left = fold_all(&mut fx, 0, 1, "left half", 1);
    let other = fold_all(&mut fx, 2, 3, "other half", 1);

    let view = fx.view();
    let d = fx.carry_all();
    let rollup = fx.committed(
        view,
        vec![Op::Fold {
            sources: Vec::new(),
            children: vec![left],
            summary: "left, rolled up".to_string(),
            tier: 2,
        }],
        d,
    )[0];

    fx.rewrite(2, "message three, rewritten");
    let (outcome, _) = fx.host.reconcile().expect("reconciliation runs");
    let invalidated = match outcome {
        folder_core::kernel::Reconciliation::Reconciled { invalidated, .. } => invalidated,
        other => panic!("expected a reconciliation, got {other:?}"),
    };
    assert_eq!(invalidated, vec![other], "only the rewritten block is invalidated");
    assert_eq!(
        fx.status(left),
        BlockStatus::Retired(Retirement::Consumed(rollup)),
        "the intermediate is still only retired"
    );
    assert!(!fx.block(left).is_invalidated());
    Kernel::from_state(fx.host.kernel.state().clone())
        .expect("a retirement whose consumer survives is legal provenance");
}

/// A copy stands for exactly one block. `resolve_part` refuses a frontier part that
/// copies and also names sources or children, and the shape is checked again when a
/// durable state is loaded: provenance is frozen when a block is allocated, so a
/// stored block holding both edges cannot be one that acceptance produced.
#[test]
fn recovery_refuses_a_block_that_copies_and_names_material() {
    let mut fx = Fx::new(4);
    let left = fold_all(&mut fx, 0, 1, "left half", 1);

    let view = fx.view();
    let d = fx.carry_all();
    let rollup = fx.committed(
        view,
        vec![Op::Fold {
            sources: Vec::new(),
            children: vec![left],
            summary: "left, rolled up".to_string(),
            tier: 2,
        }],
        d,
    )[0];

    let view = fx.view();
    let d = fx.carry_all();
    let copy = fx.committed(
        view,
        vec![Op::Decompose {
            block: fx.host.kernel.block_ref(rollup).expect("the rollup is addressable"),
            parts: vec![copied(&fx, left, 2)],
        }],
        d,
    )[0];
    assert_eq!(fx.block(copy).copied, vec![left], "the part copies the left half");
    Kernel::from_state(fx.host.kernel.state().clone()).expect("a copy-only block loads");

    let mut forged = fx.host.kernel.state().clone();
    forged.blocks.get_mut(&copy).expect("the copy is retained").children.push(left);

    match Kernel::from_state(forged) {
        Err(Fault::Defect(Defect::CopyWithSources { op, part })) => {
            assert_eq!((op, part), (0, 0), "a load-time refusal names no operation");
        }
        other => panic!("expected a copy-shape refusal, got {other:?}"),
    }
}

/// Declared sources are a span of the history in order, which is what every fold,
/// range and frontier part names. A stored block whose sources run backwards could
/// not have been produced by acceptance, and nothing a later rewrite does can put it
/// right: the list is frozen when the block is allocated.
#[test]
fn recovery_refuses_sources_out_of_order() {
    let mut fx = Fx::new(4);
    let folded = fold_all(&mut fx, 0, 2, "the first three", 1);
    assert_eq!(fx.block(folded).sources.len(), 3, "the fold names three messages");
    Kernel::from_state(fx.host.kernel.state().clone()).expect("a fold in order loads");

    let mut forged = fx.host.kernel.state().clone();
    let sources = &mut forged.blocks.get_mut(&folded).expect("the fold is retained").sources;
    sources.swap(0, 2);

    match Kernel::from_state(forged) {
        Err(Fault::Defect(Defect::SourceOrder { op })) => {
            assert_eq!(op, 0, "a load-time refusal names no operation");
        }
        other => panic!("expected an order refusal, got {other:?}"),
    }
}

/// A block is consumed by at most one parent. Acceptance enforces it twice over — the
/// `consumed` map refuses a second consumption inside one proposal (`DuplicateChild`),
/// and across proposals the first commit retires the child so a later fold is refused as
/// `RetiredChild` — so two live parents naming one retired child is a forged shape.
/// Recovery reads the same rule back from the record: `children` lists are recorded, and
/// nothing legitimate names one block twice.
#[test]
fn recovery_refuses_a_block_consumed_by_two_parents() {
    let mut fx = Fx::new(4);
    let left = fold_all(&mut fx, 0, 1, "left half", 1);
    let other = fold_all(&mut fx, 2, 3, "other half", 1);
    let view = fx.view();
    let rollup = fx.committed(
        view,
        vec![Op::Fold {
            sources: Vec::new(),
            children: vec![left],
            summary: "left, rolled up".to_string(),
            tier: 2,
        }],
        fx.carry_all(),
    )[0];
    let view = fx.view();
    let second = fx.committed(
        view,
        vec![Op::Fold {
            sources: Vec::new(),
            children: vec![other],
            summary: "other, rolled up".to_string(),
            tier: 2,
        }],
        fx.carry_all(),
    )[0];
    assert_eq!(fx.status(left), BlockStatus::Retired(Retirement::Consumed(rollup)));
    Kernel::from_state(fx.host.kernel.state().clone()).expect("one consumer loads");

    let mut forged = fx.host.kernel.state().clone();
    forged.blocks.get_mut(&second).expect("the second rollup is retained").children.push(left);

    match Kernel::from_state(forged) {
        Err(Fault::Defect(Defect::DoubleConsumption { block, first, second: other })) => {
            assert_eq!(block, left, "the child consumed twice");
            assert_eq!((first, other), (rollup, second), "both consumers, in id order");
        }
        other => panic!("expected a double-consumption refusal, got {other:?}"),
    }
}

/// A child is consumed when its parent is allocated, and no transition returns a block to
/// the live projection, so a retired parent naming a live child cannot come out of
/// acceptance. The legitimate case — parent and child retired together by the same
/// invalidation — must still load, and so must a child that was later unfolded, which is
/// retired rather than live.
#[test]
fn recovery_refuses_a_live_child_under_a_retired_parent() {
    let mut fx = Fx::new(4);
    let left = fold_all(&mut fx, 0, 1, "left half", 1);
    let view = fx.view();
    let rollup = fx.committed(
        view,
        vec![Op::Fold {
            sources: Vec::new(),
            children: vec![left],
            summary: "left, rolled up".to_string(),
            tier: 2,
        }],
        fx.carry_all(),
    )[0];
    fx.rewrite(0, "message one, rewritten");
    let (outcome, _) = fx.host.reconcile().expect("reconciliation runs");
    match outcome {
        folder_core::kernel::Reconciliation::Reconciled { invalidated, .. } => {
            assert!(invalidated.contains(&left), "the child is invalidated with its parent");
            assert!(invalidated.contains(&rollup), "the parent is invalidated");
        }
        other => panic!("expected a reconciliation, got {other:?}"),
    }
    Kernel::from_state(fx.host.kernel.state().clone()).expect("both tombstones load");

    let mut forged = fx.host.kernel.state().clone();
    forged.blocks.get_mut(&left).expect("the child is retained").status = BlockStatus::Active;

    match Kernel::from_state(forged) {
        Err(Fault::Defect(Defect::LiveChild { block, parent })) => {
            assert_eq!(block, left, "the child that was forged live");
            assert_eq!(parent, rollup, "the retired parent that names it");
        }
        other => panic!("expected a live-child refusal, got {other:?}"),
    }
}

/// A tombstone keeps the epoch it was written in, so a proposal made in the current
/// epoch cannot reach it at all: `resolve_part` refuses a copy source whose block
/// carries a foreign epoch before it ever asks whether the source is in the frontier.
/// This is the guard that makes "never copied" true without an invalidity test on the
/// copy path.
#[test]
fn recovery_refuses_a_view_filed_under_another_id() {
    let mut fx = Fx::new(2);
    let named = fx.view();
    let mislaid = ViewId(named.0 + 100);
    let mut forged = fx.host.kernel.state().clone();
    forged.views.get_mut(&named).expect("the view is retained").id = mislaid;

    match Kernel::from_state(forged) {
        Err(Fault::Defect(Defect::PresentationKeyMismatch { key, embedded })) => {
            assert_eq!((key, embedded), (named, mislaid), "the filing key and the embedded id are both reported");
        }
        other => panic!("expected a presentation-key refusal, got {other:?}"),
    }
}

#[test]
fn recovery_refuses_a_projection_filed_under_another_id() {
    let mut fx = Fx::new(2);
    let projected = fx.host.kernel.issue_render_view(&fx.h).expect("a projection is issued");
    let key = projected.id;
    let mislaid = ViewId(key.0 + 100);
    let mut forged = fx.host.kernel.state().clone();
    forged.rendered.get_mut(&key).expect("the projection is retained").id = mislaid;

    match Kernel::from_state(forged) {
        Err(Fault::Defect(Defect::PresentationKeyMismatch { key, embedded })) => {
            assert_eq!((key, embedded), (projected.id, mislaid), "a projection is addressed by the same key rule");
        }
        other => panic!("expected a presentation-key refusal, got {other:?}"),
    }
}

#[test]
fn a_copy_of_an_invalidated_block_is_refused_as_foreign() {
    let mut fx = Fx::new(4);
    let left = fold_all(&mut fx, 0, 1, "left half", 1);
    let other = fold_all(&mut fx, 2, 3, "other half", 1);
    let view = fx.view();
    let d = fx.carry_all();
    let wrapped = fx.committed(
        view,
        vec![Op::Fold {
            sources: Vec::new(),
            children: vec![left],
            summary: "left, rolled up".to_string(),
            tier: 2,
        }],
        d,
    )[0];

    fx.rewrite(0, "message one, rewritten");
    let (outcome, _) = fx.host.reconcile().expect("reconciliation runs");
    match outcome {
        folder_core::kernel::Reconciliation::Reconciled { invalidated, .. } => {
            assert!(invalidated.contains(&left) && invalidated.contains(&wrapped));
        }
        other => panic!("expected a reconciliation, got {other:?}"),
    }
    assert!(fx.block(left).is_invalidated(), "the copied block is a tombstone");

    // `other` is still active and holds the current epoch; the tombstone does not.
    let view2 = fx.view();
    let target = fx.host.kernel.block_ref(other).expect("other is active");
    let d = fx.carry_all();
    let err = fx
        .submit(
            view2,
            vec![Op::Decompose { block: target, parts: vec![copied(&fx, left, 2)] }],
            d,
        )
        .expect_err("a tombstone cannot be copied");

    match fx.defect(err) {
        Defect::ForeignDependency { dependency, epoch, .. } => {
            assert_eq!(dependency, left);
            assert!(epoch < fx.host.kernel.state().epoch, "the tombstone kept its own epoch");
        }
        other => panic!("expected a foreign-dependency refusal, got {other:?}"),
    }
}

/// A cover naming a tombstone is refused at load. Reconciliation withdraws such a
/// cover itself, so only a forged durable state can carry one — exactly the state
/// recovery must not adopt.
#[test]
fn recovery_refuses_a_cover_on_an_invalidated_block() {
    let mut fx = Fx::new(4);
    let left = fold_all(&mut fx, 0, 1, "left half", 1);
    let _other = fold_all(&mut fx, 2, 3, "other half", 1);
    fx.rewrite(0, "message one, rewritten");
    fx.host.reconcile().expect("reconciliation runs");
    assert!(fx.block(left).is_invalidated());

    let msg = fx.mid(0);
    let mut forged = fx.host.kernel.state().clone();
    let entry = forged
        .accounting
        .entry(msg)
        .or_insert(Accounted { retain: true, cover: None, omit: None });
    assert_eq!(entry.cover, None, "reconciliation withdrew the cover");
    entry.cover = Some(left);

    // The tombstone keeps the epoch it was written in, so the epoch check fires
    // before the retirement check: a cover naming it is dangling, not merely stale.
    match Kernel::from_state(forged.clone()) {
        Err(Fault::Projection(ProjectionError::DanglingCover { msg: covered, block })) => {
            assert_eq!(covered, msg);
            assert_eq!(block, left);
        }
        other => panic!("expected a dangling-cover refusal, got {other:?}"),
    }

    // Re-stamping the tombstone into the current epoch does not rescue the cover:
    // the block is retired, and a cover may only name a block that is live.
    let mut restamped = forged;
    let epoch = restamped.epoch;
    if let Some(block) = restamped.blocks.get_mut(&left) {
        block.epoch = epoch;
    }
    match Kernel::from_state(restamped) {
        Err(Fault::Projection(ProjectionError::CoverOnRetiredBlock { msg: covered, block })) => {
            assert_eq!(covered, msg);
            assert_eq!(block, left);
        }
        other => panic!("expected a cover-on-retired-block refusal, got {other:?}"),
    }
}

/// A capability issued while the block was live cannot address it after invalidation:
/// the id is still in the table, but `block_ref` yields nothing and `validate_block_ref`
/// refuses the stale epoch. `WrongEpoch` is what fires, not `RetiredBlock`, because the
/// tombstone is not re-stamped — and that is the whole reason it can never be reached
/// again by a proposal or a read.
#[test]
fn a_reference_to_an_invalidated_block_is_refused() {
    let mut fx = Fx::new(4);
    let left = fold_all(&mut fx, 0, 1, "left half", 1);
    let _other = fold_all(&mut fx, 2, 3, "other half", 1);
    let stale = fx.host.kernel.block_ref(left).expect("the block is active");
    assert_eq!(fx.host.kernel.validate_block_ref(&stale), Ok(left));

    fx.rewrite(0, "message one, rewritten");
    fx.host.reconcile().expect("reconciliation runs");
    assert!(fx.block(left).is_invalidated(), "the id is kept as a tombstone");
    assert!(fx.host.kernel.block_ref(left).is_none(), "a tombstone has no capability");

    match fx.host.kernel.validate_block_ref(&stale) {
        Err(folder_core::kernel::RefError::WrongEpoch { found, .. }) => {
            assert_eq!(found, stale.epoch, "the stale reference kept the old epoch");
        }
        other => panic!("expected a wrong-epoch refusal, got {other:?}"),
    }

    // Even a reference minted in the current epoch cannot reach it: the tombstone was
    // never re-stamped, so its own epoch disagrees with the reference.
    let mut forged = stale.clone();
    forged.epoch = fx.host.kernel.state().epoch;
    match fx.host.kernel.validate_block_ref(&forged) {
        Err(folder_core::kernel::RefError::WrongEpoch { .. }) => {}
        other => panic!("expected a wrong-epoch refusal for a re-stamped reference, got {other:?}"),
    }
}

/// A prepared candidate is a checked intention, not a view lease. Issuing enough new
/// presentations to evict the view it was based on does not change the history or the
/// kernel, so the same commit is still the right one: the candidate carries the proof
/// that the base view presented this history when it was prepared.
#[test]
fn a_prepared_proposal_survives_the_eviction_of_its_base_view() {
    let mut fx = Fx::new(3);
    let base = fx.view();
    let def = ProposalDef {
        id: ProposalId(1),
        base_view: base,
        ops: vec![Op::Fold {
            sources: vec![fx.at(base, 0), fx.at(base, 1)],
            children: Vec::new(),
            summary: "one and two".to_string(),
            tier: 1,
        }],
        dispositions: fx
            .ids()
            .into_iter()
            .map(|m| {
                if m == fx.mid(0) || m == fx.mid(1) {
                    Disposition::cover(m, 0)
                } else {
                    Disposition::carry(m)
                }
            })
            .collect(),
    };
    let prepared = fx.host.kernel.prepare(&fx.h, def).expect("the candidate is prepared");

    for _ in 0..(MAX_RETAINED_VIEWS + 2) {
        fx.host.kernel.issue_render_view(&fx.h).expect("a projection is issued");
    }
    assert!(fx.host.kernel.view(base).is_none(), "the base view was evicted");

    match fx.host.kernel.accept(&fx.h, &prepared).expect("the same commit is still correct") {
        AcceptOutcome::Committed { blocks, .. } => assert_eq!(blocks.len(), 1),
        other => panic!("expected a commit, got {other:?}"),
    }
}

/// A prepared candidate may cite messages from any view it was shown, not only its
/// base. A projection that is later evicted does not revoke capabilities the kernel
/// already checked against an unchanged history and kernel revision.
#[test]
fn a_prepared_proposal_may_cite_a_projection_that_is_evicted() {
    let mut fx = Fx::new(3);
    let base = fx.view();
    let shown = fx.host.kernel.issue_render_view(&fx.h).expect("a projection is issued");
    let cited = match &shown.slots[0] {
        RenderSlot::Message { msg } => msg.clone(),
        other => panic!("expected a message slot, got {other:?}"),
    };
    assert_eq!(cited.id, fx.mid(0));

    let def = ProposalDef {
        id: ProposalId(1),
        base_view: base,
        ops: vec![Op::Fold {
            sources: vec![cited.clone()],
            children: Vec::new(),
            summary: "one".to_string(),
            tier: 1,
        }],
        dispositions: fx
            .ids()
            .into_iter()
            .map(|m| {
                if m == cited.id {
                    Disposition::cover(m, 0)
                } else {
                    Disposition::carry(m)
                }
            })
            .collect(),
    };
    let prepared = fx.host.kernel.prepare(&fx.h, def).expect("the candidate is prepared");

    for _ in 0..(MAX_RETAINED_VIEWS + 2) {
        fx.host.kernel.issue_render_view(&fx.h).expect("a projection is issued");
    }
    assert!(fx.host.kernel.render_view(shown.id).is_none(), "the cited projection was evicted");

    match fx.host.kernel.accept(&fx.h, &prepared).expect("the candidate still commits") {
        AcceptOutcome::Committed { blocks, .. } => assert_eq!(blocks.len(), 1),
        other => panic!("expected a commit, got {other:?}"),
    }
}

/// A decomposition's parts cite their sources like any other frontier member, and the
/// witness records those citations too: a part prepared against a named view still
/// commits after that view is evicted, while the material it names is unchanged.
#[test]
fn a_prepared_decomposition_survives_the_eviction_of_the_view_its_parts_cite() {
    let mut fx = Fx::new(4);
    let left = fold_all(&mut fx, 0, 1, "left half", 1);
    let d = fx.carry_all();
    let view = fx.view();
    let rollup = fx.committed(
        view,
        vec![Op::Fold {
            sources: Vec::new(),
            children: vec![left],
            summary: "left, rolled up".to_string(),
            tier: 2,
        }],
        d,
    )[0];

    let base = fx.view();
    let citation = fx.host.kernel.issue_view(&fx.h).expect("a named view is issued");
    let block = fx.host.kernel.block_ref(rollup).expect("the rollup is addressable");
    let id = fx.next;
    fx.next += 1;
    let def = ProposalDef {
        id: ProposalId(id),
        base_view: base,
        ops: vec![Op::Decompose {
            block,
            parts: vec![part(
                vec![fx.at(citation, 0), fx.at(citation, 1)],
                "the left half again",
                1,
            )],
        }],
        dispositions: fx
            .ids()
            .into_iter()
            .map(|m| {
                if m == fx.mid(0) || m == fx.mid(1) {
                    Disposition::cover(m, 0)
                } else {
                    Disposition::carry(m)
                }
            })
            .collect(),
    };
    let prepared = fx.host.kernel.prepare(&fx.h, def).expect("the candidate is prepared");

    for _ in 0..(MAX_RETAINED_VIEWS + 2) {
        fx.host.kernel.issue_view(&fx.h).expect("a view is issued");
    }
    assert!(fx.host.kernel.view(citation).is_none(), "the cited view was evicted");
    assert!(fx.host.kernel.view(base).is_none(), "the base view was evicted too");

    match fx.host.kernel.accept(&fx.h, &prepared).expect("the candidate still commits") {
        AcceptOutcome::Committed { blocks, .. } => assert_eq!(blocks.len(), 1),
        other => panic!("expected a commit, got {other:?}"),
    }
}

/// The mirror image: the candidate is based on a *newer* view than the one it cites.
/// Eviction takes the older view and leaves the base in place, so the commit depends on
/// the reference witness alone and not on the base witness.
#[test]
fn a_prepared_proposal_survives_eviction_of_an_older_cited_view_while_its_base_lives() {
    let mut fx = Fx::new(3);
    let cited = fx.view();
    let base = fx.view();
    let def = ProposalDef {
        id: ProposalId(1),
        base_view: base,
        ops: vec![Op::Fold {
            sources: vec![fx.at(cited, 0)],
            children: Vec::new(),
            summary: "one".to_string(),
            tier: 1,
        }],
        dispositions: fx
            .ids()
            .into_iter()
            .map(|m| {
                if m == fx.mid(0) {
                    Disposition::cover(m, 0)
                } else {
                    Disposition::carry(m)
                }
            })
            .collect(),
    };
    let prepared = fx.host.kernel.prepare(&fx.h, def).expect("the candidate is prepared");

    // Two views exist; `MAX_RETAINED_VIEWS - 1` more makes one too many, and the
    // eviction takes the oldest — the cited view, not the base.
    for _ in 0..(MAX_RETAINED_VIEWS - 1) {
        fx.host.kernel.issue_render_view(&fx.h).expect("a projection is issued");
    }
    assert!(fx.host.kernel.view(cited).is_none(), "the cited view was evicted");
    assert!(fx.host.kernel.view(base).is_some(), "the base view is still held");

    match fx.host.kernel.accept(&fx.h, &prepared).expect("the candidate still commits") {
        AcceptOutcome::Committed { blocks, .. } => assert_eq!(blocks.len(), 1),
        other => panic!("expected a commit, got {other:?}"),
    }
}

/// Eviction withdraws a capability no candidate holds: a message reference into a view
/// that is gone cannot be prepared at all, and the refusal names the view rather than
/// silently resolving the slot some other way.
#[test]
fn a_proposal_cannot_cite_a_view_that_is_already_evicted() {
    let mut fx = Fx::new(3);
    let gone = fx.host.kernel.issue_render_view(&fx.h).expect("a projection is issued");
    let stale = match &gone.slots[0] {
        RenderSlot::Message { msg } => msg.clone(),
        other => panic!("expected a message slot, got {other:?}"),
    };
    for _ in 0..(MAX_RETAINED_VIEWS + 2) {
        fx.host.kernel.issue_render_view(&fx.h).expect("a projection is issued");
    }
    assert!(fx.host.kernel.render_view(gone.id).is_none(), "the view was evicted");
    // The base view was the oldest of all and went with it; a fresh one is fine, the
    // cited reference is not.
    let base = fx.view();

    let def = ProposalDef {
        id: ProposalId(1),
        base_view: base,
        ops: vec![Op::Fold {
            sources: vec![stale.clone()],
            children: Vec::new(),
            summary: "one".to_string(),
            tier: 1,
        }],
        dispositions: fx
            .ids()
            .into_iter()
            .map(|m| {
                if m == stale.id {
                    Disposition::cover(m, 0)
                } else {
                    Disposition::carry(m)
                }
            })
            .collect(),
    };
    match fx.host.kernel.prepare(&fx.h, def) {
        Err(Fault::Ref { err: RefError::UnknownView(view), .. }) => {
            assert_eq!(view, gone.id, "the refusal names the evicted view");
        }
        other => panic!("expected an unknown-view refusal, got {other:?}"),
    }
}

/// The witness is evidence about one generation of the history. A rewrite moves the
/// epoch, and the fence refuses the candidate before any reference is re-examined.
#[test]
fn a_prepared_proposal_is_refused_after_a_rewrite() {
    let mut fx = Fx::new(3);
    let base = fx.view();
    let def = ProposalDef {
        id: ProposalId(1),
        base_view: base,
        ops: vec![Op::Fold {
            sources: vec![fx.at(base, 0), fx.at(base, 1)],
            children: Vec::new(),
            summary: "one and two".to_string(),
            tier: 1,
        }],
        dispositions: fx
            .ids()
            .into_iter()
            .map(|m| {
                if m == fx.mid(0) || m == fx.mid(1) {
                    Disposition::cover(m, 0)
                } else {
                    Disposition::carry(m)
                }
            })
            .collect(),
    };
    let prepared = fx.host.kernel.prepare(&fx.h, def).expect("the candidate is prepared");

    fx.rewrite(2, "message three, rewritten");
    fx.host.reconcile().expect("reconciliation runs");

    match fx.host.kernel.accept(&fx.h, &prepared) {
        Err(Fault::EpochMismatch { .. }) => {}
        other => panic!("expected an epoch refusal, got {other:?}"),
    }
}

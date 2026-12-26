//! WP4 acceptance test: a model-free digest is an ordinary single-source leaf fold.
//!
//! The production-readiness plan replaces *withholding* an oversized row with a
//! deterministic, model-free digest of that row, committed as
//! `Op::Fold { sources: [row], children: [], tier: tiers::SUMMARY }`. The plan
//! asserts this needs no kernel change at all: every property the digest lifecycle
//! relies on is supposed to be an existing kernel guarantee.
//!
//! This file is that claim, tested through the public API only. It writes no digest
//! code: the digest here is a plain summary string, because the kernel treats a
//! summary as opaque text (it checks that it is non-blank and that it is not the
//! source text repeated, and nothing else). What the test pins down is the shape of
//! the operation that a daemon may safely emit, and the lifetime of the block it
//! creates.
//!
//! The properties, in order:
//!
//! 1. a single-source fold with no children is accepted and durable;
//! 2. the summary renders at exactly the folded row's position;
//! 3. `Op::Unfold` restores the original row byte for byte;
//! 4. a rewrite invalidates the block instead of deleting it (the tombstone and its
//!    journal records survive, and the row returns to verbatim);
//! 5. the same source may be folded again after an unfold, and replaying an already
//!    applied proposal is idempotent rather than a second block;
//! 6. the negative controls discriminate: an empty fold is refused, and a fold that
//!    splits an indivisible group is refused, while the legal rollup that names
//!    sources and children together is not.

use folder_core::history::{Authored, History};
use folder_core::journal::{Host, HostError};
use folder_core::kernel::{
    AcceptOutcome, BlockStatus, Defect, Disposition, Fault, MsgRef, Op, Prepared, ProposalDef,
    RangeError, Reconciliation, Rendered, Retirement,
};
use folder_core::tiers;
use folder_core::{BlockId, GroupId, MsgId, ProposalId, Seq, ViewId};

/// A host plus the history it was bootstrapped over, and the next proposal token.
///
/// Mirrors `tests/frontier.rs`: bootstrap once, then keep the host's own history as
/// the authority after every rewrite.
struct Fx {
    host: Host,
    h: History,
    next: u64,
}

impl Fx {
    fn new(rows: usize) -> Fx {
        let mut h = History::new();
        for i in 0..rows {
            h.append(format!("message {}", i + 1));
        }
        let host = Host::bootstrap(h.clone()).expect("bootstrap");
        Fx { host, h, next: 1 }
    }

    fn mid(&self, index: usize) -> MsgId {
        self.h.at(index).expect("row exists").id
    }

    fn seq(&self, index: usize) -> Seq {
        self.h.at(index).expect("row exists").seq
    }

    fn body(&self, index: usize) -> String {
        self.h.at(index).expect("row exists").content.clone()
    }

    fn view(&mut self) -> ViewId {
        self.host.kernel.issue_view(&self.h).expect("view")
    }

    fn at(&self, view: ViewId, index: usize) -> MsgRef {
        self.host
            .kernel
            .view(view)
            .expect("view exists")
            .msg_ref_at(index)
            .expect("row is presented")
    }

    fn plan(
        &mut self,
        view: ViewId,
        ops: Vec<Op>,
        dispositions: Vec<Disposition>,
    ) -> Result<Prepared, Fault> {
        let id = ProposalId(self.next);
        self.next += 1;
        self.plan_as(id, view, ops, dispositions)
    }

    /// Prepare under an explicit token. Used only to provoke a token collision: the
    /// public API has no other way to hand `accept` a spent id.
    fn plan_as(
        &mut self,
        id: ProposalId,
        view: ViewId,
        ops: Vec<Op>,
        dispositions: Vec<Disposition>,
    ) -> Result<Prepared, Fault> {
        let def = ProposalDef {
            id,
            base_view: view,
            ops,
            dispositions,
        };
        self.host.kernel.prepare(&self.h, def)
    }

    fn commit(
        &mut self,
        view: ViewId,
        ops: Vec<Op>,
        dispositions: Vec<Disposition>,
    ) -> Result<AcceptOutcome, HostError> {
        let prepared = self.plan(view, ops, dispositions).expect("proposal resolves");
        self.host.accept(&prepared).map(|(outcome, _)| outcome)
    }

    /// Commit and return the new block ids, panicking unless the proposal committed.
    fn commit_blocks(
        &mut self,
        view: ViewId,
        ops: Vec<Op>,
        dispositions: Vec<Disposition>,
    ) -> Vec<BlockId> {
        match self.commit(view, ops, dispositions).expect("commit") {
            AcceptOutcome::Committed { blocks, .. } => blocks,
            other => panic!("expected Committed, got {other:?}"),
        }
    }

    fn status(&self, block: BlockId) -> BlockStatus {
        self.host.kernel.state().blocks[&block].status.clone()
    }

    fn rendered(&self) -> Vec<Rendered> {
        self.host.kernel.render(&self.h).expect("render")
    }
}

/// Carry every row: the default, and what a host sends for material it is not
/// touching in this proposal.
fn carry_all(fx: &Fx) -> Vec<Disposition> {
    (0..fx.h.items().len())
        .map(|i| Disposition::carry(fx.mid(i)))
        .collect()
}

/// Cover exactly one row with block index 0, carry the rest.
fn cover_one(fx: &Fx, row: usize) -> Vec<Disposition> {
    (0..fx.h.items().len())
        .map(|i| {
            let m = fx.mid(i);
            if i == row {
                Disposition::cover(m, 0)
            } else {
                Disposition::carry(m)
            }
        })
        .collect()
}

/// A digest-shaped summary. The kernel sees opaque text; this spelling is what the
/// daemon is expected to emit, so the test commits something recognisably a digest
/// rather than a plausible model summary.
fn digest_of(fx: &Fx, row: usize) -> String {
    format!(
        "digest — original retained\nrow: {}\nretrieve: expand({})\n{}",
        fx.seq(row).0,
        fx.seq(row).0,
        fx.body(row)
    )
}

fn leaf_fold(source: MsgRef, summary: String) -> Op {
    Op::Fold {
        sources: vec![source],
        children: Vec::new(),
        summary,
        tier: tiers::SUMMARY,
    }
}

fn defect(fault: Fault) -> Defect {
    match fault {
        Fault::Defect(defect) => defect,
        other => panic!("expected a Defect, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// (a) A digest commits as an ordinary single-source leaf.
// ---------------------------------------------------------------------------

/// A one-row fold with no children is accepted, and the accepted state — not just
/// the in-memory kernel — carries the block. The digest text is preserved verbatim.
#[test]
fn a_digest_commits_as_an_ordinary_single_source_leaf() {
    let mut fx = Fx::new(5);
    let digest = digest_of(&fx, 2);
    let view = fx.view();
    let commits_before = fx.host.log.records.len();
    let blocks_before = fx.host.kernel.state().blocks.len();

    let blocks = fx.commit_blocks(
        view,
        vec![leaf_fold(fx.at(view, 2), digest.clone())],
        cover_one(&fx, 2),
    );
    assert_eq!(blocks.len(), 1, "one fold op allocates one block");
    let block = blocks[0];

    let accepted = &fx.host.kernel.state().blocks[&block];
    assert_eq!(accepted.status, BlockStatus::Active);
    assert_eq!(accepted.tier, tiers::SUMMARY, "a leaf sits at the summary tier");
    assert!(accepted.children.is_empty(), "a digest consumes no other block");
    assert_eq!(accepted.sources.len(), 1, "a digest folds exactly one row");
    assert_eq!(accepted.sources[0].id, fx.mid(2));
    assert_eq!(accepted.sources[0].content, fx.body(2));
    assert_eq!(accepted.summary, digest);
    assert_eq!(fx.host.kernel.state().blocks.len(), blocks_before + 1);

    // Durable, not merely accepted: the journal carries a record from which the
    // block comes back with the same identity and the same text.
    assert!(fx.host.log.records.len() > commits_before, "acceptance was recorded");
    let recovered = fx.host.log.recover().expect("journal recovers");
    let durable = recovered.blocks.get(&block).expect("the digest block is durable");
    assert_eq!(durable.summary, digest);
    assert_eq!(durable.status, BlockStatus::Active);
    assert_eq!(durable.sources.len(), 1);
    assert_eq!(durable.sources[0].id, fx.mid(2));
}

// ---------------------------------------------------------------------------
// (b) Present at exactly the folded row's position.
// ---------------------------------------------------------------------------

/// The row stops rendering verbatim and its digest renders once, in the row's own
/// emission slot: the surrounding rows keep their positions and their bytes.
#[test]
fn the_digest_renders_at_the_folded_rows_position() {
    let mut fx = Fx::new(5);
    let digest = digest_of(&fx, 2);
    let row = fx.mid(2);
    let row_seq = fx.seq(2);
    let neighbours: Vec<(MsgId, String)> = [0usize, 1, 3, 4]
        .iter()
        .map(|&i| (fx.mid(i), fx.body(i)))
        .collect();

    let view = fx.view();
    let blocks = fx.commit_blocks(
        view,
        vec![leaf_fold(fx.at(view, 2), digest.clone())],
        cover_one(&fx, 2),
    );
    let block = blocks[0];

    let rendered = fx.rendered();

    // The row itself no longer renders; only its block does.
    assert!(
        !rendered
            .iter()
            .any(|r| matches!(r, Rendered::Message { msg, .. } if *msg == row)),
        "a committed digest must replace the row, not duplicate it"
    );

    let summaries: Vec<(BlockId, Seq, Seq, String)> = rendered
        .iter()
        .filter_map(|r| match r {
            Rendered::Summary { block, at, first_seq, summary, .. } => {
                Some((*block, *at, *first_seq, summary.clone()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(summaries.len(), 1, "one block, one summary, never nested");
    let (at_block, at, first_seq, text) = summaries[0].clone();
    assert_eq!(at_block, block);
    assert_eq!(text, digest);
    assert_eq!(at, row_seq, "the summary is emitted at the folded row's order token");
    assert_eq!(first_seq, row_seq, "provenance reaches exactly that row");

    // Summaries render in the leading append-ordered zone ahead of all verbatim
    // rows: with rows 0,1,3,4 carried verbatim and row 2 covered, the projection
    // is summary, row 0, row 1, row 3, row 4, while `at` keeps row 2's sequence.
    assert_eq!(rendered.len(), 5, "one entry per row, the covered row replaced by its block");
    match &rendered[0] {
        Rendered::Summary { block: b, at: a, summary, .. } => {
            assert_eq!(*b, block);
            assert_eq!(*a, row_seq);
            assert_eq!(summary, &digest);
        }
        other => panic!("slot 0 must be the digest, got {other:?}"),
    }
    match &rendered[1] {
        Rendered::Message { msg, content, .. } => {
            assert_eq!((*msg, content.as_str()), (neighbours[0].0, neighbours[0].1.as_str()));
        }
        other => panic!("slot 1 must be verbatim, got {other:?}"),
    }
    match &rendered[2] {
        Rendered::Message { msg, content, .. } => {
            assert_eq!((*msg, content.as_str()), (neighbours[1].0, neighbours[1].1.as_str()));
        }
        other => panic!("slot 2 must be verbatim, got {other:?}"),
    }
    match &rendered[3] {
        Rendered::Message { msg, content, .. } => {
            assert_eq!((*msg, content.as_str()), (neighbours[2].0, neighbours[2].1.as_str()));
        }
        other => panic!("slot 3 must be verbatim, got {other:?}"),
    }
    match &rendered[4] {
        Rendered::Message { msg, content, .. } => {
            assert_eq!((*msg, content.as_str()), (neighbours[3].0, neighbours[3].1.as_str()));
        }
        other => panic!("slot 4 must be verbatim, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// (c) Unfold restores the original row byte for byte.
// ---------------------------------------------------------------------------

/// `Op::Unfold` is the whole reversibility story: after it, the row renders again
/// with exactly its original bytes and its original order token, and the block is
/// retired as unfolded rather than deleted.
#[test]
fn unfold_restores_the_original_row_byte_for_byte() {
    let mut fx = Fx::new(5);
    let original = fx.body(2);
    let row = fx.mid(2);
    let row_seq = fx.seq(2);
    let digest = digest_of(&fx, 2);

    let view = fx.view();
    let blocks = fx.commit_blocks(
        view,
        vec![leaf_fold(fx.at(view, 2), digest.clone())],
        cover_one(&fx, 2),
    );
    let block = blocks[0];

    let view = fx.view();
    let block_ref = fx.host.kernel.block_ref(block).expect("block ref while active");
    let unfolded = fx.commit_blocks(view, vec![Op::Unfold { block: block_ref }], carry_all(&fx));
    assert!(unfolded.is_empty(), "an unfold allocates no new block");

    assert_eq!(
        fx.status(block),
        BlockStatus::Retired(Retirement::Unfolded),
        "unfolding retires the block"
    );
    assert_eq!(fx.host.kernel.state().accounting[&row].cover, None, "its cover is withdrawn");

    let rendered = fx.rendered();
    let restored = rendered
        .iter()
        .find_map(|r| match r {
            Rendered::Message { msg, seq, content } if *msg == row => Some((*seq, content.clone())),
            _ => None,
        })
        .expect("the row renders verbatim again");
    assert_eq!(restored.0, row_seq, "the row returns to its own order token");
    assert_eq!(
        restored.1.as_bytes(),
        original.as_bytes(),
        "restored bytes must be identical, not merely equivalent"
    );
    assert!(
        !rendered
            .iter()
            .any(|r| matches!(r, Rendered::Summary { block: b, .. } if *b == block)),
        "an unfolded block no longer renders"
    );
}

// ---------------------------------------------------------------------------
// (d) A rewrite retires the block; it does not delete it.
// ---------------------------------------------------------------------------

/// Rewriting the digested row invalidates its block. The tombstone keeps its
/// identity, provenance and epoch (so no new reference can name it), the journal
/// keeps every record it already had and appends the reconciled state, and the row
/// comes back verbatim.
#[test]
fn a_rewrite_invalidates_the_digest_without_deleting_its_record() {
    let mut fx = Fx::new(5);
    let digest = digest_of(&fx, 2);

    let view = fx.view();
    let blocks = fx.commit_blocks(
        view,
        vec![leaf_fold(fx.at(view, 2), digest.clone())],
        cover_one(&fx, 2),
    );
    let block = blocks[0];
    let written_epoch = fx.host.kernel.state().blocks[&block].epoch;
    let sources = fx.host.kernel.state().blocks[&block].sources.clone();
    let records_before = fx.host.log.records.len();

    // The model rewrites the row — the one event that makes the digest's claim
    // ("this text stands for that row") false. The identity is carried, only the
    // bytes change, which is the hardest case: the block's provenance is still
    // nominally satisfied and only the reconciliation can catch it.
    let mut authored: Vec<Authored> = fx.host.history.carry_all();
    authored[2].content = "message 3, rewritten".to_string();
    fx.host.history.rewrite(&authored).expect("rewrite opens a new epoch");
    fx.h = fx.host.history.clone();

    let (reconciliation, durable) = fx.host.reconcile().expect("rewrite reconciles");
    let Reconciliation::Reconciled { invalidated, kept, .. } = reconciliation else {
        panic!("a rewrite must reconcile, not be rejected");
    };
    assert!(durable.is_some(), "invalidation was made durable");
    assert!(invalidated.contains(&block), "the digest is reported as newly invalidated");
    assert!(!kept.contains(&block));

    let tombstone = &fx.host.kernel.state().blocks[&block];
    assert_eq!(
        tombstone.status,
        BlockStatus::Retired(Retirement::Invalidated),
        "invalidated material is retired, never deleted"
    );
    assert_eq!(tombstone.epoch, written_epoch, "the tombstone keeps the epoch it was written in");
    assert_eq!(tombstone.sources, sources, "it keeps its provenance verbatim");

    // The journal grew; it was not rewritten or truncated to remove the record.
    assert!(fx.host.log.records.len() > records_before);
    let recovered = fx.host.log.recover().expect("journal recovers");
    let durable_tombstone = recovered
        .blocks
        .get(&block)
        .expect("the retired block survives in the durable log");
    assert_eq!(durable_tombstone.status, BlockStatus::Retired(Retirement::Invalidated));
    assert_eq!(durable_tombstone.sources, sources);

    // The gap itself, not only its repair: reconcile must leave the changed message
    // unaccounted, and the projection must fail closed until the host re-projects.
    // Asserting this pins the mechanism — otherwise the test would also pass if
    // reconcile had quietly kept the old accounting and the row had never left.
    let new_row = fx.mid(2);
    assert_eq!(new_row, sources[0].id, "the row keeps its identity across the rewrite");
    assert!(
        fx.host.kernel.state().accounting.get(&new_row).is_none(),
        "a rewritten row is left unaccounted, never silently re-projected"
    );
    assert!(
        fx.host.kernel.render(&fx.h).is_err(),
        "an unaccounted row must make the projection fail closed"
    );

    // Reconciliation deliberately leaves a changed message unaccounted rather than
    // guessing what the host wants, so the host re-projects it. Nothing here folds:
    // the row simply returns to verbatim projection with its new bytes.
    let view = fx.view();
    let blocks_before_reprojection = fx.host.kernel.state().blocks.len();
    let dispositions: Vec<Disposition> = (0..fx.h.items().len())
        .map(|i| Disposition::retain(fx.mid(i)))
        .collect();
    let outcome = fx.commit(view, Vec::new(), dispositions).expect("re-projection commits");
    assert!(
        matches!(outcome, AcceptOutcome::Committed { .. }),
        "closing a real gap must commit and advance the revision, not no-op"
    );

    let rendered = fx.rendered();
    assert!(
        rendered.iter().any(|r| matches!(r, Rendered::Message { msg, content, .. }
            if *msg == new_row && content == "message 3, rewritten")),
        "an invalidated digest returns its row to verbatim rendering"
    );
    assert!(
        !rendered.iter().any(|r| matches!(r, Rendered::Summary { block: b, .. } if *b == block)),
        "a tombstone never renders"
    );
    assert_eq!(
        fx.host.kernel.state().blocks.len(),
        blocks_before_reprojection,
        "re-projection created no block"
    );
}

// ---------------------------------------------------------------------------
// (e) Single-use tokens: re-fold after unfold, replay is idempotent.
// ---------------------------------------------------------------------------

/// Folding the same source again after an unfold is accepted — the digest is a
/// reversible move, not a one-shot demotion. The second commit allocates a fresh
/// block; the first stays a burned tombstone.
#[test]
fn the_same_source_can_be_folded_again_after_an_unfold() {
    let mut fx = Fx::new(5);
    let first = digest_of(&fx, 2);
    let view = fx.view();
    let blocks = fx.commit_blocks(
        view,
        vec![leaf_fold(fx.at(view, 2), first.clone())],
        cover_one(&fx, 2),
    );
    let first_block = blocks[0];

    let view = fx.view();
    let block_ref = fx.host.kernel.block_ref(first_block).expect("active ref");
    fx.commit_blocks(view, vec![Op::Unfold { block: block_ref }], carry_all(&fx));
    assert_eq!(fx.status(first_block), BlockStatus::Retired(Retirement::Unfolded));

    let second = format!("{}\n(re-digested)", first);
    let view = fx.view();
    let blocks = fx.commit_blocks(
        view,
        vec![leaf_fold(fx.at(view, 2), second.clone())],
        cover_one(&fx, 2),
    );
    assert_eq!(blocks.len(), 1);
    let second_block = blocks[0];
    assert_ne!(second_block, first_block, "a retired id is never reused");
    assert_eq!(fx.host.kernel.state().blocks[&second_block].summary, second);
    assert_eq!(fx.host.kernel.state().blocks[&second_block].sources[0].id, fx.mid(2));
    assert_eq!(
        fx.status(first_block),
        BlockStatus::Retired(Retirement::Unfolded),
        "the first block stays retired"
    );
}

/// Replaying an applied proposal is idempotent (`Duplicate`, nothing applied again);
/// reusing its token for *different* work is refused (`TokenReused`). Both are the
/// contract's "repeating acceptance must not apply it twice", seen from each side.
#[test]
fn replaying_an_applied_proposal_does_not_apply_it_twice() {
    let mut fx = Fx::new(5);
    let digest = digest_of(&fx, 2);
    let view = fx.view();
    let token = ProposalId(900);
    let prepared = fx
        .plan_as(
            token,
            view,
            vec![leaf_fold(fx.at(view, 2), digest.clone())],
            cover_one(&fx, 2),
        )
        .expect("proposal resolves");
    assert_eq!(prepared.proposal.id, token);

    let (first, first_commit) = fx.host.accept(&prepared).expect("first accept");
    let AcceptOutcome::Committed { blocks, kernel_rev, .. } = first else {
        panic!("first acceptance must commit");
    };
    let block = blocks[0];
    let blocks_after = fx.host.kernel.state().blocks.len();
    let records_after = fx.host.log.records.len();

    // Same prepared proposal, same token, same content: a duplicate, not a second block.
    let (again, again_commit) = fx.host.accept(&prepared).expect("replay is not an error");
    match again {
        AcceptOutcome::Duplicate { commit_rev } => {
            assert_eq!(commit_rev, first_commit.expect("first commit was durable"));
        }
        other => panic!("replay must be reported as Duplicate, got {other:?}"),
    }
    assert_eq!(again_commit, None, "a duplicate advances nothing");
    assert_eq!(fx.host.kernel.state().blocks.len(), blocks_after, "no second block");
    assert_eq!(fx.host.kernel.state().kernel_rev, kernel_rev, "no second revision");
    assert_eq!(fx.host.log.records.len(), records_after, "no second journal record");

    // The same token spent on different work is refused, not silently accepted.
    let view = fx.view();
    let collided = fx
        .plan_as(
            token,
            view,
            vec![leaf_fold(fx.at(view, 3), "digest of another row".to_string())],
            cover_one(&fx, 3),
        )
        .expect("the second proposal resolves");
    let error = fx
        .host
        .accept(&collided)
        .expect_err("a reused token is refused");
    assert_eq!(error, HostError::Rejected(Fault::TokenReused(token)));
    assert_eq!(
        fx.status(block),
        BlockStatus::Active,
        "the refused proposal changed nothing"
    );
    assert_eq!(fx.host.log.records.len(), records_after, "and wrote nothing");
}

// ---------------------------------------------------------------------------
// (f) Negative controls: the test discriminates.
// ---------------------------------------------------------------------------

/// A fold that names neither a source nor a child has nothing to stand for and is
/// refused before anything is allocated or journaled.
#[test]
fn an_empty_fold_is_refused() {
    let mut fx = Fx::new(5);
    let view = fx.view();
    let error = fx
        .plan(
            view,
            vec![Op::Fold {
                sources: Vec::new(),
                children: Vec::new(),
                summary: "digest — original retained".to_string(),
                tier: tiers::SUMMARY,
            }],
            carry_all(&fx),
        )
        .expect_err("an empty fold is refused");
    assert_eq!(defect(error), Defect::EmptySources { op: 0 });
    assert!(fx.host.kernel.state().blocks.is_empty(), "nothing was allocated");
}

/// A summary that is only the source text repeated is refused: the kernel will not
/// let a "digest" be a verbatim copy pretending to be a reduction. This is why the
/// digest format carries a fixed header — it is not cosmetic.
#[test]
fn a_digest_that_is_only_the_row_text_is_refused() {
    let mut fx = Fx::new(5);
    let view = fx.view();
    let error = fx
        .plan(
            view,
            vec![leaf_fold(fx.at(view, 2), fx.body(2))],
            cover_one(&fx, 2),
        )
        .expect_err("a summary identical to its source is refused");
    assert_eq!(
        error,
        Fault::Range { op: 0, err: RangeError::SummaryIsSourceText }
    );

    // And a blank digest is not a digest either.
    let view = fx.view();
    let error = fx
        .plan(
            view,
            vec![leaf_fold(fx.at(view, 2), "   \n\t ".to_string())],
            cover_one(&fx, 2),
        )
        .expect_err("a blank summary is refused");
    assert_eq!(error, Fault::Range { op: 0, err: RangeError::EmptySummary });

    assert!(fx.host.kernel.state().blocks.is_empty(), "nothing was allocated");
}

/// Half a declared exchange is not material a fold may absorb: the kernel refuses
/// the split even when the caller explicitly asks for it.
#[test]
fn a_fold_that_splits_an_indivisible_group_is_refused() {
    let mut h = History::new();
    h.append("message 1");
    let group = GroupId(7);
    h.append_grouped(vec![
        ("tool call".to_string(), Some(group)),
        ("tool result".to_string(), Some(group)),
    ])
    .expect("a new group is complete at append");
    let mut fx = Fx {
        host: Host::bootstrap(h.clone()).expect("bootstrap"),
        h,
        next: 1,
    };

    let view = fx.view();
    // Fold the call half alone: the pair is indivisible, so this is a split.
    let error = fx
        .plan(
            view,
            vec![leaf_fold(fx.at(view, 1), "digest of half an exchange".to_string())],
            cover_one(&fx, 1),
        )
        .expect_err("half an exchange cannot be digested on its own");
    assert_eq!(
        defect(error),
        Defect::GroupSplit { op: 0, group, missing: fx.mid(2) },
        "the refusal names the split group and the missing member"
    );

    // The whole exchange, by contrast, is foldable as one leaf.
    let view = fx.view();
    let dispositions = (0..fx.h.items().len())
        .map(|i| {
            let m = fx.mid(i);
            if i == 1 || i == 2 {
                Disposition::cover(m, 0)
            } else {
                Disposition::carry(m)
            }
        })
        .collect();
    let ops = vec![Op::Fold {
        sources: vec![fx.at(view, 1), fx.at(view, 2)],
        children: Vec::new(),
        summary: "digest — original retained\ntool call + result".to_string(),
        tier: tiers::SUMMARY,
    }];
    let blocks = fx.commit_blocks(view, ops, dispositions);
    assert_eq!(blocks.len(), 1);
    assert_eq!(fx.host.kernel.state().blocks[&blocks[0]].sources.len(), 2);
}

/// The other half of the discrimination: the contract forbids *splitting* an
/// indivisible group, not *combining* a source with consumed children. A rollup
/// that names both is an ordinary commit and must still succeed.
#[test]
fn a_rollup_may_name_sources_and_children_together() {
    let mut fx = Fx::new(5);

    // Fold row 1 into a leaf first, so there is a child to consume.
    let view = fx.view();
    let blocks = fx.commit_blocks(
        view,
        vec![leaf_fold(fx.at(view, 1), digest_of(&fx, 1))],
        cover_one(&fx, 1),
    );
    let child = blocks[0];

    // Now combine that child with the neighbouring row 2.
    let view = fx.view();
    let dispositions = (0..fx.h.items().len())
        .map(|i| {
            let m = fx.mid(i);
            if i == 1 || i == 2 {
                Disposition::cover(m, 0)
            } else {
                Disposition::carry(m)
            }
        })
        .collect();
    let ops = vec![Op::Fold {
        sources: vec![fx.at(view, 2)],
        children: vec![child],
        summary: "rollup — original retained".to_string(),
        tier: tiers::SUMMARY,
    }];
    let blocks = fx.commit_blocks(view, ops, dispositions);
    assert_eq!(blocks.len(), 1);
    let rollup = blocks[0];
    assert_eq!(fx.host.kernel.state().blocks[&rollup].children, vec![child]);
    assert_eq!(
        fx.status(child),
        BlockStatus::Retired(Retirement::Consumed(rollup)),
        "the child is consumed, not split"
    );
}

//! One proposal, several block-producing ops.
//!
//! The batched-checkpoint design (folder-oc2 `span_target_tokens`) asks the kernel to
//! accept N `FoldRange` ops in a single proposal, each op standing for its own
//! contiguous span of messages. This file pins what the kernel already promises
//! about that shape and what it refuses, and it injects durable failures around
//! the one commit record the batch produces.
//!
//! What is asserted here:
//!
//! * three units commit as three blocks in ONE revision, with contiguous ids, one
//!   `sources` list per unit, and per-message accounting that names the block of
//!   the unit the message belongs to;
//! * the same three ranges with a single shared cover index are refused — so the
//!   per-unit index is what keeps the units apart, and the test would fail on a
//!   kernel that accepted the shared index;
//! * a unit that claims a message another unit already claims is refused, and
//!   nothing is recorded (a refused proposal leaves no trace);
//! * a gap between units is permitted (the kernel does not require a proposal to
//!   tile the history), and each block still keeps its own rows;
//! * a unit that splits a declared group is refused at the group boundary;
//! * an injected failure at each of the four steps of the commit append
//!   (payload write, payload sync, commit write, commit sync) leaves the journal at
//!   the previous revision; a reopened host sees none of the batch, and the same
//!   batch commits whole afterwards;
//! * a commit append whose payload write fails *and* whose rollback cannot be made
//!   durable (`RollbackSync`) poisons the handle: it refuses every further append
//!   instead of writing over a file end it cannot account for, the batch stays
//!   uncommitted, the file still reads as the previous pair, and the next process
//!   commits the batch whole.
//!
//! The staged-accept → `durably_record` seam, and what is asserted about it:
//! `journal::Host::accept` and `DurableHost::accept` both clone the kernel, accept
//! into the clone, record the clone's state, and only then publish it. There is no
//! fallible step and no `self` mutation between the staged accept returning and the
//! record being attempted — the publish is the last statement of the function — so
//! the seam admits no failure of its own. Every failure that can reach it is
//! asserted here: a store failure at any of the four append steps, a rollback that
//! cannot be completed, and a kernel refusal that means the record is never asked
//! for at all.
//!
//! What is NOT asserted here, deliberately: a real power cut (the store models
//! `fsync` ordering with injected faults, it cannot lose pages), including a power
//! cut inside that seam. The latter is not a gap in coverage but a property of the
//! seam: no byte is written between the staged accept and the record, so a process
//! dying at that instant leaves exactly the file a process aborted before any
//! accept leaves, which `tests/durable_crash.rs` already models.
//!
//! The last test separates the two failure classes the batched design must not
//! conflate: an append that does not land (the batch is refused and nothing is
//! durable) and a floor copy that does not land after the batch is already durable
//! (the batch stands and only the outside-guard copy lags).

use std::fs;
use std::path::{Path, PathBuf};

use folder_core::history::History;
use folder_core::identity::RecoveryPoint;
use folder_core::journal::Host;
use folder_core::kernel::{
    AcceptOutcome, Disposition, Fault, FoldRange, Op, ProposalDef, RangeError, Rendered, State, View,
};
use folder_core::store::{
    DurableError, DurableHost, FaultPoint, FloorError, FloorFile, Journal, OpenError, StoreError,
};
use folder_core::{BlockId, CommitRev, GroupId, Incarnation, MsgId, ProposalId, RollbackSeq, StoreId};

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

fn store() -> StoreId {
    StoreId::new(3)
}

fn hist(n: usize) -> History {
    let mut h = History::new();
    for i in 0..n {
        h.append(format!("message {}", i + 1));
    }
    h
}

fn def(id: u64, base: folder_core::ViewId, ops: Vec<Op>, dispositions: Vec<Disposition>) -> ProposalDef {
    ProposalDef { id: ProposalId(id), base_view: base, ops, dispositions }
}

fn range_op(view: &View, start: usize, end: usize, summary: &str) -> Op {
    Op::FoldRange {
        range: FoldRange {
            start: view.msg_ref_at(start).expect("start ref").into(),
            end: view.msg_ref_at(end).expect("end ref").into(),
        },
        children: vec![],
        summary: summary.to_string(),
        tier: 1,
    }
}

/// One op per `(start, end)` pair, and one disposition per message: the message of
/// unit `k` is covered by op index `k`, every other message is retained.
fn units(h: &History, view: &View, spans: &[(usize, usize)]) -> (Vec<Op>, Vec<Disposition>) {
    let ops = spans
        .iter()
        .enumerate()
        .map(|(k, (start, end))| range_op(view, *start, *end, &format!("unit {}", k + 1)))
        .collect::<Vec<_>>();
    let dispositions = h
        .items()
        .iter()
        .enumerate()
        .map(|(index, m)| match spans.iter().position(|(start, end)| index >= *start && index <= *end) {
            Some(k) => Disposition::cover(m.id, k),
            None => Disposition::retain(m.id),
        })
        .collect();
    (ops, dispositions)
}

/// The same three ranges, but every covered message names op 0 — the frozen
/// single-op shape. This is the discriminating control: only the index differs.
fn shared_index_dispositions(h: &History, spans: &[(usize, usize)]) -> Vec<Disposition> {
    h.items()
        .iter()
        .enumerate()
        .map(|(index, m)| {
            if spans.iter().any(|(start, end)| index >= *start && index <= *end) {
                Disposition::cover(m.id, 0)
            } else {
                Disposition::retain(m.id)
            }
        })
        .collect()
}

fn covers(state: &State, h: &History) -> Vec<Option<BlockId>> {
    h.items().iter().map(|m| state.accounting.get(&m.id).and_then(|a| a.cover)).collect()
}

fn summaries(rendered: &[Rendered]) -> Vec<(BlockId, Vec<MsgId>)> {
    rendered
        .iter()
        .filter_map(|item| match item {
            Rendered::Summary { block, covers, .. } => Some((*block, covers.clone())),
            Rendered::Message { .. } => None,
        })
        .collect()
}

/// A directory under the OS temp root (or `ACP_DURABLE_TEST_DIR`), removed on drop.
struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Scratch {
        let root = std::env::var_os("ACP_DURABLE_TEST_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let dir = root.join(format!("acp-multi-op-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("scratch dir");
        Scratch { dir }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn open(path: &Path, h: &History, incarnation: u128) -> Result<DurableHost, OpenError> {
    DurableHost::recover(path, RecoveryPoint::fencing_only(store()), h.clone(), Incarnation::new(incarnation))
}

/// Commit one batch of `spans` through a durable host and return the blocks it made.
fn commit_batch(host: &mut DurableHost, h: &History, id: u64, spans: &[(usize, usize)]) -> Vec<BlockId> {
    let view = host.kernel.issue_view(h).expect("view");
    let (ops, dispositions) = units(h, host.kernel.view(view).expect("view"), spans);
    let prepared = host.kernel.prepare(h, def(id, view, ops, dispositions)).expect("prepared");
    match host.accept(&prepared).expect("commit").0 {
        AcceptOutcome::Committed { blocks, .. } => blocks,
        other => panic!("expected a commit, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// one proposal, several units
// ---------------------------------------------------------------------------

#[test]
fn three_units_commit_as_three_blocks_in_one_revision() {
    // Discriminates: the batch is one commit_rev advance and three blocks, not
    // three commits. A kernel that committed per op would show commit_rev +3 and
    // three separate journal revisions downstream.
    let h = hist(6);
    let mut host = Host::bootstrap_with(store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    let before = host.kernel.state().clone();
    assert_eq!(before.next_block, 1, "the first block id is 1");

    let spans = [(0usize, 1usize), (2, 3), (4, 5)];
    let view = host.kernel.issue_view(&h).expect("view");
    let (ops, dispositions) = units(&h, host.kernel.view(view).expect("view"), &spans);
    let prepared = host.kernel.prepare(&h, def(1, view, ops, dispositions)).expect("prepared");

    let (outcome, _) = host.accept(&prepared).expect("one commit for the whole batch");
    let blocks = match outcome {
        AcceptOutcome::Committed { blocks, commit_rev, .. } => {
            assert_eq!(
                commit_rev,
                CommitRev(before.commit_rev.0 + 1),
                "the batch moves the commit revision exactly once"
            );
            blocks
        }
        other => panic!("expected one commit, got {other:?}"),
    };
    assert_eq!(blocks, vec![BlockId(1), BlockId(2), BlockId(3)], "ids are allocated in op order and contiguous");

    let state = host.kernel.state();
    assert_eq!(state.next_block, 4);
    assert_eq!(state.commit_rev.0, before.commit_rev.0 + 1);
    assert_eq!(state.kernel_rev.0, before.kernel_rev.0 + 1);

    // Each block stands for exactly the rows of its own unit.
    for (k, (start, end)) in spans.iter().enumerate() {
        let block = state.blocks.get(&blocks[k]).expect("block");
        let sources: Vec<MsgId> = block.sources.iter().map(|s| s.id).collect();
        let expected: Vec<MsgId> = h.items()[*start..=*end].iter().map(|m| m.id).collect();
        assert_eq!(sources, expected, "unit {} keeps its own rows", k + 1);
        assert_eq!(block.summary, format!("unit {}", k + 1));
        assert_eq!(block.tier, 1);
    }

    // Accounting names the block of the unit each row belongs to.
    let expected: Vec<Option<BlockId>> =
        (0..6).map(|index| Some(blocks[index / 2])).collect();
    assert_eq!(covers(state, &h), expected, "every row is accounted to its own unit's block");

    // The projection carries three summaries, in row order.
    let rendered = host.kernel.render(&h).expect("render");
    assert_eq!(
        summaries(&rendered),
        vec![
            (blocks[0], h.items()[0..=1].iter().map(|m| m.id).collect()),
            (blocks[1], h.items()[2..=3].iter().map(|m| m.id).collect()),
            (blocks[2], h.items()[4..=5].iter().map(|m| m.id).collect()),
        ]
    );
}

#[test]
fn the_shared_cover_index_cannot_keep_three_units_apart() {
    // The discriminating control. The two proposals differ only in the cover
    // indices; the per-unit form prepares, the shared form is refused, so the
    // kernel really does read `Disposition::cover` as an index into this proposal's
    // block-producing ops and not as a boolean.
    let h = hist(6);
    let mut host = Host::bootstrap_with(store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    let spans = [(0usize, 1usize), (2, 3), (4, 5)];
    let view = host.kernel.issue_view(&h).expect("view");
    let (ops, per_unit) = units(&h, host.kernel.view(view).expect("view"), &spans);
    host.kernel
        .prepare(&h, def(1, view, ops.clone(), per_unit))
        .expect("the per-unit indices prepare");

    let shared = shared_index_dispositions(&h, &spans);
    let refused = host.kernel.prepare(&h, def(2, view, ops, shared)).expect_err("a shared index cannot cover three units");
    match refused {
        Fault::Range { op, err } => {
            assert_eq!(op, 1, "the second unit is the first one that cannot be satisfied");
            assert_eq!(
                err,
                RangeError::NotContiguous { at: h.items()[2].id },
                "the second unit's first row is claimed by op 0"
            );
        }
        other => panic!("expected a range refusal, got {other:?}"),
    }
}

#[test]
fn a_message_claimed_by_two_units_is_refused_and_nothing_is_recorded() {
    // Discriminates: an overlap cannot be resolved by ordering, because one message
    // may carry one disposition. The refusal happens at prepare; the state does not
    // move even when the host is asked to accept.
    let h = hist(4);
    let mut host = Host::bootstrap_with(store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    let view = host.kernel.issue_view(&h).expect("view");
    // Issuing a view is itself a state change (`next_view`, `views`), so the
    // baseline is taken after it: from here on a refused proposal must move nothing.
    let before = host.kernel.state().clone();

    // Unit 1 covers rows 0..=2, unit 2 covers rows 2..=3, and row 2 is claimed by
    // unit 2 so that unit 1's span has a row its own index does not name.
    let (ops, mut dispositions) = units(&h, host.kernel.view(view).expect("view"), &[(0, 2), (2, 3)]);
    dispositions[2] = Disposition::cover(h.items()[2].id, 1);

    match host.kernel.prepare(&h, def(1, view, ops, dispositions)).expect_err("an overlapping unit is refused") {
        Fault::Range { op, err } => {
            assert_eq!(op, 0);
            assert_eq!(err, RangeError::NotContiguous { at: h.items()[2].id });
        }
        other => panic!("expected a range refusal, got {other:?}"),
    }
    assert_eq!(host.kernel.state(), &before, "a refused prepare changes nothing");
}

#[test]
fn a_gap_between_units_is_permitted_and_each_block_keeps_its_own_rows() {
    // Discriminates: the kernel does not require a proposal's ranges to tile the
    // history. Contiguity is the caller's rule (folder-oc2 cuts a span into
    // consecutive units); the kernel only checks each op against its own span, so a
    // retained row between two units is legal and stays verbatim.
    let h = hist(5);
    let mut host = Host::bootstrap_with(store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    let view = host.kernel.issue_view(&h).expect("view");
    let (ops, dispositions) = units(&h, host.kernel.view(view).expect("view"), &[(0, 1), (3, 4)]);
    let prepared = host.kernel.prepare(&h, def(1, view, ops, dispositions)).expect("a gap is legal");
    let (outcome, _) = host.accept(&prepared).expect("commit");
    let blocks = match outcome {
        AcceptOutcome::Committed { blocks, .. } => blocks,
        other => panic!("expected a commit, got {other:?}"),
    };
    assert_eq!(blocks.len(), 2);

    let state = host.kernel.state();
    assert_eq!(
        covers(state, &h),
        vec![Some(blocks[0]), Some(blocks[0]), None, Some(blocks[1]), Some(blocks[1])],
        "the row between the units stays retained"
    );
    let rendered = host.kernel.render(&h).expect("render");
    let middle = rendered
        .iter()
        .filter(|item| matches!(item, Rendered::Message { msg, .. } if *msg == h.items()[2].id))
        .count();
    assert_eq!(middle, 1, "the retained row renders verbatim");
}

#[test]
fn a_unit_that_splits_a_group_is_refused_at_the_group_boundary() {
    // Discriminates: a tool call and its result are one group, and a unit may not
    // fold one without the other. `at` names the boundary the caller has to move.
    let mut h = History::new();
    h.append("before".to_string());
    let group = GroupId(9);
    let ids = h
        .append_grouped(vec![("call".to_string(), Some(group)), ("result".to_string(), Some(group))])
        .expect("grouped append");
    h.append("after".to_string());

    let mut host = Host::bootstrap_with(store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    let view = host.kernel.issue_view(&h).expect("view");
    let ops = vec![range_op(host.kernel.view(view).expect("view"), 1, 1, "the call alone")];
    let dispositions = h
        .items()
        .iter()
        .map(|m| if m.id == ids[0] { Disposition::cover(m.id, 0) } else { Disposition::retain(m.id) })
        .collect();
    match host.kernel.prepare(&h, def(1, view, ops, dispositions)).expect_err("a split group is refused") {
        Fault::Range { op, err } => {
            assert_eq!(op, 0);
            assert_eq!(err, RangeError::BoundarySplitsGroup { at: ids[0], group }, "the span tail is the boundary to move");
        }
        other => panic!("expected a group refusal, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// durable all-or-none around the one commit record
// ---------------------------------------------------------------------------

/// Steps of the commit append whose failure must leave the batch uncommitted.
fn append_points() -> Vec<(FaultPoint, &'static str)> {
    vec![
        (FaultPoint::PayloadWrite, "payload-write"),
        (FaultPoint::PayloadSync, "payload-sync"),
        (FaultPoint::CommitWrite, "commit-write"),
        (FaultPoint::CommitSync, "commit-sync"),
    ]
}

#[test]
fn an_injected_failure_at_each_append_step_leaves_the_whole_batch_uncommitted() {
    // Discriminates: the batch is durable through ONE payload/commit pair, so a
    // failure at any of the four steps must leave the journal at the previous
    // revision and the reopened host with no block of the batch at all — never a
    // prefix of it. The successful retry afterwards shows the journal is still
    // usable and reaches the batch whole.
    for (point, name) in append_points() {
        let s = Scratch::new(name);
        let h = hist(6);
        let path = s.path("journal");
        let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
        let len_before = host.journal.valid_len();

        let spans = [(0usize, 1usize), (2, 3), (4, 5)];
        let view = host.kernel.issue_view(&h).expect("view");
        // Baseline after the view is issued: issuing a view changes state by itself.
        let before = host.kernel.state().clone();
        let (ops, dispositions) = units(&h, host.kernel.view(view).expect("view"), &spans);
        let prepared = host.kernel.prepare(&h, def(1, view, ops, dispositions)).expect("prepared");

        host.journal.inject(point);
        match host.accept(&prepared) {
            Err(DurableError::Store(StoreError::Injected { at })) => assert_eq!(at, point),
            other => panic!("{name}: expected the injected fault, got {other:?}"),
        }
        assert_eq!(host.journal.armed(), 0, "{name}: the armed fault must be the one that fired");
        assert_eq!(host.kernel.state(), &before, "{name}: a failed accept does not move the kernel");
        assert_eq!(host.journal.valid_len(), len_before, "{name}: the append was rolled back");

        let scanned = Journal::read(&path, store()).expect("read");
        assert_eq!(scanned.tail, None, "{name}: no torn tail is left behind");
        assert_eq!(scanned.valid_len, len_before, "{name}: the file holds the previous pair only");
        assert_eq!(scanned.records.len(), 2, "{name}: bootstrap is still the only committed pair");

        // The writer exits; the next host recovers the previous state, with no block
        // of the batch — not one, not two.
        drop(host);
        let mut recovered = open(&path, &h, 2).expect("recover");
        let state = recovered.kernel.state().clone();
        assert_eq!(state.commit_rev, before.commit_rev, "{name}: recovery lands on the previous revision");
        assert!(state.blocks.is_empty(), "{name}: none of the batch stands after the restart");
        assert_eq!(state.next_block, 1, "{name}: a refused batch burns no block ids");
        assert_eq!(covers(&state, &h), vec![None; 6], "{name}: no row is accounted to a block");

        // The same batch commits whole when the journal can hold it.
        let view = recovered.kernel.issue_view(&h).expect("view");
        let (ops, dispositions) = units(&h, recovered.kernel.view(view).expect("view"), &spans);
        let prepared = recovered.kernel.prepare(&h, def(2, view, ops, dispositions)).expect("prepared");
        let (outcome, rev) = recovered.accept(&prepared).expect("the journal is still usable");
        assert_eq!(rev, Some(CommitRev(before.commit_rev.0 + 1)), "{name}: the retry reaches the next revision once");
        let blocks = match outcome {
            AcceptOutcome::Committed { blocks, .. } => blocks,
            other => panic!("{name}: expected a commit, got {other:?}"),
        };
        assert_eq!(blocks.len(), 3, "{name}: the retry commits the whole batch");

        // And it is durable: a second restart sees all three blocks and every row.
        drop(recovered);
        let reopened = open(&path, &h, 3).expect("recover");
        let state = reopened.kernel.state();
        assert_eq!(state.commit_rev, CommitRev(before.commit_rev.0 + 1));
        assert_eq!(state.blocks.len(), 3, "{name}: the recovered batch is whole");
        assert_eq!(
            covers(state, &h),
            vec![Some(blocks[0]), Some(blocks[0]), Some(blocks[1]), Some(blocks[1]), Some(blocks[2]), Some(blocks[2])],
            "{name}: accounting survives the restart message by message"
        );
        let rendered = reopened.kernel.render(&h).expect("render");
        assert_eq!(
            summaries(&rendered),
            vec![
                (blocks[0], h.items()[0..=1].iter().map(|m| m.id).collect()),
                (blocks[1], h.items()[2..=3].iter().map(|m| m.id).collect()),
                (blocks[2], h.items()[4..=5].iter().map(|m| m.id).collect()),
            ],
            "{name}: the recovered projection carries the three summaries, in order"
        );
        let scanned = Journal::read(&path, store()).expect("read");
        assert_eq!(scanned.records.len(), 4, "{name}: one more pair, one more revision");
    }
}

#[test]
fn a_batch_whose_failed_append_could_not_be_rolled_back_poisons_the_handle() {
    // Discriminates: the matrix above ends every failed write with a rollback that
    // truncates and syncs, so the fifth step of the append — the rollback itself —
    // is never the one that fails. A truncate whose sync does not land leaves the
    // file's end unknown: the handle may not append again, because a pair written
    // over an end it cannot account for could complete a commit whose payload half
    // never landed. The batch is not published (the publish follows the record) and
    // the next process reads the previous pair as a clean file.
    let s = Scratch::new("failed-rollback");
    let h = hist(6);
    let path = s.path("journal");
    let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    let len_before = host.journal.valid_len();

    let spans = [(0usize, 1usize), (2, 3), (4, 5)];
    let view = host.kernel.issue_view(&h).expect("view");
    // Baseline after the view is issued: issuing a view changes state by itself.
    let before = host.kernel.state().clone();
    let (ops, dispositions) = units(&h, host.kernel.view(view).expect("view"), &spans);
    let prepared = host.kernel.prepare(&h, def(1, view, ops, dispositions)).expect("prepared");

    // The payload write fails half way, and the rollback that follows cannot make
    // its truncate durable. Both points are armed at once: the fault that explains
    // the error is the payload write, and the one that decides what the handle may
    // do next is the rollback.
    host.journal.inject(FaultPoint::PayloadWrite);
    host.journal.inject(FaultPoint::RollbackSync);
    match host.accept(&prepared) {
        Err(DurableError::Store(StoreError::Injected { at })) => assert_eq!(at, FaultPoint::PayloadWrite),
        other => panic!("expected the injected payload fault, got {other:?}"),
    }
    assert_eq!(host.journal.armed(), 0, "both armed faults must have fired");
    assert_eq!(host.kernel.state(), &before, "the staged accept is not published");
    assert_eq!(host.journal.valid_len(), len_before, "the position did not move");

    // The same handle refuses the same batch: appending over an end it cannot
    // account for could complete a pair whose payload never landed.
    match host.accept(&prepared) {
        Err(DurableError::Store(StoreError::WriteRefused)) => {}
        other => panic!("a poisoned journal must refuse every further append, got {other:?}"),
    }
    assert_eq!(host.kernel.state().commit_rev, before.commit_rev, "a refused append does not move the kernel either");

    // The file itself is clean: the truncate happened, only its durability was lost.
    let scanned = Journal::read(&path, store()).expect("read");
    assert_eq!(scanned.tail, None, "the half frame is not left as a tail");
    assert_eq!(scanned.valid_len, len_before, "the file holds the previous pair only");
    assert_eq!(scanned.records.len(), 2, "bootstrap is still the only committed pair");

    // Recovery is what decides, and it decides on the file: the batch is gone and
    // the batch commits whole once the file can hold it.
    drop(host);
    let mut recovered = open(&path, &h, 2).expect("recover");
    let state = recovered.kernel.state().clone();
    assert_eq!(state.commit_rev, before.commit_rev, "recovery lands on the previous revision");
    assert!(state.blocks.is_empty(), "none of the batch stands after the restart");
    assert_eq!(state.next_block, 1, "a refused batch burns no block ids");
    assert_eq!(covers(&state, &h), vec![None; 6], "no row is accounted to a block");

    let view = recovered.kernel.issue_view(&h).expect("view");
    let (ops, dispositions) = units(&h, recovered.kernel.view(view).expect("view"), &spans);
    let prepared = recovered.kernel.prepare(&h, def(2, view, ops, dispositions)).expect("prepared");
    let (outcome, rev) = recovered.accept(&prepared).expect("a reopened journal is usable");
    assert_eq!(rev, Some(CommitRev(before.commit_rev.0 + 1)), "the retry reaches the next revision once");
    let blocks = match outcome {
        AcceptOutcome::Committed { blocks, .. } => blocks,
        other => panic!("expected a commit, got {other:?}"),
    };
    assert_eq!(blocks.len(), 3, "the retry commits the whole batch");

    drop(recovered);
    let reopened = open(&path, &h, 3).expect("recover");
    let state = reopened.kernel.state();
    assert_eq!(state.commit_rev, CommitRev(before.commit_rev.0 + 1));
    assert_eq!(state.blocks.len(), 3, "the recovered batch is whole");
    let scanned = Journal::read(&path, store()).expect("read");
    assert_eq!(scanned.records.len(), 4, "one more pair, one more revision");
}

#[test]
fn a_refusal_after_prepare_leaves_the_journal_untouched() {
    // Discriminates: the kernel revalidates at accept. A batch prepared against one
    // history and accepted against a longer one is refused, and a refusal writes no
    // bytes — the durable record is never produced for a proposal the kernel rejects.
    let s = Scratch::new("refusal-after-prepare");
    let h = hist(6);
    let path = s.path("journal");
    let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    let len_before = host.journal.valid_len();

    let spans = [(0usize, 1usize), (2, 3), (4, 5)];
    let view = host.kernel.issue_view(&h).expect("view");
    // Baseline after the view is issued: issuing a view changes state by itself.
    let before = host.kernel.state().clone();
    let (ops, dispositions) = units(&h, host.kernel.view(view).expect("view"), &spans);
    let prepared = host.kernel.prepare(&h, def(1, view, ops, dispositions)).expect("prepared");

    // The history moves on between prepare and accept.
    let mut longer = h.clone();
    longer.append("a late row".to_string());
    host.history = longer;

    match host.accept(&prepared) {
        Err(DurableError::Rejected(Fault::StaleHistory { .. })) => {}
        other => panic!("expected a stale-history refusal, got {other:?}"),
    }
    assert_eq!(host.kernel.state(), &before, "the kernel did not move");
    assert_eq!(host.journal.valid_len(), len_before, "the journal did not grow");
    let scanned = Journal::read(&path, store()).expect("read");
    assert_eq!(scanned.tail, None);
    assert_eq!(scanned.records.len(), 2);
}

#[test]
fn a_failed_compaction_never_takes_the_committed_batch_with_it() {
    // Discriminates: a compaction replaces the whole journal with one checkpoint of
    // the tip. A failure at either checkpoint step or at the rename must leave the
    // journal — and therefore the whole batch — exactly as it was, so a restart after
    // a failed compaction still finds three blocks, not a prefix and not nothing.
    for (point, name) in [
        (FaultPoint::CompactWrite, "compact-write"),
        (FaultPoint::CompactSync, "compact-sync"),
        (FaultPoint::CompactRename, "compact-rename"),
    ] {
        let s = Scratch::new(name);
        let h = hist(6);
        let path = s.path("journal");
        let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
        let spans = [(0usize, 1usize), (2, 3), (4, 5)];
        let blocks = commit_batch(&mut host, &h, 1, &spans);
        assert_eq!(blocks.len(), 3);
        let rev = host.kernel.state().commit_rev;
        let len = host.journal.valid_len();

        host.journal.inject(point);
        match host.compact() {
            Err(DurableError::Store(StoreError::Injected { at })) => assert_eq!(at, point),
            other => panic!("{name}: expected the injected fault, got {other:?}"),
        }
        assert_eq!(host.journal.armed(), 0, "{name}: the armed fault must be the one that fired");
        assert_eq!(host.kernel.state().commit_rev, rev, "{name}: the commit stands");
        assert_eq!(host.journal.valid_len(), len, "{name}: the journal still holds the batch's pair");

        drop(host);
        let reopened = open(&path, &h, 2).expect("recover");
        let state = reopened.kernel.state();
        assert_eq!(state.commit_rev, rev, "{name}: the revision survives");
        assert_eq!(state.blocks.len(), 3, "{name}: all three blocks survive");
        assert_eq!(
            covers(state, &h),
            vec![Some(blocks[0]), Some(blocks[0]), Some(blocks[1]), Some(blocks[1]), Some(blocks[2]), Some(blocks[2])],
            "{name}: accounting is untouched"
        );
        assert_eq!(summaries(&reopened.kernel.render(&h).expect("render")).len(), 3);
    }
}

#[test]
fn a_compaction_whose_directory_sync_did_not_land_holds_back_the_next_commit() {
    // Discriminates: after a rename whose directory entry is not yet known to
    // survive, the journal keeps that obligation on the handle and refuses to append
    // into the name until the sync lands. The batch that was committed before the
    // compaction is untouched either way, and the refused append leaves no pair
    // behind — so the next restart sees the first batch only.
    let s = Scratch::new("compact-dirsync");
    let h = hist(8);
    let path = s.path("journal");
    let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    commit_batch(&mut host, &h, 1, &[(0usize, 1usize), (2, 3), (4, 5)]);
    let rev = host.kernel.state().commit_rev;

    // The rename is visible; its directory sync is not. `compact` reports that
    // failure and leaves the obligation on the handle.
    host.journal.inject(FaultPoint::CompactDirSync);
    match host.compact() {
        Err(DurableError::Store(StoreError::Injected { at })) => assert_eq!(at, FaultPoint::CompactDirSync),
        other => panic!("expected the pending directory sync to be reported, got {other:?}"),
    }
    assert_eq!(host.journal.armed(), 0, "the armed fault must be the one that fired");
    assert_eq!(host.kernel.state().commit_rev, rev, "the reported sync moved nothing");
    let len = host.journal.valid_len();

    // The next append must discharge the obligation before it writes, and a sync
    // that fails again refuses the commit instead of writing past it.
    host.journal.inject(FaultPoint::CompactDirSync);
    let later = [(6usize, 7usize)];
    let view = host.kernel.issue_view(&h).expect("view");
    let (ops, dispositions) = units(&h, host.kernel.view(view).expect("view"), &later);
    let prepared = host.kernel.prepare(&h, def(2, view, ops, dispositions)).expect("prepared");
    match host.accept(&prepared) {
        Err(DurableError::Store(StoreError::Injected { at })) => assert_eq!(at, FaultPoint::CompactDirSync),
        other => panic!("expected the pending directory sync to hold the append back, got {other:?}"),
    }
    assert_eq!(host.journal.armed(), 0, "the armed fault must be the one that fired");
    assert_eq!(host.kernel.state().commit_rev, rev, "the refused append moved nothing");
    assert_eq!(host.journal.valid_len(), len, "the refused append wrote no pair");

    drop(host);
    let mut reopened = open(&path, &h, 2).expect("recover");
    let state = reopened.kernel.state();
    assert_eq!(state.commit_rev, rev);
    assert_eq!(state.blocks.len(), 3, "the batch committed before the compaction is whole");
    assert_eq!(covers(state, &h)[6..], [None, None], "the refused rows are still unaccounted");

    // The obligation is discharged by the next append, which then commits whole.
    let blocks = commit_batch(&mut reopened, &h, 3, &later);
    assert_eq!(blocks.len(), 1);
    drop(reopened);
    let final_host = open(&path, &h, 3).expect("recover");
    let state = final_host.kernel.state();
    assert_eq!(state.blocks.len(), 4, "the later commit is durable as well");
    assert_eq!(covers(state, &h)[6..], [Some(blocks[0]), Some(blocks[0])]);
}

#[test]
fn a_floor_copy_that_does_not_land_leaves_the_committed_batch_standing() {
    // Discriminates the two failure classes the batched design must not conflate.
    // An append that does not land refuses the commit and leaves nothing durable
    // (the append matrix above). A floor copy that does not land happens AFTER the
    // batch is durable: the journal already holds the revision, so the batch stands
    // and only the outside-guard copy lags. A restart must therefore judge from the
    // journal, and a caller told "the floor did not advance" must not conclude that
    // the batch was not committed.
    let s = Scratch::new("floor-after-commit");
    let h = hist(6);
    let path = s.path("journal");
    let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    let blocks = commit_batch(&mut host, &h, 1, &[(0usize, 1usize), (2, 3), (4, 5)]);
    assert_eq!(blocks.len(), 3);
    let rev = host.kernel.state().commit_rev;
    let len = host.journal.valid_len();

    let floor = FloorFile::new(&s.path("floor"), store());
    let advanced = host.persist_floor(&floor).expect("the floor follows the commit");
    assert_eq!(advanced, RollbackSeq(rev.0), "the floor names the committed revision");

    // The batch is already durable; the floor's own record is not written.
    floor.inject(FaultPoint::FloorWrite);
    match host.persist_floor(&floor) {
        Err(FloorError::Injected { at }) => assert_eq!(at, FaultPoint::FloorWrite),
        other => panic!("expected the injected floor failure, got {other:?}"),
    }
    assert_eq!(floor.armed(), 0, "the armed fault must be the one that fired");
    assert_eq!(host.kernel.state().commit_rev, rev, "the batch still stands");
    assert_eq!(host.journal.valid_len(), len, "the journal was not touched");

    // The failed rename is the awkward half: this process reads the new floor while
    // its durability across a power cut is unknown. Either way the journal — not the
    // floor — is what a restart trusts for the batch.
    floor.inject(FaultPoint::FloorRename);
    match host.persist_floor(&floor) {
        Err(FloorError::Injected { at }) => assert_eq!(at, FaultPoint::FloorRename),
        other => panic!("expected the injected rename failure, got {other:?}"),
    }
    assert_eq!(floor.armed(), 0);

    drop(host);
    let reopened = open(&path, &h, 2).expect("recover");
    let state = reopened.kernel.state();
    assert_eq!(state.commit_rev, rev, "the batch's revision survives a floor failure");
    assert_eq!(state.blocks.len(), 3, "all three units survive a floor failure");
    assert_eq!(
        covers(state, &h),
        vec![Some(blocks[0]), Some(blocks[0]), Some(blocks[1]), Some(blocks[1]), Some(blocks[2]), Some(blocks[2])],
        "accounting survives a floor failure"
    );
    assert_eq!(summaries(&reopened.kernel.render(&h).expect("render")).len(), 3);
}

//! Real process death, not a simulated fault.
//!
//! The journal module can inject a failure *between* two system calls, which is how
//! the ordering rules are pinned. It cannot lose the process: an abort mid-write
//! also loses the buffered `File` and every page the kernel had not yet flushed. So
//! these two tests re-execute this test binary as a child, let the child commit
//! through the real API under a real filesystem, and kill it with
//! `std::process::abort()` — no destructors, no flush, no drop-time repair.
//!
//! What is asserted afterwards is only what a restarting host may conclude: the
//! recovered state is one that had been committed before the abort, never a hybrid
//! of two, and never something invented from a torn frame.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};

use folder_core::history::History;
use folder_core::identity::RecoveryPoint;
use folder_core::journal::Host;
use folder_core::kernel::{Disposition, FoldRange, Op, ProposalDef, State};
use folder_core::store::{DurableHost, OpenError};
use folder_core::{BlockId, CommitRev, Incarnation, MsgId, ProposalId, StoreId, ViewId};

const CHILD_DIR: &str = "ACP_DURABLE_CRASH_CHILD";
const CHILD_AFTER: &str = "ACP_DURABLE_CRASH_AFTER";

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

fn store() -> StoreId {
    StoreId::new(3)
}

fn hist() -> History {
    let mut h = History::new();
    for i in 0..8 {
        h.append(format!("message {}", i + 1));
    }
    h
}

fn def(id: u64, base: ViewId, ops: Vec<Op>, dispositions: Vec<Disposition>) -> ProposalDef {
    ProposalDef { id: ProposalId(id), base_view: base, ops, dispositions }
}

fn cover_with(h: &History, covered: &[MsgId]) -> Vec<Disposition> {
    h.items()
        .iter()
        .map(|m| if covered.contains(&m.id) { Disposition::cover(m.id, 0) } else { Disposition::retain(m.id) })
        .collect()
}

fn range_op(view: &folder_core::kernel::View, start: usize, end: usize, summary: &str) -> Op {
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

/// The one proposal shape both the child and the in-memory replay use.
///
/// It is a function of the step alone — a pair of messages, summarised by its
/// index — so the child and the parent cannot disagree about what was attempted.
fn fold_step(host: &mut DurableHost, h: &History, step: usize) {
    let start = step * 2;
    let covered: Vec<MsgId> = h.items()[start..=start + 1].iter().map(|m| m.id).collect();
    let view = host.kernel.issue_view(h).expect("view");
    let op = range_op(host.kernel.view(view).expect("view"), start, start + 1, "a pair");
    let prepared =
        host.kernel.prepare(h, def(step as u64 + 1, view, vec![op], cover_with(h, &covered))).expect("prepared");
    host.accept(&prepared).expect("the child commit is durable before it returns");
}

fn replay_step(host: &mut Host, h: &History, step: usize) -> BlockId {
    let start = step * 2;
    let covered: Vec<MsgId> = h.items()[start..=start + 1].iter().map(|m| m.id).collect();
    let view = host.kernel.issue_view(h).expect("view");
    let op = range_op(host.kernel.view(view).expect("view"), start, start + 1, "a pair");
    let prepared =
        host.kernel.prepare(h, def(step as u64 + 1, view, vec![op], cover_with(h, &covered))).expect("prepared");
    match host.accept(&prepared).expect("in-memory accept").0 {
        folder_core::kernel::AcceptOutcome::Committed { blocks, .. } => blocks[0],
        other => panic!("expected a commit, got {other:?}"),
    }
}

/// The states the same proposal sequence produces in memory, one per revision.
fn replayed_states(h: &History, steps: usize) -> Vec<State> {
    let mut host = Host::bootstrap_with(store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    let mut states = vec![host.kernel.state().clone()];
    for step in 0..steps {
        replay_step(&mut host, h, step);
        states.push(host.kernel.state().clone());
    }
    states
}

/// Everything a recovered state must retain, compared without the identity fields
/// that recovery deliberately rewrites.
fn same_payload(a: &State, b: &State) -> bool {
    a.store == b.store
        && a.epoch == b.epoch
        && a.history_rev == b.history_rev
        && a.kernel_rev == b.kernel_rev
        && a.commit_rev == b.commit_rev
        && a.next_block == b.next_block
        && a.next_view == b.next_view
        && a.binding == b.binding
        && a.blocks == b.blocks
        && a.views == b.views
        && a.rendered == b.rendered
        && a.applied == b.applied
        && a.accounting == b.accounting
}

fn open(path: &Path, h: &History, incarnation: u128) -> Result<DurableHost, OpenError> {
    let point = RecoveryPoint::fencing_only(store());
    DurableHost::recover(path, point, h.clone(), Incarnation::new(incarnation))
}

/// The directory the child must work in, when this process *is* the child.
fn child_dir() -> Option<PathBuf> {
    std::env::var_os(CHILD_DIR).map(PathBuf::from)
}

fn child_after() -> usize {
    std::env::var(CHILD_AFTER).ok().and_then(|value| value.parse().ok()).unwrap_or(1)
}

/// Re-execute this test binary and run exactly one test as a child process.
///
/// `--exact` keeps the child to the one test that aborts, and `--test-threads=1`
/// keeps the harness from running anything else in that process first.
fn spawn_child(test: &str, dir: &Path, after: Option<usize>) -> ExitStatus {
    let exe = std::env::current_exe().expect("current test binary");
    let mut command = Command::new(exe);
    command.arg("--exact").arg(test).arg("--test-threads=1").arg("--nocapture");
    command.env(CHILD_DIR, dir);
    if let Some(after) = after {
        command.env(CHILD_AFTER, after.to_string());
    }
    // The child is meant to abort, and an aborting process may leave a core file
    // wherever it was started. Point it at the scratch directory so the debris is
    // removed with it instead of landing in the checkout.
    command.current_dir(dir);
    command.status().expect("the child test process runs")
}

struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Scratch {
        let root = match std::env::var_os("ACP_DURABLE_TEST_DIR") {
            Some(dir) => PathBuf::from(dir),
            None => std::env::temp_dir(),
        };
        let dir = root.join(format!("acp-durable-{}-{}", std::process::id(), name));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("scratch directory");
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

// ---------------------------------------------------------------------------
// crashes
// ---------------------------------------------------------------------------

#[test]
fn a_process_that_aborts_after_a_durable_accept_leaves_recoverable_state() {
    // Discriminates: `accept` returning is a promise the next process can keep. The
    // child aborts immediately after the call returns, with no unwinding, so the
    // commit can only be readable if it was already on disk.
    if let Some(dir) = child_dir() {
        let path = dir.join("journal");
        let h = hist();
        let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
        fold_step(&mut host, &h, 0);
        std::process::abort();
    }

    let s = Scratch::new("abort-after-accept");
    let status = spawn_child("a_process_that_aborts_after_a_durable_accept_leaves_recoverable_state", &s.dir, None);
    assert!(!status.success(), "the child aborted, so its status is not success: {status:?}");

    let h = hist();
    let recovered = open(&s.path("journal"), &h, 2).expect("a commit that returned survives the process");
    assert_eq!(recovered.kernel.state().commit_rev, CommitRev(1));
    assert_eq!(recovered.kernel.state().blocks.len(), 1, "the accepted block is in the recovered state");
}

#[test]
fn a_process_aborted_during_a_burst_never_leaves_a_hybrid_state() {
    // Discriminates: the abort lands at an arbitrary point of a burst, and whatever
    // it lands on, recovery sees a state that was committed as a whole. The
    // comparison is field for field against the in-memory replay at the same
    // revision, so a half-applied proposal cannot pass as a commit.
    for after in [1, 2, 3] {
        if let Some(dir) = child_dir() {
            let path = dir.join("journal");
            let h = hist();
            let mut host =
                DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
            for step in 0..child_after() {
                fold_step(&mut host, &h, step);
            }
            std::process::abort();
        }

        let s = Scratch::new(&format!("abort-burst-{after}"));
        let status =
            spawn_child("a_process_aborted_during_a_burst_never_leaves_a_hybrid_state", &s.dir, Some(after));
        assert!(!status.success(), "child {after} aborted: {status:?}");

        let h = hist();
        let recovered = open(&s.path("journal"), &h, 2).expect("recover a burst that was interrupted");
        let rev = recovered.kernel.state().commit_rev.0;
        assert!(rev <= after as u64, "after {after} accepts the durable revision is at most {after}, found {rev}");

        let states = replayed_states(&h, after);
        assert!(
            same_payload(recovered.kernel.state(), &states[rev as usize]),
            "after {after} accepts the recovered state at revision {rev} is not the committed one"
        );
    }
}

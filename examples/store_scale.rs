//! Scale harness for the file-backed store: journal growth, recovery memory and
//! recovery latency, measured rather than asserted.
//!
//! ```text
//! cargo run --release --example store_scale -- [commits] [compact_every]
//! ```
//!
//! One line per measurement so a baseline run and a later run can be compared
//! field by field. `compact_every` is 0 by default, which keeps the journal
//! append-only; a positive value checkpoints that often, which is how the
//! checkpoint path is measured rather than only exercised.
//!
//! The allocator is instrumented to report the *peak* live heap during one
//! recovery call, which is the number the "recovery holds the file in memory"
//! limitation is about; the process-wide total is not reported because it says
//! nothing about the recovery path.
//!
//! The workload folds one new message per commit, which is the shape a long-lived
//! session actually has: every commit carries the whole state, and the state grows
//! slowly because each fold adds one block. That is what makes both numbers
//! interesting — the journal grows with the *number* of commits, which under the
//! old recovery path is what recovery held in memory too.
//!
//! The harness is deliberately outside `src/`: it is a measurement tool, not a
//! guard the mutation suite has to defend.

use std::alloc::{GlobalAlloc, Layout, System};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use folder_core::history::History;
use folder_core::identity::RecoveryPoint;
use folder_core::kernel::{AcceptOutcome, Disposition, FoldRange, Op, Prepared, ProposalDef};
use folder_core::store::{encode_state, DurableHost, Journal};
use folder_core::{BlockId, CommitRev, Incarnation, MsgId, ProposalId, StoreId, ViewId};

// ---------------------------------------------------------------------------
// allocation accounting
// ---------------------------------------------------------------------------

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

struct Counting;

impl Counting {
    fn add(size: usize) {
        let live = LIVE.fetch_add(size, Ordering::Relaxed) + size;
        PEAK.fetch_max(live, Ordering::Relaxed);
    }
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = System.alloc(layout);
        if !ptr.is_null() {
            Counting::add(layout.size());
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        System.dealloc(ptr, layout);
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let moved = System.realloc(ptr, layout, new_size);
        if !moved.is_null() {
            LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
            Counting::add(new_size);
        }
        moved
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// Run `measure` with the peak counter reset to the current live total.
fn peak_of<T>(measure: impl FnOnce() -> T) -> (T, usize) {
    let before = LIVE.load(Ordering::Relaxed);
    PEAK.store(before, Ordering::Relaxed);
    let value = measure();
    let peak = PEAK.load(Ordering::Relaxed).saturating_sub(before);
    (value, peak)
}

// ---------------------------------------------------------------------------
// the workload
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

fn cover_with(h: &History, covered: &[MsgId]) -> Vec<Disposition> {
    h.items()
        .iter()
        .map(|m| if covered.contains(&m.id) { Disposition::cover(m.id, 0) } else { Disposition::retain(m.id) })
        .collect()
}

/// Fold the next unfolded message, so the block set grows by one per commit.
fn fold_next(host: &mut DurableHost, h: &History, proposal: u64, position: usize) -> BlockId {
    let covered = vec![h.items()[position].id];
    let view = host.kernel.issue_view(h).expect("view");
    let rendered = host.kernel.view(view).expect("view record");
    let op = Op::FoldRange {
        range: FoldRange {
            start: rendered.msg_ref_at(position).expect("start ref").into(),
            end: rendered.msg_ref_at(position).expect("end ref").into(),
        },
        children: vec![],
        summary: format!("fold {position}"),
        tier: 1,
    };
    let base: ViewId = view;
    let prepared: Prepared = host
        .kernel
        .prepare(h, ProposalDef { id: ProposalId(proposal), base_view: base, ops: vec![op], dispositions: cover_with(h, &covered) })
        .expect("prepared");
    match host.accept(&prepared).expect("accepted").0 {
        AcceptOutcome::Committed { blocks, .. } => blocks[0],
        other => panic!("expected a commit, got {other:?}"),
    }
}

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Scratch {
        let dir = std::env::temp_dir().join(format!("acp-scale-{}-{}", std::process::id(), name));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("scratch directory");
        Scratch(dir)
    }

    fn path(&self) -> PathBuf {
        self.0.join("journal")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn main() {
    let commits: usize = std::env::args().nth(1).and_then(|arg| arg.parse().ok()).unwrap_or(1000);
    // 0 keeps the journal append-only (the baseline shape); N checkpoints every N commits.
    let compact_every: usize = std::env::args().nth(2).and_then(|arg| arg.parse().ok()).unwrap_or(0);
    let s = Scratch::new("journal");
    let path = s.path();
    let h = hist(commits + 64);

    let started = Instant::now();
    let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    let mut compactions = 0usize;
    let mut compaction_time = Duration::ZERO;
    for i in 0..commits {
        fold_next(&mut host, &h, i as u64 + 1, i);
        if compact_every > 0 && (i + 1) % compact_every == 0 {
            let tick = Instant::now();
            host.compact().expect("compaction");
            compaction_time += tick.elapsed();
            compactions += 1;
        }
    }
    let commit_time = started.elapsed();
    let state = host.kernel.state().clone();
    let state_bytes = encode_state(&state).len();
    let journal_bytes = fs::metadata(&path).expect("metadata").len() as usize;
    let rev: CommitRev = state.commit_rev;

    println!("commits={commits}");
    println!("compact_every={compact_every}");
    println!("compactions={compactions}");
    println!("compaction_ms={:.3}", compaction_time.as_secs_f64() * 1000.0);
    println!("commit_rev={}", rev.0);
    println!("state_bytes={state_bytes}");
    println!("journal_bytes={journal_bytes}");
    println!("bytes_per_commit={:.1}", journal_bytes as f64 / commits as f64);
    println!("commits_per_second={:.1}", commits as f64 / commit_time.as_secs_f64());

    let before = recovery(&path, &h);
    println!("recovery_peak_bytes={}", before.peak);
    println!("recovery_peak_over_state={:.2}", before.peak as f64 / state_bytes as f64);
    println!("recovery_peak_over_file={:.2}", before.peak as f64 / journal_bytes as f64);
    println!("recovery_ms={:.3}", before.latency.as_secs_f64() * 1000.0);
    println!("recovery_rev_after={}", before.rev.0);

    // The library's own read path, without a host adopting the result: the
    // difference against `recovery_peak_bytes` is what adoption costs.
    let (latest, read_peak) = peak_of(|| Journal::read_latest(&path, store()).expect("read_latest"));
    println!("read_latest_peak_bytes={read_peak}");
    println!("read_latest_peak_over_state={:.2}", read_peak as f64 / state_bytes as f64);
    println!("read_latest_rev={}", latest.state.as_ref().expect("committed state").commit_rev.0);

    // Compaction: one state, replacing every commit that led to it.
    let records_before = host.journal.records();
    let ((compaction, compact_time), compact_peak) = peak_of(|| {
        let compact_started = Instant::now();
        let compaction = host.compact().expect("compaction");
        (compaction, compact_started.elapsed())
    });
    let journal_bytes_after = fs::metadata(&path).expect("metadata").len() as usize;
    println!("compact_ms={:.3}", compact_time.as_secs_f64() * 1000.0);
    println!("compact_peak_bytes={compact_peak}");
    println!("compact_peak_over_state={:.2}", compact_peak as f64 / state_bytes as f64);
    println!("journal_bytes_after_compaction={journal_bytes_after}");
    println!("records_before_compaction={records_before}");
    println!("records_removed={}", compaction.records_removed);
    println!("journal_shrink_ratio={:.2}", journal_bytes as f64 / journal_bytes_after as f64);
    println!("compaction_bytes_before={}", compaction.bytes_before);

    // The rebased journal still pays one state per commit; what it no longer pays
    // is the history before the checkpoint. Measure the marginal cost directly.
    let tail = 50.min(commits);
    let tail_started = Instant::now();
    for i in 0..tail {
        fold_next(&mut host, &h, (commits + i) as u64 + 1, commits + i);
    }
    let tail_time = tail_started.elapsed();
    let journal_bytes_tail = fs::metadata(&path).expect("metadata").len() as usize;
    let state_bytes_tail = encode_state(host.kernel.state()).len();
    println!("tail_commits={tail}");
    println!("journal_bytes_after_tail={journal_bytes_tail}");
    println!("tail_bytes_per_commit={:.1}", (journal_bytes_tail - journal_bytes_after) as f64 / tail as f64);
    println!("tail_commits_per_second={:.1}", tail as f64 / tail_time.as_secs_f64());
    println!("state_bytes_after_tail={state_bytes_tail}");

    drop(host);

    let after = recovery(&path, &h);
    println!("recovery_peak_bytes_after_compaction={}", after.peak);
    println!("recovery_peak_over_state_after_compaction={:.2}", after.peak as f64 / state_bytes_tail as f64);
    println!("recovery_ms_after_compaction={:.3}", after.latency.as_secs_f64() * 1000.0);
    println!("recovery_rev_after_compaction={}", after.rev.0);
}

struct Measured {
    rev: CommitRev,
    peak: usize,
    latency: Duration,
}

/// Median of five recoveries; the peak that belongs to the median round.
fn recovery(path: &std::path::Path, h: &History) -> Measured {
    let mut rounds = Vec::new();
    for round in 0..5 {
        let (result, peak) = peak_of(|| {
            let started = Instant::now();
            let recovered = DurableHost::recover(
                path,
                RecoveryPoint::fencing_only(store()),
                h.clone(),
                Incarnation::new(100 + round),
            )
            .expect("recover");
            (recovered.kernel.state().commit_rev, started.elapsed())
        });
        rounds.push((result.0, peak, result.1));
    }
    rounds.sort_by_key(|round| round.2);
    let (rev, peak, latency) = rounds[rounds.len() / 2];
    Measured { rev, peak, latency }
}

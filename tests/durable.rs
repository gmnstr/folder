//! The journal on a real filesystem: what the file holds after a commit, what it
//! holds after an interrupted one, and what recovery is allowed to conclude.
//!
//! Every test here writes real files under `std::env::temp_dir()` (or
//! `ACP_DURABLE_TEST_DIR` when set) and reads them back through the public API, so
//! what is pinned is the behaviour of `create`/`append`/`sync`/`set_len`/`rename`
//! and not a mock of it. The one thing a test cannot do is cut the power: the
//! injected [`FaultPoint`] failures stand in for that, they are always asserted to
//! have fired (`armed()` reaches zero), and they are the only simulated element —
//! the bytes they leave behind are then read by an ordinary reader.

use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use folder_core::history::History;
use folder_core::identity::RecoveryPoint;
use folder_core::journal::{DurabilityError, Host, Kind, Log, RecoverError};
use folder_core::kernel::{
    AcceptOutcome, BlockStatus, Defect, Disposition, Fault, FoldRange, Kernel, OmitReason, Op, Prepared,
    ProjectionError, ProposalDef, Reconciliation, Retirement, State, MAX_RETAINED_VIEWS,
};
use folder_core::store::crc::{crc32, crc32_pair};
use folder_core::store::frame::{FRAME_MAGIC, KIND_COMMIT, KIND_PAYLOAD};
use folder_core::store::{
    encode_state, DurableError, DurableHost, FaultPoint, FloorError, FloorFile, FrameDefect, Journal,
    OpenError, StoreError, TailKind, FLOOR_LEN, FORMAT_MAJOR, FORMAT_MINOR, FRAME_HEADER_LEN, PREAMBLE_LEN,
};
use folder_core::{BlockId, CommitRev, Incarnation, MsgId, ProposalId, RollbackSeq, StoreId, ViewId};

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

fn store() -> StoreId {
    StoreId::new(3)
}

/// A scratch directory that removes itself.
///
/// The directory is keyed by process id and a per-test name, so two test binaries
/// running at once cannot collide; cleanup is best effort because a failure to
/// remove a temporary directory is not a failure of the property under test.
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

fn hist(n: usize) -> History {
    let mut h = History::new();
    for i in 0..n {
        h.append(format!("message {}", i + 1));
    }
    h
}

fn def(id: u64, base: ViewId, ops: Vec<Op>, dispositions: Vec<Disposition>) -> ProposalDef {
    ProposalDef { id: ProposalId(id), base_view: base, ops, dispositions }
}

fn carry_all(h: &History) -> Vec<Disposition> {
    h.items().iter().map(|m| Disposition::carry(m.id)).collect()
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

/// Fold one history span through the durable host and return the block it made.
fn fold_once(host: &mut DurableHost, h: &History, proposal: u64, start: usize, end: usize, summary: &str) -> BlockId {
    let covered: Vec<MsgId> = h.items()[start..=end].iter().map(|m| m.id).collect();
    let view = host.kernel.issue_view(h).expect("view");
    let op = range_op(host.kernel.view(view).expect("view"), start, end, summary);
    let prepared: Prepared =
        host.kernel.prepare(h, def(proposal, view, vec![op], cover_with(h, &covered))).expect("prepared");
    match host.accept(&prepared).expect("accepted").0 {
        AcceptOutcome::Committed { blocks, .. } => blocks[0],
        other => panic!("expected a commit, got {other:?}"),
    }
}

fn open(path: &Path, h: &History, incarnation: u128) -> Result<DurableHost, OpenError> {
    let point = RecoveryPoint::fencing_only(store());
    DurableHost::recover(path, point, h.clone(), Incarnation::new(incarnation))
}

#[test]
fn durable_exclusion_survives_recovery_and_compaction() {
    let scratch = Scratch::new("durable-exclusion");
    let path = scratch.path("journal");
    let h = hist(2);
    let excluded = h.items()[0].id;
    let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).unwrap();
    let view = host.kernel.issue_view(&h).unwrap();
    let message = host.kernel.view(view).unwrap().msg_ref_at(0).unwrap();
    let dispositions = vec![Disposition::omit(excluded, OmitReason::PolicyBudget), Disposition::retain(h.items()[1].id)];
    let prepared = host.kernel.prepare(&h, def(1, view, vec![Op::Exclude { message }], dispositions)).unwrap();
    assert!(matches!(host.accept(&prepared).unwrap().0, AcceptOutcome::Committed { .. }));
    host.compact().unwrap();
    drop(host);
    let mut recovered = open(&path, &h, 2).unwrap();
    assert!(recovered.kernel.state().excluded.contains(&excluded));
    assert!(!recovered.kernel.render(&h).unwrap().iter().any(|item| matches!(item, folder_core::kernel::Rendered::Message { msg, .. } if *msg == excluded)));
    let view = recovered.kernel.issue_view(&h).unwrap();
    let dispositions = h.items().iter().map(|m| Disposition::retain(m.id)).collect();
    let unsafe_candidate = recovered.kernel.prepare(&h, def(2, view, vec![], dispositions)).unwrap();
    assert!(matches!(recovered.accept(&unsafe_candidate), Err(DurableError::Rejected(Fault::Projection(ProjectionError::ExcludedMessage(id)))) if id == excluded));
}

fn open_with_floor(path: &Path, h: &History, incarnation: u128, floor: u64) -> Result<DurableHost, OpenError> {
    let point = RecoveryPoint::new(store(), Some(RollbackSeq(floor)));
    DurableHost::recover(path, point, h.clone(), Incarnation::new(incarnation))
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
        && a.excluded == b.excluded
}

/// One frame, built from the wire layout rather than from this crate's writer, so
/// the bytes in a hand-built file are an independent statement about the format.
fn frame_bytes(kind: u8, body: &[u8]) -> Vec<u8> {
    let mut buf = vec![0u8; FRAME_HEADER_LEN + body.len()];
    buf[..4].copy_from_slice(&FRAME_MAGIC);
    buf[4..8].copy_from_slice(&(body.len() as u32).to_le_bytes());
    buf[8] = kind;
    let crc = crc32_pair(&buf[..12], body);
    buf[12..16].copy_from_slice(&crc.to_le_bytes());
    buf[16..].copy_from_slice(body);
    buf
}

fn commit_frame_bytes(rev: u64) -> Vec<u8> {
    frame_bytes(KIND_COMMIT, &rev.to_le_bytes())
}
// ---------------------------------------------------------------------------
// what the file holds
// ---------------------------------------------------------------------------

#[test]
fn bootstrap_then_read_recovers_the_bootstrap_state() {
    // Discriminates: `bootstrap` leaves a file that a *different* implementation
    // path (read-only scan + identity recovery) can turn back into the same state.
    // The bootstrap pair is the only thing standing between a fresh store and
    // `RecoverError::Empty`.
    let s = Scratch::new("bootstrap-read");
    let h = hist(3);
    let path = s.path("journal");

    let boot = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    let boot_state = boot.kernel.state().clone();
    assert_eq!(boot.journal.last_commit_rev(), Some(boot_state.commit_rev));

    let scanned = Journal::read(&path, store()).expect("read");
    assert_eq!(scanned.records.len(), 2, "one payload and one commit");
    assert_eq!(scanned.tail, None);
    assert_eq!(scanned.tail_kind(), TailKind::Clean);
    assert_eq!(scanned.valid_len, scanned.file_len);
    assert_eq!(scanned.committed_len, scanned.file_len);

    // The previous writer exited, so the OS dropped its lock.
    drop(boot);
    let recovered = open(&path, &h, 2).expect("recover");
    assert!(same_payload(recovered.kernel.state(), &boot_state));
    assert_eq!(recovered.kernel.state().incarnation, Incarnation::new(2));
    assert_eq!(
        recovered.kernel.state().spent,
        BTreeSet::from([Incarnation::new(1), Incarnation::new(2)]),
        "the dead lifetime stays in the ledger and the new one joins it"
    );
}

#[test]
fn accept_is_visible_to_an_independent_reader_after_it_returns() {
    // Discriminates: durability is a claim about the file at the moment `accept`
    // returns, not at drop time. The reader here is a separate `Journal::read` with
    // no handle of its own.
    let s = Scratch::new("accept-visible");
    let h = hist(4);
    let path = s.path("journal");
    let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    let block = fold_once(&mut host, &h, 1, 0, 1, "the opening pair");
    let committed = host.kernel.state().clone();

    let scanned = Journal::read(&path, store()).expect("read");
    assert_eq!(scanned.records.len(), 4, "two commits, two payloads");
    assert_eq!(scanned.tail, None);

    // The previous writer exited, so the OS dropped its lock.
    drop(host);
    let recovered = open(&path, &h, 2).expect("recover");
    assert!(same_payload(recovered.kernel.state(), &committed));
    assert!(recovered.kernel.state().blocks.contains_key(&block));
}

#[test]
fn recovery_writes_nothing() {
    // Discriminates: recovery is a read. A recovered host may not repair, truncate
    // or normalise the file it read, including when it refuses the recovery.
    let s = Scratch::new("recovery-writes-nothing");
    let h = hist(3);
    let path = s.path("journal");
    let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    let previous = host.kernel.state().commit_rev;
    fold_once(&mut host, &h, 1, 0, 0, "one message");
    let committed = host.kernel.state().commit_rev;
    assert_ne!(committed, previous, "the fold committed a revision");
    drop(host);

    let before = fs::read(&path).expect("read bytes");
    let len_before = fs::metadata(&path).expect("metadata").len();

    let recovered = open(&path, &h, 2).expect("recover");
    assert_eq!(recovered.kernel.state().commit_rev, committed);

    let refused = open(&path, &h, 1);
    assert!(matches!(refused, Err(OpenError::Recover(RecoverError::IdentityReuse { .. }))));

    let after = fs::read(&path).expect("read bytes");
    assert_eq!(before, after, "recovery must not modify one byte");
    assert_eq!(fs::metadata(&path).expect("metadata").len(), len_before);
}

// ---------------------------------------------------------------------------
// interrupted appends
// ---------------------------------------------------------------------------

#[test]
fn torn_tail_is_discarded_before_the_next_append() {
    // Discriminates: every prefix of the last commit frame is a tail, not a
    // commit. Recovery must yield the previous revision, and the next append must
    // start at the last commit boundary — otherwise the repair would append a pair
    // behind the torn bytes and never be readable again.
    let s = Scratch::new("torn-tail");
    let h = hist(3);
    let path = s.path("journal");
    let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    let previous = host.kernel.state().commit_rev;
    fold_once(&mut host, &h, 1, 0, 0, "one message");
    drop(host);

    let bytes = fs::read(&path).expect("read bytes");
    let commit_len = FRAME_HEADER_LEN + 8;
    let mut checked = 0;
    for cut in bytes.len() - commit_len..bytes.len() {
        let copy = s.path(&format!("cut-{cut}"));
        fs::write(&copy, &bytes[..cut]).expect("write prefix");

        let recovered = open(&copy, &h, 100 + cut as u128).expect("recover a torn tail");
        assert_eq!(recovered.kernel.state().commit_rev, previous, "cut at {cut} recovers the previous commit");

        let mut recovered = recovered;
        fold_once(&mut recovered, &h, 700 + cut as u64, 0, 0, "one message");
        drop(recovered);

        let scanned = Journal::read(&copy, store()).expect("read after repair");
        assert_eq!(scanned.tail, None, "cut at {cut}: the repair removed the torn bytes");
        assert_eq!(scanned.tail_kind(), TailKind::Clean);
        assert_eq!(scanned.valid_len, scanned.file_len);
        assert_eq!(scanned.records.len(), 4);
        checked += 1;
    }
    assert_eq!(checked, commit_len, "every byte of the commit frame was cut");
}

#[test]
fn truncation_at_every_frame_boundary_recovers_one_of_the_committed_states() {
    // Discriminates: the recovered state is always one that was committed — never a
    // hybrid of two. The comparison is against the states replayed in memory, field
    // for field, so a state that merely *parses* is not enough.
    let s = Scratch::new("truncation-boundaries");
    let h = hist(6);
    let path = s.path("journal");
    let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    let mut states = vec![host.kernel.state().clone()];
    fold_once(&mut host, &h, 1, 0, 1, "pair one");
    states.push(host.kernel.state().clone());
    fold_once(&mut host, &h, 2, 2, 3, "pair two");
    states.push(host.kernel.state().clone());
    fold_once(&mut host, &h, 3, 4, 5, "pair three");
    states.push(host.kernel.state().clone());
    drop(host);

    let bytes = fs::read(&path).expect("read bytes");
    let probe = s.path("probe");
    let mut first_ok = None;
    for cut in PREAMBLE_LEN..bytes.len() {
        fs::write(&probe, &bytes[..cut]).expect("write probe");
        let records = Journal::read(&probe, store()).expect("probe scan").records;
        if (Log { records }).recover().is_ok() {
            first_ok = Some(cut);
            break;
        }
    }
    let first_ok = first_ok.expect("some prefix holds a complete commit");
    for cut in PREAMBLE_LEN..bytes.len() {
        let copy = s.path("cut");
        fs::write(&copy, &bytes[..cut]).expect("write prefix");
        let scanned = Journal::read(&copy, store()).expect("a cut inside the log scans as a tail");
        let log = Log { records: scanned.records };
        match log.recover() {
            Ok(state) => {
                let rev = state.commit_rev.0;
                assert!((0..=3).contains(&rev), "cut at {cut} recovered revision {rev}");
                assert!(
                    same_payload(&state, &states[rev as usize]),
                    "cut at {cut} recovered a state that is not the one committed at revision {rev}"
                );
            }
            Err(RecoverError::Empty) => {
                assert!(cut < first_ok, "cut at {cut} lost a commit that the file still holds");
            }
            Err(other) => panic!("cut at {cut} failed instead of recovering: {other:?}"),
        }
    }
}

#[test]
fn damage_inside_the_committed_prefix_fails_closed() {
    // Discriminates: a flipped byte in the first payload is surrounded by valid
    // frames, so it is damage inside committed history — not a tail. The scan must
    // refuse and the bytes must stay exactly as found.
    let s = Scratch::new("prefix-damage");
    let h = hist(3);
    let path = s.path("journal");
    let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    fold_once(&mut host, &h, 1, 0, 0, "one message");
    drop(host);

    let mut bytes = fs::read(&path).expect("read bytes");
    bytes[PREAMBLE_LEN + FRAME_HEADER_LEN + 5] ^= 0xff;
    fs::write(&path, &bytes).expect("write damaged journal");

    let refused = Journal::read(&path, store());
    assert_eq!(refused, Err(StoreError::DamagedPrefix { at: PREAMBLE_LEN }));
    assert!(matches!(open(&path, &h, 2), Err(OpenError::Store(StoreError::DamagedPrefix { .. }))));
    assert_eq!(fs::read(&path).expect("read bytes"), bytes, "a refusal does not repair");
}

#[test]
fn a_payload_without_its_commit_recovers_the_previous_commit() {
    // Discriminates: a complete, checksum-valid payload with no commit is a
    // candidate, not damage and not a commit. Recovery yields the previous state
    // and the scan says why.
    let s = Scratch::new("dangling-payload");
    let h = hist(3);
    let path = s.path("journal");
    let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    let previous = host.kernel.state().commit_rev;
    fold_once(&mut host, &h, 1, 0, 0, "one message");
    drop(host);

    let bytes = fs::read(&path).expect("read bytes");
    let cut = bytes.len() - (FRAME_HEADER_LEN + 8);
    let candidate = s.path("candidate");
    fs::write(&candidate, &bytes[..cut]).expect("write candidate file");

    let scanned = Journal::read(&candidate, store()).expect("a candidate scans clean");
    assert_eq!(scanned.tail, None, "a whole frame is not damage");
    assert_eq!(scanned.records.len(), 3);
    assert_eq!(scanned.tail_kind(), TailKind::UncommittedPayload { at: scanned.committed_len, len: cut - scanned.committed_len });

    let recovered = open(&candidate, &h, 2).expect("recover");
    assert_eq!(recovered.kernel.state().commit_rev, previous);
}

#[test]
fn an_append_after_an_uncommitted_payload_truncates_to_the_last_commit_boundary() {
    // Discriminates: reopening for append behind a valid-but-uncommitted payload
    // must remove it first. Appending at the end of the last complete frame would
    // leave two payloads back to back, which recovery then has to refuse.
    let s = Scratch::new("reopen-dangling");
    let h = hist(3);
    let path = s.path("journal");
    let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    let committed_len = host.journal.valid_len();
    fold_once(&mut host, &h, 1, 0, 0, "one message");
    drop(host);

    let bytes = fs::read(&path).expect("read bytes");
    let cut = bytes.len() - (FRAME_HEADER_LEN + 8);
    fs::write(&path, &bytes[..cut]).expect("leave an uncommitted candidate");

    let mut recovered = open(&path, &h, 2).expect("recover the previous commit");
    assert_eq!(recovered.journal.valid_len(), committed_len, "the append point is the last commit boundary");
    assert!(recovered.journal.tail().is_some(), "the candidate is a tail to discard");
    fold_once(&mut recovered, &h, 9, 0, 0, "one message");
    drop(recovered);

    let scanned = Journal::read(&path, store()).expect("read after repair");
    assert_eq!(scanned.records.len(), 4);
    assert_eq!(scanned.tail, None);
    assert_eq!(scanned.valid_len, scanned.file_len);
    for (index, record) in scanned.records.iter().enumerate() {
        let expected_payload = index % 2 == 0;
        assert_eq!(
            matches!(record.kind, Kind::Payload { .. }),
            expected_payload,
            "record {index} must alternate payload/commit"
        );
    }
    assert!(matches!(scanned.records[3].kind, Kind::Commit { .. }));
    let last_commit = match scanned.records.last().map(|record| &record.kind) {
        Some(Kind::Commit { commit_rev }) => *commit_rev,
        other => panic!("the repair ends in a commit, found {other:?}"),
    };
    let recovered = open(&path, &h, 3).expect("recover the repair");
    assert_eq!(recovered.kernel.state().commit_rev, last_commit);
}

// ---------------------------------------------------------------------------
// what the file may not contain
// ---------------------------------------------------------------------------

#[test]
fn a_commit_without_a_payload_fails_closed() {
    // Discriminates: a commit decision with no payload underneath it is damage
    // inside the record sequence, not an end of log. Hand-built bytes, because the
    // writer cannot produce this file.
    let s = Scratch::new("orphan-commit");
    let h = hist(2);
    let path = s.path("journal");
    let boot = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    let preamble = fs::read(&path).expect("read bytes");
    let preamble_len = boot.journal.valid_len();
    drop(boot);
    assert!(preamble_len > PREAMBLE_LEN + FRAME_HEADER_LEN + 8, "the bootstrap pair is a real payload and commit");

    let mut bytes = preamble[..PREAMBLE_LEN].to_vec();
    bytes.extend_from_slice(&commit_frame_bytes(2));
    fs::write(&path, &bytes).expect("write orphan commit");

    let log = Log { records: Journal::read(&path, store()).expect("the frame itself is intact").records };
    assert_eq!(log.recover(), Err(RecoverError::OrphanCommit { at: 0, commit_rev: CommitRev(2) }));
    assert!(matches!(
        open(&path, &h, 2),
        Err(OpenError::Recover(RecoverError::OrphanCommit { at: 0, commit_rev })) if commit_rev == CommitRev(2)
    ));
}

#[test]
fn a_preamble_only_journal_fails_closed_as_empty() {
    // Discriminates: a bootstrap that never committed is `Empty`, not a state
    // invented from defaults. This is the file a crash mid-bootstrap leaves.
    let s = Scratch::new("preamble-only");
    let h = hist(2);
    let path = s.path("journal");
    let journal = Journal::create(&path, store()).expect("create");
    assert_eq!(journal.valid_len(), PREAMBLE_LEN);
    drop(journal);

    let scanned = Journal::read(&path, store()).expect("read");
    assert!(scanned.records.is_empty());
    assert_eq!(scanned.valid_len, PREAMBLE_LEN);
    assert_eq!(scanned.committed_len, PREAMBLE_LEN);
    assert_eq!(scanned.tail, None);
    assert_eq!(scanned.tail_kind(), TailKind::Clean);
    assert_eq!(open(&path, &h, 1).err(), Some(OpenError::Recover(RecoverError::Empty)));
}

#[test]
fn an_unsupported_major_version_is_refused_explicitly() {
    // Discriminates: a version this build does not know is refused as such, before
    // any frame is interpreted. A silently misread journal would decide durability
    // from fields it decoded wrongly.
    let s = Scratch::new("version");
    let h = hist(2);
    let path = s.path("journal");
    let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    fold_once(&mut host, &h, 1, 0, 0, "one message");
    drop(host);
    let bytes = fs::read(&path).expect("read bytes");

    let mut major = bytes.clone();
    major[8..10].copy_from_slice(&2u16.to_le_bytes());
    let major_path = s.path("major");
    fs::write(&major_path, &major).expect("write");
    assert_eq!(
        Journal::read(&major_path, store()),
        Err(StoreError::UnsupportedFormat { major: 2, minor: FORMAT_MINOR })
    );

    let mut minor = bytes.clone();
    minor[10..12].copy_from_slice(&(FORMAT_MINOR + 1).to_le_bytes());
    let minor_path = s.path("minor");
    fs::write(&minor_path, &minor).expect("write");
    assert_eq!(
        Journal::read(&minor_path, store()),
        Err(StoreError::UnsupportedFormat { major: FORMAT_MAJOR, minor: FORMAT_MINOR + 1 })
    );
    assert!(matches!(open(&major_path, &h, 2), Err(OpenError::Store(StoreError::UnsupportedFormat { .. }))));
}

#[test]
fn an_unknown_frame_kind_with_a_valid_checksum_is_refused_explicitly() {
    // Discriminates: an unknown kind is what a newer writer appends. Treating it as
    // the end of the log would recover an older state as if later commits had never
    // happened.
    let s = Scratch::new("unknown-kind");
    let h = hist(2);
    let path = s.path("journal");
    let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    fold_once(&mut host, &h, 1, 0, 0, "one message");
    drop(host);

    let mut bytes = fs::read(&path).expect("read bytes");
    let at = bytes.len();
    bytes.extend_from_slice(&frame_bytes(7, b"from the future"));
    fs::write(&path, &bytes).expect("write");

    assert_eq!(
        Journal::read(&path, store()),
        Err(StoreError::CorruptFrame { at, defect: FrameDefect::UnknownKind { kind: 7 } })
    );
    assert!(matches!(open(&path, &h, 2), Err(OpenError::Store(StoreError::CorruptFrame { .. }))));
}

#[test]
fn an_unknown_kind_frame_after_damage_fails_closed() {
    // Discriminates: recognising a frame is a question about its bytes (magic,
    // zero reserved bits, checksum), not about whether this build knows its kind.
    // If the search for surviving data filtered by kind, a frame from a newer
    // writer would look like part of the damaged tail and be truncated away — the
    // journal would quietly drop a record the format says exists. Interpretation
    // happens later, where an unknown kind is a hard error.
    let s = Scratch::new("unknown-kind-after-damage");
    let path = s.path("journal");
    let journal = Journal::create(&path, store()).expect("create");
    drop(journal);
    let preamble = fs::read(&path).expect("read bytes");
    assert_eq!(preamble.len(), PREAMBLE_LEN);

    let mut bytes = preamble;
    bytes.extend_from_slice(&[0xff; 4]);
    bytes.extend_from_slice(&frame_bytes(7, &[1, 2, 3]));
    fs::write(&path, &bytes).expect("write damaged journal");

    assert_eq!(
        Journal::read(&path, store()),
        Err(StoreError::DamagedPrefix { at: PREAMBLE_LEN }),
        "a checksum-valid frame after the damage is proof of a committed prefix"
    );
}

/// Every frame in `bytes` as `(start, length)`, read from the header alone.
fn frame_spans(bytes: &[u8]) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut at = PREAMBLE_LEN;
    while at + FRAME_HEADER_LEN <= bytes.len() {
        let body_len = u32::from_le_bytes([bytes[at + 4], bytes[at + 5], bytes[at + 6], bytes[at + 7]]) as usize;
        let len = FRAME_HEADER_LEN + body_len;
        spans.push((at, len));
        at += len;
    }
    spans
}

#[test]
fn a_duplicated_commit_pair_is_refused() {
    // Discriminates: commit revisions must be contiguous across the *file*
    // boundary, not only in the in-memory log. Duplicating the last payload/commit
    // pair produces bytes every frame check accepts — only the revision sequence
    // rejects it, so a recovery that resumed numbering from the last record instead
    // of counting pairs would accept the same state twice.
    let s = Scratch::new("duplicate-pair");
    let h = hist(4);
    let path = s.path("journal");
    let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    fold_once(&mut host, &h, 1, 0, 0, "first");
    fold_once(&mut host, &h, 2, 1, 1, "second");
    assert_eq!(host.recovery_point().rollback_floor, Some(RollbackSeq(2)));
    drop(host);

    let bytes = fs::read(&path).expect("read bytes");
    let spans = frame_spans(&bytes);
    assert_eq!(spans.len(), 6, "bootstrap plus two commits, one payload and one commit each");
    let (payload_start, _) = spans[4];
    let (commit_start, commit_len) = spans[5];
    let mut doubled = bytes.clone();
    doubled.extend_from_slice(&bytes[payload_start..commit_start + commit_len]);
    fs::write(&path, &doubled).expect("write duplicated pair");

    let scanned = Journal::read(&path, store()).expect("every frame still passes its checksum");
    assert_eq!(scanned.records.len(), 8, "the duplicate is a well-formed payload/commit pair");
    assert_eq!(scanned.tail, None);

    assert_eq!(
        open(&path, &h, 2).err(),
        Some(OpenError::Recover(RecoverError::PayloadMismatch {
            at: 6,
            expected: Some(CommitRev(3)),
            found: Some(CommitRev(2)),
        })),
        "the second pair repeats a revision that is not the next one"
    );
}

#[test]
fn a_preamble_for_another_store_is_refused_and_so_is_a_foreign_payload() {
    // Discriminates: the namespace is the file's, not the payload's. A payload that
    // names another store inside our journal would make recovery decide which store
    // it is reading twice.
    let s = Scratch::new("foreign-store");
    let h = hist(2);
    let path = s.path("journal");
    let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    fold_once(&mut host, &h, 1, 0, 0, "one message");
    drop(host);
    let ours = fs::read(&path).expect("read bytes");

    assert_eq!(
        Journal::read(&path, StoreId::new(9)),
        Err(StoreError::ForeignStore { expected: StoreId::new(9), found: store() })
    );

    let other = Scratch::new("foreign-store-other");
    let other_path = other.path("journal");
    let foreign = DurableHost::bootstrap(&other_path, StoreId::new(4), h.clone(), Incarnation::new(1))
        .expect("bootstrap");
    drop(foreign);
    let foreign_bytes = fs::read(&other_path).expect("read bytes");
    let body_len = u32::from_le_bytes([foreign_bytes[40], foreign_bytes[41], foreign_bytes[42], foreign_bytes[43]]) as usize;
    let frame = &foreign_bytes[PREAMBLE_LEN..PREAMBLE_LEN + FRAME_HEADER_LEN + body_len];

    let mut mixed = ours;
    let at = mixed.len();
    mixed.extend_from_slice(frame);
    fs::write(&path, &mixed).expect("write");
    assert_eq!(
        Journal::read(&path, store()),
        Err(StoreError::MixedStore { at, expected: store(), found: StoreId::new(4) })
    );
}

// ---------------------------------------------------------------------------
// injected failures: the steps a crash could interrupt
// ---------------------------------------------------------------------------

#[test]
fn injected_payload_sync_failure_commits_nothing() {
    // Discriminates: the payload becomes durable before the commit is written, so a
    // failure between them must leave no commit behind. The kernel must not move
    // either, and the journal must stay usable.
    let s = Scratch::new("payload-sync");
    let h = hist(3);
    let path = s.path("journal");
    let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    let len_before = host.journal.valid_len();

    let view = host.kernel.issue_view(&h).expect("view");
    let op = range_op(host.kernel.view(view).expect("view"), 0, 1, "the opening pair");
    let covered: Vec<MsgId> = h.items()[0..=1].iter().map(|m| m.id).collect();
    let prepared = host.kernel.prepare(&h, def(1, view, vec![op], cover_with(&h, &covered))).expect("prepared");
    let before = host.kernel.state().clone();

    host.journal.inject(FaultPoint::PayloadSync);
    assert!(matches!(
        host.accept(&prepared),
        Err(DurableError::Store(StoreError::Injected { at: FaultPoint::PayloadSync }))
    ));
    assert_eq!(host.journal.armed(), 0, "the armed fault must be the one that fired");
    assert_eq!(host.kernel.state(), &before, "a failed accept does not move the kernel");
    assert_eq!(host.journal.valid_len(), len_before);

    let scanned = Journal::read(&path, store()).expect("read");
    assert_eq!(scanned.tail, None, "the rollback erased the unsynced payload");
    assert_eq!(scanned.valid_len, len_before);

    let (_, rev) = host.accept(&prepared).expect("the journal is still usable");
    assert_eq!(rev, Some(CommitRev(before.commit_rev.0 + 1)));
}

#[test]
fn an_uncommitted_candidate_is_not_read_while_the_writer_is_alive() {
    // Discriminates: stopping inside the commit frame may leave its bytes on disk
    // and must never leave a commit that a reader would believe. A reader that
    // opens the file while the writer is still alive sees the previous revision,
    // and the retry reaches the same revision once. This test does not cover a
    // takeover: the crate refuses a second live writer, so the recover-after-exit
    // half has its own test below.
    let s = Scratch::new("commit-write");
    let h = hist(3);
    let path = s.path("journal");
    let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");

    let view = host.kernel.issue_view(&h).expect("view");
    let op = range_op(host.kernel.view(view).expect("view"), 0, 0, "one message");
    let covered: Vec<MsgId> = h.items()[0..=0].iter().map(|m| m.id).collect();
    let prepared = host.kernel.prepare(&h, def(1, view, vec![op], cover_with(&h, &covered))).expect("prepared");
    let before = host.kernel.state().clone();

    host.journal.inject(FaultPoint::CommitWrite);
    assert!(matches!(
        host.accept(&prepared),
        Err(DurableError::Store(StoreError::Injected { at: FaultPoint::CommitWrite }))
    ));
    assert_eq!(host.journal.armed(), 0);
    assert_eq!(host.kernel.state(), &before);

    // A reader that is not a writer sees the committed prefix while the writer is
    // still alive; the one-writer precondition is about writers, not readers.
    let latest = Journal::read_latest(&path, store()).expect("read");
    assert_eq!(latest.state.expect("a committed state").commit_rev, before.commit_rev);

    let (_, rev) = host.accept(&prepared).expect("the retry succeeds");
    assert_eq!(rev, Some(CommitRev(before.commit_rev.0 + 1)));
    let scanned = Journal::read(&path, store()).expect("read");
    assert_eq!(scanned.tail, None);
    assert_eq!(scanned.records.len(), 4);
}

#[test]
fn a_recovered_writer_retries_a_failed_commit() {
    // Discriminates: the writer that stopped inside the commit frame does not come
    // back — a recovery takes the journal after it exits and the retry reaches the
    // next revision exactly once, with no leftover candidate in the file.
    let s = Scratch::new("commit-write-recovered");
    let h = hist(3);
    let path = s.path("journal");
    let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");

    let view = host.kernel.issue_view(&h).expect("view");
    let op = range_op(host.kernel.view(view).expect("view"), 0, 0, "one message");
    let covered: Vec<MsgId> = h.items()[0..=0].iter().map(|m| m.id).collect();
    let prepared = host.kernel.prepare(&h, def(1, view, vec![op], cover_with(&h, &covered))).expect("prepared");
    let before = host.kernel.state().clone();

    host.journal.inject(FaultPoint::CommitWrite);
    assert!(matches!(
        host.accept(&prepared),
        Err(DurableError::Store(StoreError::Injected { at: FaultPoint::CommitWrite }))
    ));
    assert_eq!(host.journal.armed(), 0);
    assert_eq!(host.kernel.state(), &before);

    // The previous writer exited, so the OS dropped its lock.
    drop(host);
    let mut host = open(&path, &h, 2).expect("recover");
    assert_eq!(host.kernel.state().commit_rev, before.commit_rev);

    let view = host.kernel.issue_view(&h).expect("view");
    let op = range_op(host.kernel.view(view).expect("view"), 0, 0, "one message");
    let covered: Vec<MsgId> = h.items()[0..=0].iter().map(|m| m.id).collect();
    let prepared = host.kernel.prepare(&h, def(1, view, vec![op], cover_with(&h, &covered))).expect("prepared");
    let (_, rev) = host.accept(&prepared).expect("the retry succeeds");
    assert_eq!(rev, Some(CommitRev(before.commit_rev.0 + 1)));
    let scanned = Journal::read(&path, store()).expect("read");
    assert_eq!(scanned.tail, None);
    assert_eq!(scanned.records.len(), 4);
}

#[test]
fn a_journal_that_cannot_roll_back_refuses_all_further_writes() {
    // Discriminates: when the repair after a failed append also fails, the file's
    // end is unknown. Continuing to append could complete a pair whose payload half
    // never landed, so the journal closes itself instead.
    let s = Scratch::new("poisoned");
    let h = hist(3);
    let path = s.path("journal");
    let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    let len_before = host.journal.valid_len();

    let view = host.kernel.issue_view(&h).expect("view");
    let op = range_op(host.kernel.view(view).expect("view"), 0, 0, "one message");
    let covered: Vec<MsgId> = h.items()[0..=0].iter().map(|m| m.id).collect();
    let prepared = host.kernel.prepare(&h, def(1, view, vec![op], cover_with(&h, &covered))).expect("prepared");
    let before = host.kernel.state().clone();

    host.journal.inject(FaultPoint::CommitWrite);
    host.journal.inject(FaultPoint::RollbackSync);
    assert!(matches!(
        host.accept(&prepared),
        Err(DurableError::Store(StoreError::Injected { at: FaultPoint::CommitWrite }))
    ));
    assert_eq!(host.journal.armed(), 0);
    assert!(host.journal.poisoned().is_some(), "a failed rollback poisons the journal");
    assert_eq!(host.journal.valid_len(), len_before);

    assert_eq!(host.accept(&prepared), Err(DurableError::Store(StoreError::WriteRefused)));
    assert_eq!(host.accept(&prepared), Err(DurableError::Store(StoreError::WriteRefused)));
    assert_eq!(
        host.compact(),
        Err(DurableError::Store(StoreError::WriteRefused)),
        "a journal whose end is unknown is not checkpointed either"
    );
    assert_eq!(host.kernel.state(), &before);

    // The previous writer exited, so the OS dropped its lock.
    drop(host);
    let recovered = open(&path, &h, 2).expect("recover");
    assert_eq!(recovered.kernel.state().commit_rev, before.commit_rev);
}

// ---------------------------------------------------------------------------
// equivalence with the in-memory host
// ---------------------------------------------------------------------------

fn both_accept(
    mem: &mut Host,
    dur: &mut DurableHost,
    h: &History,
    view: ViewId,
    proposal: u64,
    op: Op,
    dispositions: Vec<Disposition>,
) {
    let p = mem.kernel.prepare(h, def(proposal, view, vec![op.clone()], dispositions.clone())).expect("prepared");
    let q = dur.kernel.prepare(h, def(proposal, view, vec![op], dispositions)).expect("prepared");
    let a = mem.accept(&p).expect("in-memory accept");
    let b = dur.accept(&q).expect("durable accept");
    assert_eq!(a, b, "proposal {proposal} commits the same outcome");
    assert_eq!(mem.kernel.state(), dur.kernel.state(), "state after proposal {proposal}");
}

#[test]
fn durable_host_matches_the_in_memory_host_commit_for_commit() {
    // Discriminates: the file-backed host is the in-memory host plus storage, not a
    // second implementation of the protocol. Same proposals, same outcome, same
    // state after every step.
    let s = Scratch::new("matches-host");
    let h = hist(6);
    let path = s.path("journal");
    let mut mem = Host::bootstrap_with(store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    let mut dur = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    assert_eq!(mem.kernel.state(), dur.kernel.state());

    let covered: Vec<MsgId> = h.items()[0..=1].iter().map(|m| m.id).collect();
    let view = mem.kernel.issue_view(&h).expect("view");
    assert_eq!(view, dur.kernel.issue_view(&h).expect("view"), "both hosts allocate the same view id");
    let first = range_op(mem.kernel.view(view).expect("view"), 0, 1, "the opening pair");
    both_accept(&mut mem, &mut dur, &h, view, 1, first, cover_with(&h, &covered));
    let block = match mem.kernel.state().blocks.keys().next().copied() {
        Some(block) => block,
        None => panic!("the fold committed a block"),
    };
    assert!(covered.iter().all(|m| mem.kernel.state().accounting[m].cover == Some(block)));

    let second_covered: Vec<MsgId> = h.items()[2..=3].iter().map(|m| m.id).collect();
    let view2 = mem.kernel.issue_view(&h).expect("view");
    assert_eq!(view2, dur.kernel.issue_view(&h).expect("view"));
    let second = range_op(mem.kernel.view(view2).expect("view"), 2, 3, "later pair");
    both_accept(&mut mem, &mut dur, &h, view2, 2, second, cover_with(&h, &second_covered));

    let view3 = mem.kernel.issue_view(&h).expect("view");
    assert_eq!(view3, dur.kernel.issue_view(&h).expect("view"));
    let restore = Op::Restore { block: mem.kernel.block_ref(block).expect("live block") };
    both_accept(&mut mem, &mut dur, &h, view3, 3, restore, carry_all(&h));

    let view4 = mem.kernel.issue_view(&h).expect("view");
    assert_eq!(view4, dur.kernel.issue_view(&h).expect("view"));
    let refold = Op::Refold {
        block: mem.kernel.block_ref(block).expect("live block"),
        summary: "a better summary".to_string(),
        tier: Some(2),
    };
    both_accept(&mut mem, &mut dur, &h, view4, 4, refold, carry_all(&h));

    let view5 = mem.kernel.issue_view(&h).expect("view");
    assert_eq!(view5, dur.kernel.issue_view(&h).expect("view"));
    let unfold = Op::Unfold { block: mem.kernel.block_ref(block).expect("live block") };
    both_accept(&mut mem, &mut dur, &h, view5, 5, unfold, carry_all(&h));

    // The previous writer exited, so the OS dropped its lock.
    drop(dur);
    let recovered = open(&path, &h, 2).expect("recover");
    assert!(same_payload(recovered.kernel.state(), mem.kernel.state()));
}

// ---------------------------------------------------------------------------
// identity across restarts
// ---------------------------------------------------------------------------

#[test]
fn recovered_host_refuses_the_spent_incarnation() {
    // Discriminates: reuse is refused before the floor is consulted, and a refusal
    // leaves the file untouched. The second half pins that a recovery point for
    // another namespace is refused by the file, not by the frames.
    let s = Scratch::new("identity");
    let h = hist(2);
    let path = s.path("journal");
    let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    fold_once(&mut host, &h, 1, 0, 0, "one message");
    drop(host);
    let before = fs::read(&path).expect("read bytes");

    assert_eq!(
        open(&path, &h, 1).err(),
        Some(OpenError::Recover(RecoverError::IdentityReuse { incarnation: Incarnation::new(1) }))
    );
    assert_eq!(fs::read(&path).expect("read bytes"), before, "a refused recovery writes nothing");

    let point = RecoveryPoint::new(StoreId::new(9), None);
    assert_eq!(
        DurableHost::recover(&path, point, h.clone(), Incarnation::new(2)).err(),
        Some(OpenError::Store(StoreError::ForeignStore { expected: StoreId::new(9), found: store() }))
    );
}

#[test]
fn a_fresh_lifetime_is_adopted_and_the_spent_ledger_is_durable() {
    // Discriminates: the ledger of spent lifetimes is part of the committed state,
    // so a lifetime that committed once can never be adopted again — even after a
    // later recovery wore a different one.
    let s = Scratch::new("spent-ledger");
    let h = hist(3);
    let path = s.path("journal");
    let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    fold_once(&mut host, &h, 1, 0, 0, "one message");
    drop(host);

    let mut second = open(&path, &h, 2).expect("recover under a fresh lifetime");
    fold_once(&mut second, &h, 2, 1, 1, "one more message");
    assert_eq!(second.kernel.state().commit_rev, CommitRev(2));
    drop(second);

    assert_eq!(
        open(&path, &h, 2).err(),
        Some(OpenError::Recover(RecoverError::IdentityReuse { incarnation: Incarnation::new(2) }))
    );
    let third = open(&path, &h, 3).expect("recover under the next lifetime");
    assert_eq!(third.kernel.state().commit_rev, CommitRev(2));
    assert_eq!(
        third.kernel.state().spent,
        BTreeSet::from([Incarnation::new(1), Incarnation::new(2), Incarnation::new(3)])
    );
}

// ---------------------------------------------------------------------------
// the rollback floor
// ---------------------------------------------------------------------------

#[test]
fn floor_write_is_atomic_and_monotone() {
    // Discriminates: the floor only moves forward, a stale temp file is harmless,
    // and the value a later read sees is the last one written.
    let s = Scratch::new("floor-monotone");
    let path = s.path("floor");
    let floor = FloorFile::new(&path, store());
    assert_eq!(floor.read(), Ok(None));

    floor.advance(RollbackSeq(1)).expect("advance to one");
    assert_eq!(floor.read(), Ok(Some(RollbackSeq(1))));

    let stale = s.path("floor.tmp");
    fs::write(&stale, b"not a floor record").expect("write stale temp");
    floor.advance(RollbackSeq(2)).expect("advance past a stale temp");
    assert_eq!(floor.read(), Ok(Some(RollbackSeq(2))));
    assert!(!stale.exists(), "the stale temp is replaced, not appended to");

    assert_eq!(
        floor.advance(RollbackSeq(1)),
        Err(FloorError::Regression { durable: RollbackSeq(2), candidate: RollbackSeq(1) })
    );
    assert_eq!(floor.read(), Ok(Some(RollbackSeq(2))), "a refused regression does not move the floor");
    floor.advance(RollbackSeq(2)).expect("equal is not a regression");
}

#[test]
fn a_floor_ahead_of_the_journal_is_a_rollback() {
    // Discriminates: a journal that is behind a floor the host already observed is
    // a stale restore. Adopting it would silently replay work the floor says is
    // gone.
    let s = Scratch::new("floor-rollback");
    let h = hist(3);
    let path = s.path("journal");
    let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    fold_once(&mut host, &h, 1, 0, 0, "one message");
    let durable = host.kernel.state().commit_rev;
    drop(host);

    assert_eq!(
        open_with_floor(&path, &h, 2, durable.0).err(),
        None,
        "a floor at or behind the durable position is fine"
    );
    assert_eq!(
        open_with_floor(&path, &h, 3, durable.0 + 3).err(),
        Some(OpenError::Recover(RecoverError::RollbackDetected {
            durable: RollbackSeq(durable.0),
            floor: RollbackSeq(durable.0 + 3),
        }))
    );
}

#[test]
fn a_persisted_floor_detects_a_restore_that_a_live_position_would_accept() {
    // Discriminates: rollback detection compares the recovered position with the
    // floor it is given, so what matters is *which* live point was captured. A point
    // taken before the lost commit describes a position the restore can satisfy, and
    // handing it back accepts the restored journal. A point re-taken afterwards
    // reports the later commit and does detect the restore — the difference is
    // memory, not liveness. Only the value written outside the journal survives the
    // restore that removes the commits it counted (`docs/recovery-contract-spec.md`,
    // G2), which is why the floor is written after each commit and never moves
    // backwards.
    let s = Scratch::new("floor-persisted");
    let h = hist(4);
    let path = s.path("journal");
    let floor = FloorFile::new(&s.path("floor"), store());
    let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");

    fold_once(&mut host, &h, 1, 0, 1, "one");
    let stale_point = host.recovery_point().rollback_floor.expect("a committed position");
    assert_eq!(stale_point, RollbackSeq(1), "the live point reports the commit, not the floor");
    assert_eq!(host.persist_floor(&floor).expect("persist after the commit"), RollbackSeq(1));
    let ancient = fs::read(&path).expect("read the journal at one commit");

    fold_once(&mut host, &h, 2, 2, 3, "two");
    assert_eq!(host.persist_floor(&floor).expect("persist after the second commit"), RollbackSeq(2));
    let retaken_point = host.recovery_point().rollback_floor.expect("a committed position");
    assert_eq!(retaken_point, RollbackSeq(2), "a point taken after the commit reports it");
    drop(host);

    // A restore puts the older bytes back, so the journal is one commit behind a
    // floor that outlived it — the exact shape of the stale-restore case.
    fs::write(&path, &ancient).expect("restore the older journal");

    assert_eq!(
        open_with_floor(&path, &h, 2, stale_point.0).err(),
        None,
        "a point captured before the lost commit describes a position the restore satisfies"
    );
    assert_eq!(
        open_with_floor(&path, &h, 3, retaken_point.0).err(),
        Some(OpenError::Recover(RecoverError::RollbackDetected {
            durable: RollbackSeq(1),
            floor: RollbackSeq(2),
        })),
        "a point re-taken after the lost commit reports it, so liveness is not the difference"
    );
    assert_eq!(
        open_with_floor(&path, &h, 4, floor.read().expect("floor read").expect("persisted floor").0).err(),
        Some(OpenError::Recover(RecoverError::RollbackDetected {
            durable: RollbackSeq(1),
            floor: RollbackSeq(2),
        })),
        "the persisted floor is what makes the restore a rollback"
    );
}

#[test]
fn a_damaged_floor_fails_closed_instead_of_reading_as_absent() {
    // Discriminates: absent and damaged are different answers. Reading a damaged
    // floor as absent would turn a floor that exists into `fencing_only`.
    let s = Scratch::new("floor-damaged");
    let path = s.path("floor");
    let floor = FloorFile::new(&path, store());
    floor.advance(RollbackSeq(3)).expect("advance");

    let valid = fs::read(&path).expect("read floor");

    let mut bytes = valid.clone();
    bytes[20] ^= 0xff;
    fs::write(&path, &bytes).expect("write damaged floor");
    assert!(matches!(floor.read(), Err(FloorError::Checksum { .. })), "damage is an error, never `None`");

    fs::write(&path, &valid[..20]).expect("write short floor");
    assert!(matches!(floor.read(), Err(FloorError::Truncated { .. })));

    // Longer than one record is damage too: a floor is exactly one fixed-size
    // record, so surplus bytes mean this is not a floor this build wrote.
    let mut long = valid.clone();
    long.extend_from_slice(&[0u8; 4]);
    fs::write(&path, &long).expect("write long floor");
    assert_eq!(floor.read(), Err(FloorError::Trailing { len: 44 }));

    // A record that is internally consistent but names another store is a foreign
    // floor, not a damaged one, and still not `None`. The store field sits at
    // 12..28 (magic, major, minor, then the namespace) and the checksum is
    // recomputed so only the namespace differs.
    let mut foreign = valid.clone();
    foreign[12..28].copy_from_slice(&StoreId::new(9).0.to_le_bytes());
    let crc = crc32(&foreign[..36]);
    foreign[36..40].copy_from_slice(&crc.to_le_bytes());
    fs::write(&path, &foreign).expect("write foreign floor");
    assert_eq!(floor.read(), Err(FloorError::ForeignStore { expected: store(), found: StoreId::new(9) }));
}

#[test]
fn an_absent_floor_means_fencing_only() {
    // Discriminates: a host that never persisted a floor gets identity fencing and
    // no monotonicity claim, instead of an error or an invented zero.
    let s = Scratch::new("floor-absent");
    let h = hist(2);
    let path = s.path("journal");
    let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    fold_once(&mut host, &h, 1, 0, 0, "one message");
    drop(host);

    let floor = FloorFile::new(&s.path("floor"), store());
    assert_eq!(floor.read(), Ok(None));
    let recovered = open(&path, &h, 2).expect("fencing only is enough to recover");
    assert_eq!(recovered.kernel.state().commit_rev, CommitRev(1));
}

#[test]
fn an_interrupted_floor_update_keeps_the_previous_floor() {
    // Discriminates: the floor is replaced by rename, so every interruption before
    // the rename leaves the old value readable and the temp file harmless.
    let s = Scratch::new("floor-interrupted");
    let path = s.path("floor");
    let floor = FloorFile::new(&path, store());
    floor.advance(RollbackSeq(1)).expect("advance");

    for point in [FaultPoint::FloorWrite, FaultPoint::FloorSync, FaultPoint::FloorRename] {
        floor.inject(point);
        assert!(matches!(floor.advance(RollbackSeq(2)), Err(FloorError::Injected { at }) if at == point));
        assert_eq!(floor.armed(), 0, "the armed fault must be the one that fired");
        assert_eq!(floor.read(), Ok(Some(RollbackSeq(1))), "{point:?} keeps the previous floor readable");
    }

    // The rename succeeded and only the parent-directory sync was lost, so this
    // process reads the new floor. After a power loss in this window the directory
    // entry may still be the old one; that ambiguity is the filesystem's, and the
    // next advance below re-establishes whichever value survived.
    floor.inject(FaultPoint::FloorDirSync);
    assert!(matches!(floor.advance(RollbackSeq(2)), Err(FloorError::Injected { at }) if at == FaultPoint::FloorDirSync));
    assert_eq!(floor.armed(), 0, "the armed fault must be the one that fired");
    assert_eq!(
        floor.read(),
        Ok(Some(RollbackSeq(2))),
        "FloorDirSync means the rename landed and only its durability was lost: this process reads the new floor, and after a power loss in this window the directory entry may still be the old one"
    );

    floor.advance(RollbackSeq(2)).expect("the next advance overwrites any leftover temp");
    assert_eq!(floor.read(), Ok(Some(RollbackSeq(2))));
}

#[test]
fn the_floor_is_advanced_only_after_the_commit_is_durable() {
    // Discriminates: the floor names a position the file already holds. Persisting
    // after a failed commit would make the next recovery refuse a journal that lost
    // nothing.
    let s = Scratch::new("floor-after-commit");
    let h = hist(3);
    let path = s.path("journal");
    let floor = FloorFile::new(&s.path("floor"), store());
    let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    host.persist_floor(&floor).expect("persist the bootstrap floor");
    let boot_floor = host.recovery_point().rollback_floor.expect("a committed position");
    assert_eq!(floor.read(), Ok(Some(boot_floor)));

    fold_once(&mut host, &h, 1, 0, 0, "one message");
    let after = host.recovery_point().rollback_floor.expect("a committed position");
    assert_ne!(after, boot_floor, "the commit advanced the position");
    // Not yet persisted: the journal is already durable on its own.
    assert_eq!(floor.read(), Ok(Some(boot_floor)));
    // The previous writer exited, so the OS dropped its lock; recovery takes over
    // the same position without the floor having been written.
    drop(host);
    let mut host = open(&path, &h, 2).expect("a recovery sees the commit before any floor write");
    assert_eq!(host.kernel.state().commit_rev.0, after.0);

    let seq = host.persist_floor(&floor).expect("persist after the commit");
    assert_eq!(seq, after);
    assert_eq!(floor.read(), Ok(Some(after)));

    let view = host.kernel.issue_view(&h).expect("view");
    let op = range_op(host.kernel.view(view).expect("view"), 1, 1, "failed fold");
    let covered: Vec<MsgId> = h.items()[1..=1].iter().map(|m| m.id).collect();
    let prepared = host.kernel.prepare(&h, def(2, view, vec![op], cover_with(&h, &covered))).expect("prepared");
    host.journal.inject(FaultPoint::CommitWrite);
    assert!(host.accept(&prepared).is_err());
    assert_eq!(host.recovery_point().rollback_floor, Some(after), "a failed commit moves no position");
    assert_eq!(floor.read(), Ok(Some(after)));
    host.persist_floor(&floor).expect("persisting the unchanged position is a no-op advance");
}

#[test]
fn a_floor_for_another_store_is_refused_by_the_journal() {
    // Discriminates: a floor handle carries the namespace it belongs to, so a host
    // cannot persist its position into another store's floor.
    let s = Scratch::new("floor-foreign");
    let h = hist(2);
    let path = s.path("journal");
    let host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    let foreign = FloorFile::new(&s.path("floor"), StoreId::new(9));
    assert_eq!(
        host.persist_floor(&foreign),
        Err(FloorError::ForeignStore { expected: store(), found: StoreId::new(9) })
    );
    assert_eq!(foreign.read(), Ok(None), "a refused persist writes nothing");
}

// ---------------------------------------------------------------------------
// incompatible storage: every refusal is named, none of them falls back
// ---------------------------------------------------------------------------

#[test]
fn every_incompatible_format_is_refused_by_name() {
    // Discriminates: six different files that this build must not read, each with
    // its own answer. The failure this pins is a single one: any of them being
    // read as "empty", "as far as I got" or "my best guess". A journal that a
    // newer build wrote is not a damaged journal of this build, and a record with
    // a flag this build does not know is not a record whose kind is still true.
    let s = Scratch::new("format-refusals");
    let h = hist(2);
    let path = s.path("journal");
    DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    let valid = fs::read(&path).expect("read journal");

    // Shorter than a preamble: not a journal, and the length is reported.
    fs::write(&path, &valid[..10]).expect("write short file");
    assert_eq!(Journal::read(&path, store()), Err(StoreError::TruncatedPreamble { len: 10 }));

    // A different magic is a different kind of file, not this format with damage.
    let mut bad_magic = valid.clone();
    bad_magic[0] ^= 0xff;
    fs::write(&path, &bad_magic).expect("write bad magic");
    assert!(matches!(Journal::read(&path, store()), Err(StoreError::BadPreamble { .. })));

    // The preamble is one checksummed record: a flipped byte inside it is damage,
    // and is reported as the checksum before anything in it is believed.
    let mut bad_crc = valid.clone();
    bad_crc[20] ^= 0xff;
    fs::write(&path, &bad_crc).expect("write damaged preamble");
    assert!(matches!(Journal::read(&path, store()), Err(StoreError::PreambleChecksum { .. })));

    // A flag this build does not define changes what the records may mean, so a
    // valid checksum does not make the file readable.
    let mut flagged = valid.clone();
    flagged[12..16].copy_from_slice(&1u32.to_le_bytes());
    let crc = crc32(&flagged[..32]);
    flagged[32..36].copy_from_slice(&crc.to_le_bytes());
    fs::write(&path, &flagged).expect("write flagged preamble");
    assert_eq!(Journal::read(&path, store()), Err(StoreError::UnsupportedFlags { flags: 1 }));

    // Reserved header bytes are set with the checksum recomputed, so this is a
    // record a future format would write, not a torn one. Interpretation refuses
    // it; the damage path must not get the chance to call it a tail.
    let commit_at = valid.len() - (FRAME_HEADER_LEN + 8);
    let mut reserved = valid.clone();
    reserved[commit_at + 9] = 1;
    let crc = crc32_pair(&reserved[commit_at..commit_at + 12], &reserved[commit_at + 16..]);
    reserved[commit_at + 12..commit_at + 16].copy_from_slice(&crc.to_le_bytes());
    fs::write(&path, &reserved).expect("write reserved bits");
    assert_eq!(
        Journal::read(&path, store()),
        Err(StoreError::CorruptFrame {
            at: commit_at,
            defect: FrameDefect::ReservedBits { reserved: [1, 0, 0] }
        })
    );

    // A commit body is exactly one revision. Four bytes is a frame this format
    // does not have, not a revision whose upper half went missing.
    let mut extended = valid.clone();
    let at = extended.len();
    extended.extend_from_slice(&frame_bytes(KIND_COMMIT, &[1, 2, 3, 4]));
    fs::write(&path, &extended).expect("write short commit body");
    assert_eq!(
        Journal::read(&path, store()),
        Err(StoreError::CorruptFrame { at, defect: FrameDefect::CommitBodyLength { len: 4 } })
    );
}

// ---------------------------------------------------------------------------
// the durability gate: revision contiguity, namespace, and no committed state
// ---------------------------------------------------------------------------

#[test]
fn the_durability_gate_refuses_a_revision_that_is_not_the_next_one() {
    // Discriminates: the gate is what keeps the log a chain. Without it a caller
    // that skipped a revision would leave a hole recovery cannot distinguish from
    // a lost commit, and a candidate from another store would put two namespaces
    // in one file. The honest candidate below is accepted in the same test, so the
    // refusals are not "this method always fails".
    let s = Scratch::new("gate");
    let h = hist(2);
    let path = s.path("journal");
    let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    let before = host.kernel.state().clone();
    let records_before = Journal::read(&path, store()).expect("read").records.len();

    let mut skipped = before.clone();
    skipped.commit_rev = CommitRev(before.commit_rev.0 + 2);
    assert_eq!(
        host.durably_record(&skipped),
        Err(DurableError::NotDurable(DurabilityError::NotNextCommit {
            last: before.commit_rev.0,
            candidate: skipped.commit_rev.0
        }))
    );
    assert_eq!(host.kernel.state(), &before);
    assert_eq!(
        Journal::read(&path, store()).expect("read").records.len(),
        records_before,
        "a refused revision writes nothing"
    );

    let mut next = before.clone();
    next.commit_rev = CommitRev(before.commit_rev.0 + 1);
    assert_eq!(host.durably_record(&next), Ok(next.commit_rev));
    assert_eq!(host.journal.last_commit_rev(), Some(next.commit_rev));

    let at = host.journal.valid_len();
    let mut foreign = before.clone();
    foreign.commit_rev = CommitRev(next.commit_rev.0 + 1);
    foreign.store = StoreId::new(9);
    assert_eq!(
        host.durably_record(&foreign),
        Err(DurableError::Store(StoreError::MixedStore { at, expected: store(), found: StoreId::new(9) }))
    );
}

#[test]
fn a_journal_without_a_committed_state_cannot_take_a_write() {
    // Discriminates: `NoCommittedState` is the answer for a file that has a
    // preamble and nothing else — a bootstrap that died before its first pair. It
    // must be a refusal, not "the last revision is zero", because appending would
    // make a log whose first pair claims to continue nothing.
    let s = Scratch::new("no-commit");
    let h = hist(1);
    let path = s.path("journal");
    Journal::create(&path, store()).expect("create");
    let journal = Journal::open_for_append(&path, store()).expect("open");
    assert_eq!(journal.last_commit_rev(), None);

    let kernel = Kernel::with_identity(store(), Incarnation::new(1), &h);
    let mut host = DurableHost { journal, kernel, history: h.clone() };
    let mut candidate = host.kernel.state().clone();
    candidate.commit_rev = CommitRev(1);
    assert_eq!(
        host.durably_record(&candidate),
        Err(DurableError::NotDurable(DurabilityError::NoCommittedState))
    );
    assert_eq!(fs::read(&path).expect("read").len(), PREAMBLE_LEN, "a refused write leaves the preamble alone");
}

#[test]
fn a_payload_sync_failure_never_leaves_a_commit_behind() {
    // Discriminates the *order* of the pair, not just its two calls. Two faults are
    // armed: the payload sync and the commit write. In the protocol the sync is
    // reached first, so the error is the sync and the commit write is still armed
    // — nothing has written, or even started writing, a commit frame that names a
    // payload the device was not asked to keep. An implementation that wrote the
    // commit first consumes the other fault and reports the wrong boundary.
    let s = Scratch::new("pair-order");
    let h = hist(2);
    let path = s.path("journal");
    let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    let before = host.kernel.state().clone();
    let valid_len = host.journal.valid_len();

    let mut candidate = before.clone();
    candidate.commit_rev = CommitRev(before.commit_rev.0 + 1);
    host.journal.inject(FaultPoint::PayloadSync);
    host.journal.inject(FaultPoint::CommitWrite);
    assert_eq!(
        host.durably_record(&candidate),
        Err(DurableError::Store(StoreError::Injected { at: FaultPoint::PayloadSync })),
        "the payload sync is the first boundary the pair reaches"
    );
    assert_eq!(
        host.journal.armed(),
        1,
        "the commit write was never attempted, so its fault is still armed"
    );
    assert_eq!(host.kernel.state(), &before);
    assert_eq!(host.journal.valid_len(), valid_len);

    // The rollback succeeded, so the file is exactly what it was: one committed
    // pair and no candidate behind it.
    let scanned = Journal::read(&path, store()).expect("read");
    assert_eq!(scanned.records.len(), 2, "the bootstrap pair only");
    assert_eq!(scanned.tail, None);
    assert_eq!(scanned.tail_kind(), TailKind::Clean);
    // The previous writer exited, so the OS dropped its lock.
    drop(host);
    let recovered = open(&path, &h, 2).expect("recover");
    assert_eq!(recovered.kernel.state().commit_rev, before.commit_rev);
}

#[test]
fn injected_commit_sync_failure_reports_and_never_publishes() {
    // Discriminates: the commit frame's sync is the step that makes the pair
    // durable. A failure there must (a) reach the caller as a store error,
    // (b) leave the kernel where it was, and (c) put the file back to the previous
    // committed boundary rather than leaving a pair nobody vouched for. The armed
    // fault is asserted to have fired, so this test fails if the sync is skipped,
    // not only if it returns the wrong thing.
    let s = Scratch::new("commit-sync");
    let h = hist(2);
    let path = s.path("journal");
    let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    let before = host.kernel.state().clone();
    let valid_len = host.journal.valid_len();

    let mut candidate = before.clone();
    candidate.commit_rev = CommitRev(before.commit_rev.0 + 1);
    host.journal.inject(FaultPoint::CommitSync);
    assert_eq!(
        host.durably_record(&candidate),
        Err(DurableError::Store(StoreError::Injected { at: FaultPoint::CommitSync }))
    );
    assert_eq!(host.journal.armed(), 0, "the armed fault is the one that fired");
    assert_eq!(host.kernel.state(), &before);
    assert_eq!(host.journal.valid_len(), valid_len, "the pair was rolled back");

    let scanned = Journal::read(&path, store()).expect("read");
    assert_eq!(scanned.records.len(), 2, "only the bootstrap pair survives");
    assert_eq!(scanned.tail, None);
    // The previous writer exited, so the OS dropped its lock.
    drop(host);
    let recovered = open(&path, &h, 2).expect("recover");
    assert_eq!(recovered.kernel.state().commit_rev, before.commit_rev);
}

// ---------------------------------------------------------------------------
// compaction
// ---------------------------------------------------------------------------

#[test]
fn compaction_replaces_the_journal_with_the_committed_state() {
    // Discriminates: the file after a compaction is one committed pair, and that
    // pair is the state the caller had durable — not an earlier one, not a merged
    // one. The offsets are asserted too, because a checkpoint whose commit frame
    // did not land would still leave the pair readable but uncommitted.
    let s = Scratch::new("compact-collapses");
    let h = hist(6);
    let path = s.path("journal");
    let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    fold_once(&mut host, &h, 1, 0, 0, "one");
    fold_once(&mut host, &h, 2, 1, 1, "two");
    let tip = host.kernel.state().clone();
    let before = fs::metadata(&path).expect("metadata").len() as usize;
    assert_eq!(host.journal.records(), 6, "the bootstrap pair plus two appends");

    let compacted = host.compact().expect("compacted");
    assert_eq!(compacted.commit_rev, tip.commit_rev);
    assert_eq!(compacted.bytes_before, before);
    assert_eq!(compacted.records_removed, 4);
    assert!(compacted.bytes_after < compacted.bytes_before);
    assert_eq!(host.journal.records(), 2);
    assert_eq!(host.journal.last_commit_rev(), Some(tip.commit_rev));
    assert_eq!(fs::metadata(&path).expect("metadata").len() as usize, compacted.bytes_after);
    assert!(!s.path("journal.compact.tmp").exists(), "the temporary file is gone");

    let scanned = Journal::read(&path, store()).expect("read back");
    assert_eq!(scanned.records.len(), 2);
    assert_eq!(scanned.tail, None);
    assert_eq!(scanned.valid_len, compacted.bytes_after);
    assert_eq!(scanned.committed_len, compacted.bytes_after);

    // The previous writer exited, so the OS dropped its lock.
    drop(host);
    let recovered = open(&path, &h, 2).expect("recover");
    assert!(same_payload(recovered.kernel.state(), &tip));
}

#[test]
fn a_checkpoint_of_any_state_but_the_tip_is_refused() {
    // Discriminates: compaction rewrites committed history, so the candidate must
    // be exactly the durable tip. An older state would drop an acknowledged commit;
    // a later one would claim a revision the file never made durable.
    let s = Scratch::new("compact-not-tip");
    let h = hist(3);
    let path = s.path("journal");
    let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    let older = host.kernel.state().clone();
    fold_once(&mut host, &h, 1, 0, 0, "one");
    let before = fs::read(&path).expect("bytes");

    assert_eq!(
        host.journal.compact(&older),
        Err(StoreError::NotTheTip { durable: Some(CommitRev(1)), candidate: CommitRev(0) })
    );
    let mut ahead = host.kernel.state().clone();
    ahead.commit_rev = CommitRev(7);
    assert_eq!(
        host.journal.compact(&ahead),
        Err(StoreError::NotTheTip { durable: Some(CommitRev(1)), candidate: CommitRev(7) })
    );
    let mut foreign = host.kernel.state().clone();
    foreign.store = StoreId::new(4);
    assert!(matches!(host.journal.compact(&foreign), Err(StoreError::MixedStore { .. })));

    assert_eq!(fs::read(&path).expect("bytes"), before, "a refused compaction writes nothing");
    assert!(!s.path("journal.compact.tmp").exists());
    fold_once(&mut host, &h, 2, 1, 1, "two");
    assert_eq!(host.kernel.state().commit_rev, CommitRev(2));
}

#[test]
fn an_interrupted_compaction_leaves_the_journal_recoverable() {
    // Discriminates: every step before the rename must leave the long journal as
    // the only file that exists. If a torn or unsynced temporary file could be
    // renamed, or if a failed write left the journal's position moved, an
    // interruption would be able to lose the tip.
    for point in [FaultPoint::CompactWrite, FaultPoint::CompactSync, FaultPoint::CompactRename] {
        let s = Scratch::new(&format!("compact-fault-{point:?}"));
        let h = hist(4);
        let path = s.path("journal");
        let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
        fold_once(&mut host, &h, 1, 0, 0, "one");
        let before = fs::read(&path).expect("bytes");
        let bytes_before = before.len();

        host.journal.inject(point);
        assert_eq!(host.compact().err(), Some(DurableError::Store(StoreError::Injected { at: point })));
        assert_eq!(host.journal.armed(), 0, "{point:?}: the injected fault is what failed");
        assert_eq!(fs::read(&path).expect("bytes"), before, "{point:?}: the journal is untouched");
        assert!(!s.path("journal.compact.tmp").exists(), "{point:?}: no temporary file is left");
        assert_eq!(host.journal.valid_len(), bytes_before, "{point:?}");
        assert_eq!(host.journal.records(), 4, "{point:?}");
        drop(host);

        let mut recovered = open(&path, &h, 2).expect("recover");
        assert_eq!(recovered.kernel.state().commit_rev, CommitRev(1), "{point:?}");
        fold_once(&mut recovered, &h, 2, 1, 1, "two");
        assert_eq!(recovered.kernel.state().commit_rev, CommitRev(2), "{point:?}");
    }
}

#[test]
fn a_replacement_whose_directory_sync_failed_is_reported_and_still_valid() {
    // Discriminates: once the rename has happened the caller may not be told that
    // nothing changed. What it may be told is that the replacement is not yet known
    // to survive a crash — and the file it has is a valid checkpoint of the tip,
    // so the journal stays usable instead of being poisoned.
    let s = Scratch::new("compact-dirsync");
    let h = hist(3);
    let path = s.path("journal");
    let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    fold_once(&mut host, &h, 1, 0, 0, "one");
    let tip = host.kernel.state().clone();

    host.journal.inject(FaultPoint::CompactDirSync);
    assert_eq!(
        host.compact().err(),
        Some(DurableError::Store(StoreError::Injected { at: FaultPoint::CompactDirSync }))
    );
    assert_eq!(host.journal.armed(), 0);
    assert_eq!(Journal::read(&path, store()).expect("read").records.len(), 2, "the checkpoint is in place");
    // The previous writer exited, so the OS dropped its lock.
    drop(host);
    let recovered = open(&path, &h, 3).expect("recover");
    assert!(same_payload(recovered.kernel.state(), &tip));
}

#[test]
fn an_append_after_compaction_lands_in_the_replaced_file() {
    // Discriminates: the rename replaces the inode. A journal that kept the old
    // descriptor would keep appending to a file nobody can open again, so the
    // commit would be durable for the writer and invisible to every reader.
    let s = Scratch::new("compact-reopen");
    let h = hist(4);
    let path = s.path("journal");
    let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    fold_once(&mut host, &h, 1, 0, 0, "one");
    host.compact().expect("compacted");
    fold_once(&mut host, &h, 2, 1, 1, "two");

    let scanned = Journal::read(&path, store()).expect("read");
    assert_eq!(scanned.records.len(), 4, "the checkpoint pair plus the append");
    // The previous writer exited, so the OS dropped its lock.
    drop(host);
    let recovered = open(&path, &h, 2).expect("recover");
    assert_eq!(recovered.kernel.state().commit_rev, CommitRev(2));
}

#[test]
fn compaction_keeps_the_spent_ledger_and_the_floor() {
    // Discriminates: a checkpoint carries the whole state, so the guarantee that a
    // dead lifetime cannot come back must survive it — and the revision does not
    // move, so the floor keeps its value and keeps fencing.
    let s = Scratch::new("compact-identity");
    let h = hist(3);
    let path = s.path("journal");
    let floor = FloorFile::new(&s.path("floor"), store());
    let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    fold_once(&mut host, &h, 1, 0, 0, "one");
    assert_eq!(host.persist_floor(&floor).expect("floor"), RollbackSeq(1));

    host.compact().expect("compacted");
    assert_eq!(host.kernel.state().commit_rev, CommitRev(1));
    assert_eq!(host.recovery_point().rollback_floor, Some(RollbackSeq(1)));
    assert_eq!(floor.read().expect("floor read"), Some(RollbackSeq(1)));
    drop(host);

    assert_eq!(
        open(&path, &h, 1).err(),
        Some(OpenError::Recover(RecoverError::IdentityReuse { incarnation: Incarnation::new(1) }))
    );
    let recovered = open_with_floor(&path, &h, 2, 1).expect("recover under the floor");
    assert_eq!(recovered.kernel.state().commit_rev, CommitRev(1));
    assert!(recovered.kernel.state().spent.contains(&Incarnation::new(1)));
    assert!(matches!(
        open_with_floor(&path, &h, 3, 2),
        Err(OpenError::Recover(RecoverError::RollbackDetected { .. }))
    ));
}

#[test]
fn recovery_after_compaction_writes_nothing() {
    // Discriminates: making recovery cheap must not have made it a writer. The
    // bytes are compared before and after a recovery, so any repair (truncating a
    // tail, rewriting a preamble) shows up as a failure.
    let s = Scratch::new("compact-readonly");
    let h = hist(3);
    let path = s.path("journal");
    let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    fold_once(&mut host, &h, 1, 0, 0, "one");
    host.compact().expect("compacted");
    drop(host);

    let before = fs::read(&path).expect("bytes");
    let recovered = open(&path, &h, 2).expect("recover");
    assert_eq!(fs::read(&path).expect("bytes"), before, "recovery is still read-only after a compaction");
    assert_eq!(recovered.journal.valid_len(), before.len());
    assert_eq!(recovered.journal.records(), 2);
}

// ---------------------------------------------------------------------------
// streaming recovery
// ---------------------------------------------------------------------------

/// The committed state as the materialising path reaches it: read every record,
/// then replay the pair rules over them.
fn committed_via_records(path: &Path, expected: StoreId) -> Result<Option<State>, OpenError> {
    let scanned = Journal::read(path, expected).map_err(OpenError::Store)?;
    let log = Log { records: scanned.records };
    match log.recover() {
        Ok(state) => Ok(Some(state)),
        Err(RecoverError::Empty) => Ok(None),
        Err(error) => Err(OpenError::Recover(error)),
    }
}

/// The committed state as the streaming path reaches it.
fn committed_via_stream(path: &Path, expected: StoreId) -> Result<Option<State>, OpenError> {
    Ok(Journal::read_latest(path, expected)?.state)
}

/// Write `bytes` and require both readers to reach `expected`.
fn both_readers_agree(s: &Scratch, name: &str, bytes: &[u8], expected: Result<Option<State>, OpenError>) {
    let path = s.path(name);
    fs::write(&path, bytes).expect("write case");
    assert_eq!(committed_via_records(&path, store()), expected, "{name}: record scan");
    assert_eq!(committed_via_stream(&path, store()), expected, "{name}: streaming scan");
}

#[test]
fn the_streamed_scan_agrees_with_the_log_at_every_truncation() {
    // Discriminates: streaming must not become a second, gentler reader. For every
    // prefix of a real journal — every cut a crash could leave — both scans must
    // reach the same verdict: the same state, or the same error, with the same
    // offsets and the same tail.
    let s = Scratch::new("stream-truncation");
    let h = hist(4);
    let path = s.path("journal");
    let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    fold_once(&mut host, &h, 1, 0, 1, "first two");
    fold_once(&mut host, &h, 2, 2, 2, "third");
    drop(host);
    let bytes = fs::read(&path).expect("bytes");
    let cut_path = s.path("cut");

    for cut in 0..=bytes.len() {
        fs::write(&cut_path, &bytes[..cut]).expect("write cut");
        match (Journal::read(&cut_path, store()), Journal::read_latest(&cut_path, store())) {
            (Ok(records), Ok(latest)) => {
                assert_eq!(records.valid_len, latest.valid_len, "cut {cut}");
                assert_eq!(records.committed_len, latest.committed_len, "cut {cut}");
                assert_eq!(records.file_len, latest.file_len, "cut {cut}");
                assert_eq!(records.tail, latest.tail, "cut {cut}");
                assert_eq!(records.records.len(), latest.records, "cut {cut}");
            }
            (Err(_), Err(_)) => {}
            (left, right) => panic!("cut {cut}: one scan refused what the other accepted: {left:?} / {right:?}"),
        }
        assert_eq!(
            committed_via_records(&cut_path, store()),
            committed_via_stream(&cut_path, store()),
            "cut {cut}"
        );
    }
}

#[test]
fn the_streamed_scan_refuses_the_same_sequences_as_the_log() {
    // Discriminates: the streaming sink applies the pair rules itself. An orphan
    // commit, two payloads with no commit between them, and a duplicated pair must
    // all fail closed, at the same record index, with the same error the in-memory
    // replay produces.
    let s = Scratch::new("stream-semantics");
    let h = hist(2);
    let path = s.path("journal");
    DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    let preamble = fs::read(&path).expect("preamble")[..PREAMBLE_LEN].to_vec();
    let state = Kernel::with_identity(store(), Incarnation::new(1), &h).state().clone();
    let rev = state.commit_rev;

    let mut orphan = preamble.clone();
    orphan.extend_from_slice(&commit_frame_bytes(rev.0));
    both_readers_agree(
        &s,
        "orphan-commit",
        &orphan,
        Err(OpenError::Recover(RecoverError::OrphanCommit { at: 0, commit_rev: rev })),
    );

    let mut two_payloads = preamble.clone();
    two_payloads.extend_from_slice(&frame_bytes(KIND_PAYLOAD, &encode_state(&state)));
    two_payloads.extend_from_slice(&frame_bytes(KIND_PAYLOAD, &encode_state(&state)));
    both_readers_agree(
        &s,
        "payload-then-payload",
        &two_payloads,
        Err(OpenError::Recover(RecoverError::PayloadMismatch {
            at: 0,
            expected: None,
            found: Some(rev),
        })),
    );

    let mut duplicated = preamble.clone();
    for _ in 0..2 {
        duplicated.extend_from_slice(&frame_bytes(KIND_PAYLOAD, &encode_state(&state)));
        duplicated.extend_from_slice(&commit_frame_bytes(rev.0));
    }
    both_readers_agree(
        &s,
        "duplicated-pair",
        &duplicated,
        Err(OpenError::Recover(RecoverError::PayloadMismatch {
            at: 2,
            expected: Some(CommitRev(rev.0 + 1)),
            found: Some(rev),
        })),
    );
}

#[test]
fn a_checkpoint_of_a_different_state_at_the_same_revision_is_refused() {
    // Discriminates: the revision is not the identity of a state. A candidate with
    // the durable revision but a different spent ledger would, if checkpointed,
    // replace acknowledged state with state the journal never held — here, one
    // that never spent a lifetime it did spend. The journal must stay
    // byte-identical and keep recovering the committed tip.
    let s = Scratch::new("compact-tip-content");
    let h = hist(3);
    let path = s.path("journal");
    let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    fold_once(&mut host, &h, 1, 0, 0, "one");
    let tip = host.kernel.state().clone();
    let mut impostor = tip.clone();
    impostor.spent.insert(Incarnation::new(9));
    assert_eq!(impostor.commit_rev, tip.commit_rev, "the revision cannot tell them apart");
    assert_ne!(encode_state(&impostor), encode_state(&tip), "the encoded states differ");

    let before = std::fs::read(&path).expect("read");
    assert_eq!(
        host.journal.compact(&impostor).err(),
        Some(StoreError::TipMismatch { commit_rev: tip.commit_rev })
    );
    assert_eq!(std::fs::read(&path).expect("read"), before, "the journal is untouched");
    assert_eq!(host.journal.last_commit_rev(), Some(tip.commit_rev));
    // A fresh incarnation, because the tip has spent the one that wrote it.
    // The previous writer exited, so the OS dropped its lock.
    drop(host);
    let recovered = open(&path, &h, 2).expect("recover");
    assert!(same_payload(recovered.kernel.state(), &tip));
}

#[test]
fn an_append_after_a_failed_directory_sync_completes_it_before_writing() {
    // Discriminates: after a rename whose directory sync failed, the replacement is
    // visible but its name is not known to survive a crash. A journal that simply
    // kept appending would acknowledge commits into a file that a crash can leave
    // unreachable, so the next append must discharge that sync first — and when the
    // sync fails it must write nothing rather than write past the obligation.
    let s = Scratch::new("compact-dir-pending");
    let h = hist(4);
    let path = s.path("journal");
    let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    fold_once(&mut host, &h, 1, 0, 0, "one");

    host.journal.inject(FaultPoint::CompactDirSync);
    assert_eq!(
        host.compact().err(),
        Some(DurableError::Store(StoreError::Injected { at: FaultPoint::CompactDirSync }))
    );
    let replaced = Journal::read(&path, store()).expect("read");
    assert_eq!(replaced.records.len(), 2, "the checkpoint is in place");
    let len_after_rename = std::fs::metadata(&path).expect("metadata").len();

    // The pending sync is retried before any bytes are appended, and a failed retry
    // refuses the append instead of acknowledging a commit.
    let state = host.kernel.state().clone();
    host.journal.inject(FaultPoint::CompactDirSync);
    assert_eq!(
        host.journal.append(&state).err(),
        Some(StoreError::Injected { at: FaultPoint::CompactDirSync })
    );
    assert_eq!(std::fs::metadata(&path).expect("metadata").len(), len_after_rename, "nothing was written");
    assert_eq!(Journal::read(&path, store()).expect("read").records.len(), 2);

    // Once the sync succeeds, the next commit lands and recovery sees it.
    fold_once(&mut host, &h, 2, 1, 1, "two");
    assert_eq!(Journal::read(&path, store()).expect("read").records.len(), 4);
    // The previous writer exited, so the OS dropped its lock.
    drop(host);
    let recovered = open(&path, &h, 2).expect("recover");
    assert_eq!(recovered.kernel.state().commit_rev, CommitRev(2));
}

#[test]
fn a_stale_checkpoint_temporary_file_is_removed_before_the_write() {
    // Discriminates: a temporary file left behind by a process that died before
    // its rename is garbage, not a checkpoint. It is deleted rather than adopted,
    // and its presence must not stop the next compaction from running.
    let s = Scratch::new("stale-temp");
    let h = hist(3);
    let path = s.path("journal");
    let temp = s.path("journal.compact.tmp");
    let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    fold_once(&mut host, &h, 1, 0, 0, "fold 0");
    let before = fs::read(&path).expect("journal bytes");

    fs::write(&temp, vec![0xAB; 4096]).expect("stale temporary file");
    assert!(temp.exists());

    let compaction = host.compact().expect("compact");
    assert!(!temp.exists(), "the stale temporary file is gone");
    assert_eq!(compaction.commit_rev, host.kernel.state().commit_rev);
    assert_eq!(fs::read(&path).expect("journal bytes").len(), compaction.bytes_after);
    assert_ne!(fs::read(&path).expect("journal bytes"), before, "the journal was replaced");

    let scan = Journal::read(&path, store()).expect("scan");
    assert_eq!(scan.records.len(), 2);
}

/// Fold a span and name the blocks it consumes, so the parent records the edge.
fn fold_consuming(
    host: &mut DurableHost,
    h: &History,
    proposal: u64,
    start: usize,
    end: usize,
    children: Vec<BlockId>,
    summary: &str,
) -> BlockId {
    let covered: Vec<MsgId> = h.items()[start..=end].iter().map(|m| m.id).collect();
    let view = host.kernel.issue_view(h).expect("view");
    let refs: Vec<_> = (start..=end)
        .map(|i| host.kernel.view(view).expect("view exists").msg_ref_at(i).expect("ref"))
        .collect();
    let op = Op::Fold { sources: refs, children, summary: summary.to_string(), tier: 2 };
    let prepared: Prepared =
        host.kernel.prepare(h, def(proposal, view, vec![op], cover_with(h, &covered))).expect("prepared");
    match host.accept(&prepared).expect("accepted").0 {
        AcceptOutcome::Committed { blocks, .. } => blocks[0],
        other => panic!("expected a commit, got {other:?}"),
    }
}

#[test]
fn an_invalidating_rewrite_of_a_consumer_drops_the_retired_child_and_recovers() {
    // Discriminates: a retired block names the block that consumed it. When a
    // rewrite invalidates the consumer, the child cannot be kept -- the name it
    // carries would point at a block the same reconciliation removed, which is
    // exactly the shape recovery refuses. The durable host must therefore write a
    // state it can open again, and the rewritten history must still be
    // projectable afterwards.
    let s = Scratch::new("rewrite-consumer");
    let path = s.path("journal");
    let mut h = hist(6);
    let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    let child = fold_once(&mut host, &h, 1, 0, 1, "the child");
    let parent = fold_consuming(&mut host, &h, 2, 2, 3, vec![child], "the parent");
    assert_eq!(host.kernel.state().blocks[&child].status, BlockStatus::Retired(Retirement::Consumed(parent)));

    let mut authored = h.carry_all();
    authored[2].content = "rewritten under the parent".to_string();
    h.rewrite(&authored).expect("rewrite");
    host.history = h.clone();

    let (outcome, durable) = host.reconcile().expect("reconcile");
    let commit_rev = match outcome {
        Reconciliation::Reconciled { kept, invalidated, commit_rev, .. } => {
            assert!(kept.is_empty(), "the child cannot outlive the parent that consumed it: {kept:?}");
            let mut expected = vec![child, parent];
            expected.sort();
            assert_eq!(invalidated, expected, "the rewritten parent and the child it consumed both go");
            commit_rev
        }
        other => panic!("expected a reconciliation, got {other:?}"),
    };
    assert_eq!(durable, Some(commit_rev));
    assert!(host.kernel.state().blocks.values().all(|b| b.is_invalidated()), "both are retired in place");
    assert!(host.kernel.state().validate_provenance().is_ok(), "the written state must be one recovery accepts");

    drop(host);
    let mut host = open(&path, &h, 2).expect("the rewritten state recovers");
    assert_eq!(host.kernel.state().commit_rev, commit_rev);
    assert!(host.kernel.state().blocks.values().all(|b| b.is_invalidated()));

    // Explicit re-projection: the surviving messages are restated as retained.
    let view = host.kernel.issue_view(&h).expect("view");
    let prepared = host
        .kernel
        .prepare(&h, def(3, view, vec![], carry_all(&h)))
        .expect("re-projection prepared");
    match host.accept(&prepared).expect("re-projection accepted").0 {
        AcceptOutcome::Committed { blocks, .. } => assert!(blocks.is_empty(), "retention only"),
        other => panic!("a repair must commit, got {other:?}"),
    }
    assert_eq!(host.kernel.state().accounting.len(), h.items().len());

    // And normal work continues on top of the repaired accounting.
    let again = fold_once(&mut host, &h, 4, 0, 1, "the corrected span");
    // The previous writer exited, so the OS dropped its lock.
    drop(host);
    let recovered = open(&path, &h, 3).expect("recover after re-projection");
    assert_eq!(recovered.kernel.state().blocks.len(), 3, "two tombstones and the new block");
    assert!(recovered.kernel.state().blocks[&again].is_active());
    assert_eq!(
        recovered.kernel.state().blocks.values().filter(|b| b.is_invalidated()).count(),
        2,
        "the invalidated pair is still there, retired"
    );
    assert_eq!(recovered.kernel.state().accounting.len(), h.items().len());
}

#[test]
fn the_durability_gate_refuses_a_projection_recovery_would_reject() {
    // Discriminates: the gate checked provenance only, while recovery also checks
    // the projection. A caller-supplied candidate with a dangling cover or a
    // contradictory entry therefore passed the gate and was written, and the next
    // process could not open the journal it had acknowledged.
    let s = Scratch::new("projection-gate");
    let path = s.path("journal");
    let h = hist(4);
    let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    let block = fold_once(&mut host, &h, 1, 0, 1, "the pair");
    assert_eq!(host.journal.last_commit_rev(), Some(CommitRev(1)));

    let dangling = {
        let mut candidate = host.kernel.state().clone();
        candidate.commit_rev = CommitRev(candidate.commit_rev.0 + 1);
        candidate.accounting.get_mut(&MsgId(1)).expect("accounted").cover = Some(BlockId(99));
        candidate
    };
    let before = fs::read(&path).expect("journal bytes");
    let refused = host.durably_record(&dangling).expect_err("a dangling cover must not be written");
    assert_eq!(
        refused,
        DurableError::NotDurable(DurabilityError::InvalidState(Fault::Projection(
            ProjectionError::DanglingCover { msg: MsgId(1), block: BlockId(99) }
        ))),
        "the gate must apply the check recovery applies"
    );
    assert_eq!(fs::read(&path).expect("journal bytes"), before, "a refused state writes nothing");

    let contradictory = {
        let mut candidate = host.kernel.state().clone();
        candidate.commit_rev = CommitRev(candidate.commit_rev.0 + 1);
        let entry = candidate.accounting.get_mut(&MsgId(2)).expect("accounted");
        entry.retain = true;
        entry.omit = Some(OmitReason::PolicyBudget);
        candidate
    };
    let refused = host.durably_record(&contradictory).expect_err("a contradictory entry must not be written");
    assert_eq!(
        refused,
        DurableError::NotDurable(DurabilityError::InvalidState(Fault::Projection(
            ProjectionError::Contradictory(MsgId(2))
        )))
    );
    assert_eq!(fs::read(&path).expect("journal bytes"), before, "a refused state writes nothing");

    // A legal post-rewrite gap is still writable: refusing gaps would make the
    // re-projection path impossible.
    let gapped = {
        let mut candidate = host.kernel.state().clone();
        candidate.commit_rev = CommitRev(candidate.commit_rev.0 + 1);
        candidate.accounting.clear();
        candidate
    };
    assert!(host.durably_record(&gapped).is_ok(), "an empty accounting map is a legal gap, not damage");
    assert!(host.kernel.state().blocks.contains_key(&block));
}

#[test]
fn the_durability_gate_refuses_a_candidate_that_widens_the_presentation_lease() {
    // Discriminates: the gate applied the provenance and projection checks, but a
    // candidate could still carry more presentations than a kernel ever keeps.
    // Every payload carries the whole retained set, so a public `durably_record`
    // that accepted such a state would let the durable copy grow without bound
    // even though every issuing kernel stays inside the lease.
    let s = Scratch::new("oversized-gate");
    let path = s.path("journal");
    let h = hist(4);
    let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    fold_once(&mut host, &h, 1, 0, 1, "the pair");
    for _ in 0..=MAX_RETAINED_VIEWS {
        host.kernel.issue_view(&h).expect("issue a named view");
    }
    assert_eq!(host.kernel.state().views.len(), MAX_RETAINED_VIEWS, "an issuing kernel keeps the lease");

    let oversized = {
        let mut candidate = host.kernel.state().clone();
        candidate.commit_rev = CommitRev(candidate.commit_rev.0 + 1);
        let retained = candidate.views.values().next().expect("a retained view").clone();
        let key = ViewId(candidate.next_view + 1);
        let mut extra = retained;
        extra.id = key;
        candidate.views.insert(key, extra);
        candidate
    };
    let before = fs::read(&path).expect("journal bytes");
    let refused = host.durably_record(&oversized).expect_err("a state over the lease must not be written");
    assert_eq!(
        refused,
        DurableError::NotDurable(DurabilityError::OversizedPresentation {
            retained: MAX_RETAINED_VIEWS + 1,
            cap: MAX_RETAINED_VIEWS
        }),
        "the write gate must not let a caller widen the lease"
    );
    assert_eq!(fs::read(&path).expect("journal bytes"), before, "a refused state writes nothing");
}

#[test]
fn the_durability_gate_refuses_a_state_that_recovery_would_reject() {
    // Discriminates: the journal is the only copy that survives the process, so a
    // state whose provenance graph is incoherent must never reach it. Writing it
    // would leave a journal no later process can open, which is worse than
    // refusing the commit that asked for it.
    let s = Scratch::new("invalid-gate");
    let path = s.path("journal");
    let h = hist(6);
    let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    let child = fold_once(&mut host, &h, 1, 0, 1, "the child");
    let parent = fold_consuming(&mut host, &h, 2, 2, 3, vec![child], "the parent");
    assert_eq!(host.journal.last_commit_rev(), Some(CommitRev(2)));

    // The shape reconciliation used to produce: the parent is gone, its retired
    // child still names it.
    let mut orphaned = host.kernel.state().clone();
    orphaned.blocks.remove(&parent);
    orphaned.commit_rev = CommitRev(orphaned.commit_rev.0 + 1);

    let before = fs::read(&path).expect("journal bytes");
    let refused = host.durably_record(&orphaned).expect_err("an incoherent state must not be written");
    assert_eq!(
        refused,
        DurableError::NotDurable(DurabilityError::InvalidState(Fault::Defect(Defect::ConflictingBlockOps(child))))
    );
    assert_eq!(fs::read(&path).expect("journal bytes"), before, "a refused state writes nothing");
    assert_eq!(host.journal.last_commit_rev(), Some(CommitRev(2)), "the durable position is unchanged");

    drop(host);
    let recovered = open(&path, &h, 2).expect("the journal is still recoverable");
    assert_eq!(recovered.kernel.state().commit_rev, CommitRev(2));
    assert!(recovered.kernel.state().blocks.contains_key(&parent));
}

#[test]
fn a_reopened_journal_discharges_the_directory_sync_before_it_acknowledges() {
    // Discriminates: a process can rename a checkpoint into place and lose power
    // before the directory entry is durable. The next process opens the name, but
    // cannot tell from the file whether that name survives a crash. If it simply
    // appended, it would acknowledge commits into an entry that a crash can remove
    // — so the first append must re-establish the entry, and when that sync fails
    // the append must write nothing rather than write past the obligation.
    let s = Scratch::new("reopen-dir-pending");
    let h = hist(4);
    let path = s.path("journal");
    let mut host = DurableHost::bootstrap(&path, store(), h.clone(), Incarnation::new(1)).expect("bootstrap");
    fold_once(&mut host, &h, 1, 0, 0, "one");
    drop(host);

    let mut host = open(&path, &h, 2).expect("reopen");
    let len_after_open = fs::metadata(&path).expect("metadata").len();
    let state = host.kernel.state().clone();
    host.journal.inject(FaultPoint::CompactDirSync);
    assert_eq!(
        host.journal.append(&state).err(),
        Some(StoreError::Injected { at: FaultPoint::CompactDirSync })
    );
    assert_eq!(host.journal.armed(), 0, "the reopened journal really attempted the sync");
    assert_eq!(fs::metadata(&path).expect("metadata").len(), len_after_open, "nothing was written");
    let records_after_open = Journal::read(&path, store()).expect("read").records.len();

    // Once the sync succeeds the commit lands, and a fresh process recovers it.
    fold_once(&mut host, &h, 2, 1, 1, "two");
    assert_eq!(
        Journal::read(&path, store()).expect("read").records.len(),
        records_after_open + 2,
        "the payload and its commit were appended"
    );
    // The previous writer exited, so the OS dropped its lock.
    drop(host);
    let recovered = open(&path, &h, 3).expect("recover");
    assert_eq!(recovered.kernel.state().commit_rev, CommitRev(2));
}

#[test]
fn a_floor_record_with_trailing_bytes_is_refused_before_it_is_read() {
    // Discriminates: the floor is read at recovery time, before anything else has
    // been validated, so a file that is longer than one record must be refused on
    // its length. A reader that read to the end would let a damaged or hostile file
    // choose how much memory recovery allocates; the error must also report the
    // real length, so an operator can see what the file had grown to.
    let s = Scratch::new("floor-trailing");
    let path = s.path("floor");
    let floor = FloorFile::new(&path, store());
    floor.advance(RollbackSeq(7)).expect("write a floor");

    let mut file = fs::OpenOptions::new().append(true).open(&path).expect("open for append");
    file.write_all(&[0u8; 1 << 20]).expect("append trailing bytes");
    file.sync_all().expect("sync");
    assert_eq!(fs::metadata(&path).expect("metadata").len(), FLOOR_LEN as u64 + (1 << 20));

    assert_eq!(floor.read().err(), Some(FloorError::Trailing { len: FLOOR_LEN as usize + (1 << 20) }));
    assert_eq!(floor.advance(RollbackSeq(8)).err(), Some(FloorError::Trailing { len: FLOOR_LEN as usize + (1 << 20) }));
}

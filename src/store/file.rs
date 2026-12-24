//! The journal file: create, read without touching, open for append, append one
//! commit as a durable pair.
//!
//! The ordering inside [`Journal::append`] is the whole point of this module, so
//! it is stated once and never reordered:
//!
//! 1. the payload frame is written and synced — the state is on disk before any
//!    commit names it;
//! 2. only then is the commit frame written and synced.
//!
//! A crash between those steps loses the commit and keeps a payload nobody
//! referred to; a crash in the middle of a frame leaves bytes that the checksum
//! rejects as a tail. Neither can produce a commit whose state is missing, which
//! is the one outcome recovery must never see. The reverse order would make
//! exactly that outcome possible — a commit pointing at a payload that never
//! landed — and is why the pair is not simply written in one call.
//!
//! Failures are handled the same way in both cases: roll the file back to the
//! last committed boundary. Rollback succeeding means the file holds exactly what
//! it held before the attempt, so the journal is usable again; rollback failing
//! means the end of the file is unknown, and a writer that appended there could
//! complete a commit over a payload that is not what it thinks. That writer is
//! refused from then on.
//!
//! # Reading is not writing
//!
//! [`Journal::read`] opens the file for reading, reads it to the end and scans;
//! it holds no handle and performs no write. A recovery path that could rewrite
//! the file would be able to change the very evidence it is deciding on, so the
//! read path is kept structurally separate from the append path rather than being
//! one open with a mode flag.
//!
//! # Simulated faults
//!
//! [`Journal::inject`] arms a point that the *next* call at that site reports as
//! failed. The operating system still has the bytes, so these failures exercise
//! the error handling and the ordering above, not what a power cut leaves behind.
//! Only the truncation and byte-flip tests create genuinely partial files.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::journal::Kind;
use crate::kernel::State;
use crate::{CommitRev, StoreId};

use super::codec::encode_state;
use super::frame::{
    commit_frame, preamble, payload_frame, scan, JournalScan, TailDamage, FRAME_HEADER_LEN,
    FRAME_MAGIC, KIND_COMMIT, KIND_PAYLOAD, KIND_PAYLOAD_V2, KIND_PAYLOAD_V3, PREAMBLE_LEN,
};
use super::stream::{drive, LatestSink, PositionsSink, RecordsSink, Scan, ScanError};
use super::{io_error, sync_parent_dir, FaultPoint, LatestScan, OpenError, StoreError};

/// How much of an encoded state is compared at a time when a compaction checks
/// its candidate against the committed payload.
const COMPARE_CHUNK: usize = 64 * 1024;

/// The sidecar a journal's writer lock lives on.
///
/// The lock is not taken on the journal file itself because compaction renames a
/// new inode over that name: a lock held on the old inode would be a lock on a
/// file nobody can reach, while a competitor's fresh open of the same path would
/// lock the new one. The sidecar's name never changes, so its lock is the name's.
fn writer_lock_path(path: &Path) -> PathBuf {
    let mut lock = path.as_os_str().to_owned();
    lock.push(".lock");
    PathBuf::from(lock)
}

/// Take the journal's writer lock, or refuse.
///
/// The crate's durability model is one writer, one filesystem, and this is where
/// that precondition is enforced instead of assumed. Two live handles each cache
/// `valid_len` and append at the offset they read, so a second writer seeks to a
/// stale position and overwrites the pair the first one already acknowledged —
/// both then report a commit, and only one of them exists afterwards. The refusal
/// is typed and non-blocking: a caller that loses the race learns it cannot write
/// here, rather than being queued behind a writer it cannot see.
fn lock_writer(path: &Path) -> Result<File, StoreError> {
    use std::os::unix::io::AsRawFd;

    extern "C" {
        fn flock(fd: i32, operation: i32) -> i32;
    }

    /// `LOCK_EX`: one exclusive holder of the open file description.
    const LOCK_EX: i32 = 2;
    /// `LOCK_NB`: report the conflict instead of waiting for the holder to finish.
    const LOCK_NB: i32 = 4;

    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(writer_lock_path(path))
        .map_err(|error| io_error("lock", &error))?;
    // SAFETY: `lock` owns the descriptor for the whole call, and `flock` neither
    // reads the file nor keeps the number: it locks the open description, which
    // `lock` releases when it is dropped.
    if unsafe { flock(lock.as_raw_fd(), LOCK_EX | LOCK_NB) } != 0 {
        return Err(StoreError::WriterBusy { path: path.to_path_buf() });
    }
    Ok(lock)
}

/// One commit frame: a header and the `u64` revision it makes durable.
const COMMIT_FRAME_LEN: usize = FRAME_HEADER_LEN + 8;

/// A writable journal file, positioned at its last committed pair.
///
/// The in-memory fields are the authority on where the next append starts, and
/// they are only advanced after the bytes they describe are durable. A journal
/// that has been poisoned keeps its position but refuses to append: its file may
/// end anywhere, so any further write would be guessing.
pub struct Journal {
    path: PathBuf,
    store: StoreId,
    file: File,
    /// The writer lock, held for as long as this handle exists. `None` only while a
    /// compaction moves it onto the replacement handle.
    lock: Option<File>,
    /// The end of the last complete committed pair: the only offset an append may
    /// start at. Everything after it is an uncommitted candidate and is discarded
    /// before the next append.
    valid_len: usize,
    /// How many frames the file held when it was last read or written. Kept so a
    /// compaction can report what it collapsed without re-reading the file.
    records: usize,
    last_commit_rev: Option<CommitRev>,
    /// Uncommitted bytes at the end of the file, known to be there and known to be
    /// discardable. Present without a preceding failure: a journal reopened after
    /// a crash legitimately has one.
    tail: Option<TailDamage>,
    poisoned: Option<&'static str>,
    /// Set when a replacement was renamed into place but its directory entry is
    /// not yet known to survive a crash. The next append completes that sync
    /// before it writes: a commit acknowledged into a name a crash can lose is a
    /// commit recovery may never see.
    dir_sync_pending: bool,
    armed: Vec<FaultPoint>,
}

impl Journal {
    /// Create a new journal in `store`'s namespace.
    ///
    /// `create_new` is the fail-closed half of this function: an existing path is
    /// never truncated, because a journal that already holds commits is exactly
    /// the file a careless bootstrap would destroy. The parent directory is synced
    /// as well as the file, because a file's own sync does not promise its *name*
    /// survives a crash.
    pub fn create(path: &Path, store: StoreId) -> Result<Journal, StoreError> {
        // The lock is taken before the preamble is written, so a second creator is
        // refused before it can touch a file that is already being written.
        let lock = lock_writer(path)?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(|error| io_error("create", &error))?;
        file.write_all(&preamble(store)).map_err(|error| io_error("preamble", &error))?;
        file.sync_all().map_err(|error| io_error("sync", &error))?;
        sync_parent_dir(path).map_err(|error| io_error("sync_dir", &error))?;
        Ok(Journal {
            path: path.to_path_buf(),
            store,
            file,
            lock: Some(lock),
            valid_len: PREAMBLE_LEN,
            records: 0,
            last_commit_rev: None,
            tail: None,
            poisoned: None,
            dir_sync_pending: false,
            armed: Vec::new(),
        })
    }

    /// Read a journal without writing to it, at all.
    ///
    /// This is the path a recovery-only caller uses. It deliberately returns the
    /// scan rather than a handle: a caller that only wants to know what is durable
    /// cannot accidentally get the ability to append. The file is read through a
    /// reader rather than into one buffer, so the only unbounded term left here is
    /// the record list the caller asked for; [`Journal::read_latest`] avoids even
    /// that.
    pub fn read(path: &Path, expected: StoreId) -> Result<JournalScan, StoreError> {
        let mut file = File::open(path).map_err(|error| io_error("open", &error))?;
        let mut sink = RecordsSink::default();
        match drive(&mut file, expected, &mut sink) {
            Ok(scanned) => Ok(JournalScan {
                records: sink.records,
                valid_len: scanned.valid_len,
                committed_len: scanned.committed_len,
                file_len: scanned.file_len,
                tail: scanned.tail,
            }),
            Err(ScanError::Store(error)) => Err(error),
            Err(ScanError::Sink(never)) => match never {},
        }
    }

    /// Read a journal's last committed state without holding its history.
    ///
    /// Same framing, same pair rules, same refusals as [`Journal::read`] followed
    /// by [`crate::journal::Log::recover`] — but the records are not collected:
    /// each committed pair replaces the state the previous one held, so peak
    /// memory is one encoded state regardless of how many commits the file has.
    /// Nothing is written, truncated or repaired.
    pub fn read_latest(path: &Path, expected: StoreId) -> Result<LatestScan, OpenError> {
        let mut file = File::open(path).map_err(|error| OpenError::Store(io_error("open", &error)))?;
        let mut sink = LatestSink::new();
        match drive(&mut file, expected, &mut sink) {
            Ok(scanned) => Ok(LatestScan {
                store: scanned.store,
                state: sink.into_state(),
                records: scanned.records,
                valid_len: scanned.valid_len,
                committed_len: scanned.committed_len,
                file_len: scanned.file_len,
                tail: scanned.tail,
            }),
            Err(ScanError::Store(error)) => Err(OpenError::Store(error)),
            Err(ScanError::Sink(error)) => Err(OpenError::Recover(error)),
        }
    }

    /// Open an existing journal for appending.
    ///
    /// Opening must not modify one byte: the file's shape decides what recovery
    /// will read, so establishing the append position may not repair it first.
    /// The repair happens in [`Journal::append`], where it is part of the same
    /// ordered sequence as the write it protects.
    ///
    /// A reopened journal carries the same directory obligation a compacted one
    /// does. The process cannot tell whether the name it just opened is durable —
    /// a previous process may have renamed a checkpoint into place and lost power
    /// before syncing the directory — so the first append re-establishes the entry
    /// before it acknowledges anything. One sync per open, not per write.
    pub fn open_for_append(path: &Path, expected: StoreId) -> Result<Journal, StoreError> {
        // A second writer is refused here, before the scan: the scan's positions are
        // only trustworthy while no other handle is appending to the same file.
        let lock = lock_writer(path)?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .map_err(|error| io_error("open", &error))?;
        let mut sink = PositionsSink::default();
        let mut reader = &file;
        let scanned = match drive(&mut reader, expected, &mut sink) {
            Ok(scanned) => scanned,
            Err(ScanError::Store(error)) => return Err(error),
            Err(ScanError::Sink(never)) => match never {},
        };
        let positions = AppendPositions::of(&scanned, sink.last_is_payload);
        Ok(Journal {
            path: path.to_path_buf(),
            store: expected,
            file,
            lock: Some(lock),
            valid_len: positions.valid_len,
            records: scanned.records,
            last_commit_rev: sink.last_commit_rev,
            tail: positions.tail,
            poisoned: None,
            dir_sync_pending: true,
            armed: Vec::new(),
        })
    }

    /// Append one committed pair.
    ///
    /// `state.commit_rev` is what the commit frame names; the caller is
    /// responsible for having gated it (see `DurableHost::durably_record`). The
    /// journal only guarantees that the pair is written whole or not at all.
    pub fn append(&mut self, state: &State) -> Result<CommitRev, StoreError> {
        self.refuse_if_poisoned()?;
        self.ensure_dir_durable()?;
        if state.store != self.store {
            return Err(StoreError::MixedStore { at: self.valid_len, expected: self.store, found: state.store });
        }
        // Encode before touching the file: a body this format cannot describe is
        // refused here, with the tail still in place and nothing acknowledged.
        let payload = payload_frame(state)?;
        let commit = commit_frame(state.commit_rev)?;
        self.discard_tail()?;
        match self.write_pair(&payload, &commit) {
            Ok(()) => {
                self.valid_len += payload.len() + commit.len();
                self.records += 2;
                self.last_commit_rev = Some(state.commit_rev);
                Ok(state.commit_rev)
            }
            Err(failure) => {
                self.roll_back();
                Err(failure)
            }
        }
    }

    /// Replace the journal with a single committed pair holding `tip`.
    ///
    /// # Why this is safe
    ///
    /// Compaction is the only operation that rewrites committed history, so the
    /// argument is not "the new file is as good" but "every interruption point
    /// leaves a file that recovers to the same state":
    ///
    /// * `tip` must be *exactly* the last committed state: the same revision *and*
    ///   the same encoded bytes as the payload the journal durably holds. A
    ///   checkpoint of any other state would drop acknowledged commits or replace
    ///   them with state the journal never held, so a candidate that fails either
    ///   comparison is refused rather than written.
    /// * The replacement is written to a separate temporary file — preamble, one
    ///   payload, one commit — synced, and **read back and verified** before it may
    ///   replace anything. A torn or mis-encoded temporary file is never renamed
    ///   over a good journal.
    /// * The rename is atomic, so a reader sees either the old journal (which
    ///   still ends at `tip`) or the new one (which *is* `tip`). There is no
    ///   intermediate file that recovers to a third state.
    /// * The handle is reopened immediately after the rename: the previous
    ///   descriptor points at the now-unlinked inode, and appending through it
    ///   would write commits into a file no reader will ever open again.
    /// * A failed directory sync after the rename is reported and remembered: the
    ///   replacement is visible but its name is not yet known to survive a crash,
    ///   so the next append completes that sync before it writes anything. No
    ///   commit is ever acknowledged into a name a crash can still erase.
    ///
    /// Stale capabilities cannot come back: the checkpoint carries the whole
    /// state, including the incarnation, the spent ledger, the accounting and the
    /// block set, so recovery adopts the same state it would have adopted from the
    /// long journal. The rollback floor is untouched (the revision does not move).
    ///
    /// A stale `<path>.compact.tmp` left by a process that died mid-compaction is
    /// removed before the write: it is not evidence of a checkpoint that landed.
    pub fn compact(&mut self, tip: &State) -> Result<Compaction, StoreError> {
        self.refuse_if_poisoned()?;
        if tip.store != self.store {
            return Err(StoreError::MixedStore { at: self.valid_len, expected: self.store, found: tip.store });
        }
        if self.last_commit_rev != Some(tip.commit_rev) {
            return Err(StoreError::NotTheTip { durable: self.last_commit_rev, candidate: tip.commit_rev });
        }
        // The revision is necessary and not sufficient: two states can share a
        // revision and differ in everything the revision does not name — the
        // incarnation, the spent ledger, the accounting, the block set. Renaming a
        // checkpoint of the wrong one over the journal would replace acknowledged
        // state with state the journal never held, so the candidate is compared
        // with the bytes that are actually in the committed payload.
        let payload = payload_frame(tip)?;
        if !self.committed_payload_is(&payload)? {
            return Err(StoreError::TipMismatch { commit_rev: tip.commit_rev });
        }
        let bytes_before = file_len(&self.path)?;
        let temp = self.temp_path();
        self.remove_stale_temp(&temp);
        let bytes_after = match self.write_checkpoint(&temp, tip, &payload) {
            Ok(bytes) => bytes,
            Err(error) => {
                // A half-written or unsynced temporary file is garbage, not a
                // checkpoint: removing it keeps the next attempt from finding it.
                let _ = fs::remove_file(&temp);
                return Err(error);
            }
        };
        // The encoded candidate is no longer needed: the temporary file holds it.
        // Releasing it here keeps the compaction's peak what it was before the
        // identity check existed, instead of overlapping it with the read-back.
        drop(payload);
        if let Err(error) = Self::verify_checkpoint(&temp, tip) {
            // The temporary file is not what we meant to write; the journal it was
            // going to replace is still the only one that exists.
            let _ = fs::remove_file(&temp);
            return Err(error);
        }
        if self.take_fault(FaultPoint::CompactRename) {
            let _ = fs::remove_file(&temp);
            return Err(StoreError::Injected { at: FaultPoint::CompactRename });
        }
        fs::rename(&temp, &self.path).map_err(|error| io_error("rename", &error))?;
        // The replacement is a different inode, so the handle is reopened before the
        // next append — but not relocked, and not re-scanned: the lock lives on the
        // sidecar, so carrying the same lock across the swap is what keeps a second
        // process from opening the journal in the gap, and `verify_checkpoint` has
        // already established that this file is exactly one payload and one commit
        // at the tip.
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&self.path)
            .map_err(|error| io_error("open", &error))?;
        let records_removed = self.records.saturating_sub(2);
        let fresh = Journal {
            path: self.path.clone(),
            store: self.store,
            file,
            lock: self.lock.take(),
            valid_len: bytes_after,
            records: 2,
            last_commit_rev: Some(tip.commit_rev),
            tail: None,
            poisoned: None,
            // The rename is visible but its directory entry is not yet known to
            // survive a crash. Nothing may be acknowledged into this name until it
            // does, so the handle carries the obligation and the next append
            // discharges it.
            dir_sync_pending: true,
            armed: std::mem::take(&mut self.armed),
        };
        *self = fresh;
        // Failing to sync the directory is reported, not hidden. The journal holds
        // the same state either way and stays usable, but it stays gated: the next
        // append retries this sync before it writes anything.
        self.ensure_dir_durable()?;
        Ok(Compaction {
            bytes_before,
            bytes_after,
            records_removed,
            commit_rev: tip.commit_rev,
        })
    }

    /// Is the payload frame encoded in `payload` exactly what the journal's last
    /// committed pair holds?
    ///
    /// Both payload kinds are recognised, so a checkpoint taken after the encoding
    /// gained the block's copied provenance still compares successfully; a file
    /// whose last payload was written by an older encoding is refused rather than
    /// rewritten, because the bytes — not merely the decoded state — are the tip.
    ///
    /// The comparison seeks to the end of the committed prefix and compares in
    /// [`COMPARE_CHUNK`] pieces, so it costs one pass over the encoded state and
    /// one chunk of memory — the same order as the write it guards, and bounded
    /// independently of how long the journal is.
    fn committed_payload_is(&mut self, payload: &[u8]) -> Result<bool, StoreError> {
        if payload.len() < FRAME_HEADER_LEN
            || self.valid_len < PREAMBLE_LEN + COMMIT_FRAME_LEN + payload.len()
        {
            return Ok(false);
        }
        let mut reader = File::open(&self.path).map_err(|error| io_error("open", &error))?;
        let commit_at = self.valid_len - COMMIT_FRAME_LEN;
        let payload_at = commit_at - payload.len();
        let mut header = [0u8; FRAME_HEADER_LEN];
        // The pair is one payload frame followed by one commit frame, and both are
        // the lengths this writer produces, so the pair's start follows from the
        // committed length and the candidate's own frame length.
        reader
            .seek(SeekFrom::Start(commit_at as u64))
            .map_err(|error| io_error("seek", &error))?;
        reader.read_exact(&mut header).map_err(|error| io_error("read", &error))?;
        if header[..4] != FRAME_MAGIC || header[8] != KIND_COMMIT {
            return Ok(false);
        }
        reader
            .seek(SeekFrom::Start(payload_at as u64))
            .map_err(|error| io_error("seek", &error))?;
        reader.read_exact(&mut header).map_err(|error| io_error("read", &error))?;
        if header[..4] != FRAME_MAGIC || !matches!(header[8], KIND_PAYLOAD | KIND_PAYLOAD_V2 | KIND_PAYLOAD_V3) {
            return Ok(false);
        }
        let body_len = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
        if body_len + FRAME_HEADER_LEN != payload.len() {
            return Ok(false);
        }
        // Compare the canonical encoding the caller would write against the frame
        // that is there, header included: a frame equal in body but different in
        // declared length or checksum is not the same frame.
        if header != payload[..FRAME_HEADER_LEN] {
            return Ok(false);
        }
        let body_at = payload_at + FRAME_HEADER_LEN;
        let wanted = &payload[FRAME_HEADER_LEN..];
        let mut chunk = vec![0u8; wanted.len().min(COMPARE_CHUNK)];
        let mut compared = 0;
        while compared < wanted.len() {
            let take = (wanted.len() - compared).min(chunk.len());
            reader
                .seek(SeekFrom::Start((body_at + compared) as u64))
                .map_err(|error| io_error("seek", &error))?;
            reader
                .read_exact(&mut chunk[..take])
                .map_err(|error| io_error("read", &error))?;
            if chunk[..take] != wanted[compared..compared + take] {
                return Ok(false);
            }
            compared += take;
        }
        Ok(true)
    }

    /// Complete a directory sync a replacement left pending.
    ///
    /// A compaction whose rename landed but whose directory sync did not returns
    /// an error while keeping this obligation on the handle. The next append
    /// discharges it here, before it writes, so a commit is never acknowledged into
    /// a file name that a crash can still erase. A failing sync leaves the
    /// obligation in place and refuses the append rather than writing past it.
    fn ensure_dir_durable(&mut self) -> Result<(), StoreError> {
        if !self.dir_sync_pending {
            return Ok(());
        }
        if self.take_fault(FaultPoint::CompactDirSync) {
            return Err(StoreError::Injected { at: FaultPoint::CompactDirSync });
        }
        sync_parent_dir(&self.path).map_err(|error| io_error("sync_dir", &error))?;
        self.dir_sync_pending = false;
        Ok(())
    }

    /// Write the checkpoint to `temp` and make it durable; see [`Journal::compact`].
    ///
    /// `payload` is the encoded tip the candidate was checked against, so the
    /// state is encoded once per compaction rather than once to compare and once
    /// to write.
    fn write_checkpoint(
        &mut self,
        temp: &Path,
        tip: &State,
        payload: &[u8],
    ) -> Result<usize, StoreError> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(temp)
            .map_err(|error| io_error("temp", &error))?;
        let commit = commit_frame(tip.commit_rev)?;
        if self.take_fault(FaultPoint::CompactWrite) {
            // Half a payload: the temporary file is real, torn, and must never be
            // renamed over the journal.
            file.write_all(&payload[..payload.len() / 2]).map_err(|error| io_error("write", &error))?;
            return Err(StoreError::Injected { at: FaultPoint::CompactWrite });
        }
        file.write_all(&preamble(self.store)).map_err(|error| io_error("write", &error))?;
        file.write_all(&payload).map_err(|error| io_error("write", &error))?;
        file.write_all(&commit).map_err(|error| io_error("write", &error))?;
        if self.take_fault(FaultPoint::CompactSync) {
            return Err(StoreError::Injected { at: FaultPoint::CompactSync });
        }
        file.sync_all().map_err(|error| io_error("sync", &error))?;
        Ok(PREAMBLE_LEN + payload.len() + commit.len())
    }

    /// Read the temporary file back: it must be exactly one committed pair, and
    /// that pair must be `tip`.
    ///
    /// The verification is the point of writing to a temporary file at all. A
    /// checksum stops a *reader* from misinterpreting a torn frame; it does not
    /// stop a writer from renaming nothing-but-half-a-payload over a good journal.
    /// Decoding the file back and comparing the canonical encoding of the state it
    /// yields is what makes "the checkpoint is the tip" checkable before the
    /// replacement becomes the journal.
    fn verify_checkpoint(temp: &Path, tip: &State) -> Result<(), StoreError> {
        let mut file = File::open(temp).map_err(|error| io_error("verify_open", &error))?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).map_err(|error| io_error("verify_read", &error))?;
        let scanned = scan(&bytes, tip.store)?;
        if scanned.records.len() != 2
            || scanned.tail.is_some()
            || scanned.valid_len != bytes.len()
            || scanned.committed_len != bytes.len()
        {
            return Err(StoreError::CompactionUnverified);
        }
        let payload = match &scanned.records[0].kind {
            Kind::Payload { state } => state,
            Kind::Commit { .. } => return Err(StoreError::CompactionUnverified),
        };
        if encode_state(payload) != encode_state(tip) {
            return Err(StoreError::CompactionUnverified);
        }
        match &scanned.records[1].kind {
            Kind::Commit { commit_rev } if *commit_rev == tip.commit_rev => Ok(()),
            _ => Err(StoreError::CompactionUnverified),
        }
    }

    /// Remove a temporary file left by a process that died mid-compaction.
    ///
    /// It is not evidence of a checkpoint that landed: the only file that may
    /// replace the journal is one this call writes, verifies and renames. Leaving
    /// it in place would also make the next `create_new` fail.
    fn remove_stale_temp(&self, temp: &Path) {
        let _ = fs::remove_file(temp);
    }

    fn temp_path(&self) -> PathBuf {
        let mut path = self.path.clone().into_os_string();
        path.push(".compact.tmp");
        PathBuf::from(path)
    }

    /// A poisoned journal has already seen an I/O error it could not undo; the
    /// only safe answer is to refuse every later write. Both `append` and
    /// `compact` ask here, so one guard covers every way a writer can reach the
    /// file.
    fn refuse_if_poisoned(&self) -> Result<(), StoreError> {
        if self.poisoned.is_some() {
            return Err(StoreError::WriteRefused);
        }
        Ok(())
    }

    /// Discard an uncommitted candidate, if there is one.
    ///
    /// This runs before the append, not after a failure: a candidate left by an
    /// older process is indistinguishable from one this process just wrote, and
    /// appending behind it would produce a payload with no commit of its own.
    fn discard_tail(&mut self) -> Result<(), StoreError> {
        if self.tail.is_none() {
            return Ok(());
        }
        self.file.set_len(self.valid_len as u64).map_err(|error| io_error("truncate", &error))?;
        self.file.sync_data().map_err(|error| io_error("sync", &error))?;
        self.tail = None;
        Ok(())
    }

    /// Payload, then sync, then commit, then sync. See the module docs for why this
    /// order is not negotiable.
    fn write_pair(&mut self, payload: &[u8], commit: &[u8]) -> Result<(), StoreError> {
        self.file
            .seek(SeekFrom::Start(self.valid_len as u64))
            .map_err(|error| io_error("seek", &error))?;
        self.write_all_or_fault(payload, FaultPoint::PayloadWrite)?;
        self.sync_or_fault(FaultPoint::PayloadSync)?;
        self.write_all_or_fault(commit, FaultPoint::CommitWrite)?;
        self.sync_or_fault(FaultPoint::CommitSync)
    }

    /// After a failed append: put the file back to the last committed boundary.
    ///
    /// Success means the durable log is exactly what it was before the attempt, so
    /// the journal keeps working. Failure means the file's end is unknown; the
    /// position stays where it was and every later append is refused, because
    /// appending over bytes that may or may not belong to a commit could complete a
    /// pair the payload half of which never landed.
    fn roll_back(&mut self) {
        let truncated = self.file.set_len(self.valid_len as u64).map_err(|error| io_error("rollback", &error));
        let synced = truncated.and_then(|()| self.sync_or_fault(FaultPoint::RollbackSync));
        match synced {
            Ok(()) => {}
            Err(_) => self.poisoned = Some("rollback after a failed append did not complete"),
        }
    }

    fn write_all_or_fault(&mut self, bytes: &[u8], point: FaultPoint) -> Result<(), StoreError> {
        if self.take_fault(point) {
            // Half the frame: enough that the file's tail is real, partial bytes,
            // which is what the rollback then has to erase.
            let half = bytes.len() / 2;
            self.file.write_all(&bytes[..half]).map_err(|error| io_error("write", &error))?;
            return Err(StoreError::Injected { at: point });
        }
        self.file.write_all(bytes).map_err(|error| io_error("write", &error))
    }

    fn sync_or_fault(&mut self, point: FaultPoint) -> Result<(), StoreError> {
        if self.take_fault(point) {
            return Err(StoreError::Injected { at: point });
        }
        self.file.sync_data().map_err(|error| io_error("sync", &error))
    }

    /// Arm a simulated failure at `point`; see the module docs.
    ///
    /// Arming is explicit and one-shot: the next call at that site reports failure
    /// and the point is consumed, so a test can arm the exact step it wants to
    /// interrupt without making every later call fail.
    #[doc(hidden)]
    pub fn inject(&mut self, point: FaultPoint) {
        self.armed.push(point);
    }

    /// How many armed faults have not fired yet.
    ///
    /// A test that expects an injected failure to explain an error must assert
    /// this reaches zero; otherwise a failure that happened for a different reason
    /// would pass the test silently.
    #[doc(hidden)]
    pub fn armed(&self) -> usize {
        self.armed.len()
    }

    fn take_fault(&mut self, point: FaultPoint) -> bool {
        match self.armed.iter().position(|armed| *armed == point) {
            Some(index) => {
                self.armed.remove(index);
                true
            }
            None => false,
        }
    }

    /// The store this journal belongs to.
    pub fn store(&self) -> StoreId {
        self.store
    }

    /// The end of the last committed pair: where the next append will start.
    pub fn valid_len(&self) -> usize {
        self.valid_len
    }

    /// How many frames the file held when it was last read or written.
    pub fn records(&self) -> usize {
        self.records
    }

    /// The last committed revision, or `None` before the first commit.
    pub fn last_commit_rev(&self) -> Option<CommitRev> {
        self.last_commit_rev
    }

    /// Uncommitted bytes known to be at the end of the file.
    pub fn tail(&self) -> Option<&TailDamage> {
        self.tail.as_ref()
    }

    /// Why this journal refuses further appends, if it does.
    pub fn poisoned(&self) -> Option<&'static str> {
        self.poisoned
    }

    /// The file this journal writes.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Where an append may safely start after reading a file.
struct AppendPositions {
    valid_len: usize,
    tail: Option<TailDamage>,
}

/// What one compaction did, in the units a caller cares about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Compaction {
    /// Bytes in the file before the replacement.
    pub bytes_before: usize,
    /// Bytes in the file after it: preamble plus one committed pair.
    pub bytes_after: usize,
    /// Frames that are no longer in the file. The checkpoint always keeps two.
    pub records_removed: usize,
    /// The revision the checkpoint holds — unchanged by the compaction.
    pub commit_rev: CommitRev,
}

/// The file's length, as the journal sees it.
fn file_len(path: &Path) -> Result<usize, StoreError> {
    Ok(fs::metadata(path).map_err(|error| io_error("metadata", &error))?.len() as usize)
}

impl AppendPositions {
    /// The append point is the end of the last *committed* pair, not the end of
    /// the last complete frame. The two differ when the file ends with a payload
    /// frame whose commit never landed: that payload is a candidate, and starting
    /// the next append behind it would give recovery a payload with no commit
    /// followed by a pair, which it must then refuse.
    fn of(scan: &Scan, dangling: bool) -> AppendPositions {
        if scan.tail.is_none() && !dangling {
            return AppendPositions { valid_len: scan.valid_len, tail: None };
        }
        let at = scan.committed_len;
        AppendPositions { valid_len: at, tail: Some(TailDamage { at, len: scan.file_len - at }) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::History;
    use crate::kernel::{
        AcceptOutcome, Disposition, FrontierPart, Kernel, Op, ProposalDef,
    };
    use crate::store::frame::payload_frame_v1;
    use crate::{Incarnation, ProposalId};

    /// A state that really carries a copy edge: fold the pair, roll the fold up, then
    /// replace the rollup with a copy of the fold. That is the smallest history whose
    /// payload needs the current encoding, and using a real one keeps the fixture
    /// honest — a forged block could not come out of acceptance at all.
    fn decomposed(rev: u64) -> State {
        let mut history = History::new();
        history.append("first");
        history.append("second");
        let mut kernel = Kernel::with_identity(StoreId::new(3), Incarnation::new(1), &history);

        let view_id = kernel.issue_view(&history).expect("a view");
        let (first, second) = {
            let view = kernel.view(view_id).expect("the view is retained");
            (
                view.msg_ref_at(0).expect("a message"),
                view.msg_ref_at(1).expect("a message"),
            )
        };
        let covered = vec![
            Disposition::cover(first.id, 0),
            Disposition::cover(second.id, 0),
        ];
        let folded = kernel
            .prepare(
                &history,
                ProposalDef {
                    id: ProposalId(1),
                    base_view: view_id,
                    ops: vec![Op::Fold {
                        sources: vec![first, second],
                        children: Vec::new(),
                        summary: "both messages".to_string(),
                        tier: 1,
                    }],
                    dispositions: covered.clone(),
                },
            )
            .expect("the fold prepares");
        let left = match kernel.accept(&history, &folded).expect("the fold commits") {
            AcceptOutcome::Committed { blocks, .. } => blocks[0],
            other => panic!("expected a commit, got {other:?}"),
        };

        let view_id = kernel.issue_view(&history).expect("a view");
        let summary = kernel.state().blocks[&left].summary.clone();
        let rolled = kernel
            .prepare(
                &history,
                ProposalDef {
                    id: ProposalId(2),
                    base_view: view_id,
                    ops: vec![Op::Fold {
                        sources: Vec::new(),
                        children: vec![left],
                        summary: "both, rolled up".to_string(),
                        tier: 2,
                    }],
                    dispositions: covered.clone(),
                },
            )
            .expect("the rollup prepares");
        let rollup = match kernel.accept(&history, &rolled).expect("the rollup commits") {
            AcceptOutcome::Committed { blocks, .. } => blocks[0],
            other => panic!("expected a commit, got {other:?}"),
        };

        let view_id = kernel.issue_view(&history).expect("a view");
        let target = kernel.block_ref(rollup).expect("the rollup is addressable");
        let split = kernel
            .prepare(
                &history,
                ProposalDef {
                    id: ProposalId(3),
                    base_view: view_id,
                    ops: vec![Op::Decompose {
                        block: target,
                        parts: vec![FrontierPart {
                            sources: Vec::new(),
                            children: Vec::new(),
                            copy_of: Some(left),
                            summary,
                            tier: 2,
                        }],
                    }],
                    dispositions: covered,
                },
            )
            .expect("the decomposition prepares");
        kernel.accept(&history, &split).expect("the decomposition commits");

        let mut state = kernel.state().clone();
        state.commit_rev = CommitRev(rev);
        state
    }

    fn state(rev: u64) -> State {
        state_of(&["first", "second"], rev)
    }

    fn state_of(texts: &[&str], rev: u64) -> State {
        let mut history = History::new();
        for text in texts {
            history.append(*text);
        }
        let mut state = Kernel::with_identity(StoreId::new(3), Incarnation::new(1), &history).state().clone();
        state.commit_rev = CommitRev(rev);
        state
    }

    fn checkpoint(store: StoreId, state: &State) -> Vec<u8> {
        let mut bytes = preamble(store).to_vec();
        bytes.extend_from_slice(&payload_frame(state).expect("a state encodes"));
        bytes.extend_from_slice(&commit_frame(state.commit_rev).expect("a revision encodes"));
        bytes
    }

    #[test]
    fn a_checkpoint_is_only_verified_when_it_is_exactly_the_tip() {
        // Discriminates: a checksum makes a torn file *readable as damage*; it does
        // not make a well-formed file the right file. Verification must compare the
        // decoded state with the candidate and the commit with its revision, or a
        // checkpoint of an older state would be renamed over the journal and
        // silently drop an acknowledged commit.
        let dir = std::env::temp_dir().join(format!("acp-checkpoint-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("scratch");
        let path = dir.join("temp");

        let tip = state(2);
        fs::write(&path, checkpoint(StoreId::new(3), &tip)).expect("write");
        assert_eq!(Journal::verify_checkpoint(&path, &tip), Ok(()));

        let older = state(1);
        fs::write(&path, checkpoint(StoreId::new(3), &older)).expect("write");
        assert_eq!(Journal::verify_checkpoint(&path, &tip), Err(StoreError::CompactionUnverified));

        // Same commit revision, different state: the revision comparison agrees
        // here, so only the encoded-state comparison can refuse it. Without this
        // case a checkpoint of one state would be renamed over a journal that
        // holds another and the difference would go unnoticed.
        let different = state_of(&["first"], 2);
        fs::write(&path, checkpoint(StoreId::new(3), &different)).expect("write");
        assert_eq!(Journal::verify_checkpoint(&path, &tip), Err(StoreError::CompactionUnverified));

        let mut torn = checkpoint(StoreId::new(3), &tip);
        torn.truncate(torn.len() - 3);
        fs::write(&path, &torn).expect("write");
        assert_eq!(Journal::verify_checkpoint(&path, &tip), Err(StoreError::CompactionUnverified));

        let mut wrong_commit = preamble(StoreId::new(3)).to_vec();
        wrong_commit.extend_from_slice(&payload_frame(&tip).expect("a state encodes"));
        wrong_commit.extend_from_slice(&commit_frame(CommitRev(9)).expect("a revision encodes"));
        fs::write(&path, &wrong_commit).expect("write");
        assert_eq!(Journal::verify_checkpoint(&path, &tip), Err(StoreError::CompactionUnverified));

        fs::write(&path, checkpoint(StoreId::new(4), &tip)).expect("write");
        assert!(matches!(
            Journal::verify_checkpoint(&path, &tip),
            Err(StoreError::ForeignStore { expected, found })
                if expected == StoreId::new(3) && found == StoreId::new(4)
        ));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_journal_written_before_decomposition_recovers_and_keeps_appending() {
        crate::store::frame::test_v3::force(false);
        // Discriminates: the payload encoding changed, not the envelope. A store
        // written before decomposition holds kind-1 pairs, so recovery has to decode
        // the older body, and an append after it has to be unambiguous about which
        // encoding *it* used. Before the input fixture was written, the only evidence
        // was a codec roundtrip, which cannot show that a real file still opens.
        let dir = std::env::temp_dir().join(format!("acp-kind1-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("scratch");
        let path = dir.join("journal");

        let first = state(1);
        let mut older = preamble(StoreId::new(3)).to_vec();
        older.extend_from_slice(&payload_frame_v1(&first).expect("the older body encodes"));
        older.extend_from_slice(&commit_frame(first.commit_rev).expect("a revision encodes"));
        fs::write(&path, &older).expect("write");
        assert_eq!(kinds(&older), vec![KIND_PAYLOAD, KIND_COMMIT], "the fixture is the older encoding");

        let scan = Journal::read_latest(&path, StoreId::new(3)).expect("read kind 1");
        assert_eq!(scan.state.as_ref(), Some(&first), "the older body decodes to the same state");
        assert_eq!(scan.records, 2);

        // Appending writes the encoding the state needs; this one carries a copy edge,
        // so the file is now mixed on purpose.
        let second = decomposed(2);
        let mut journal = Journal::open_for_append(&path, StoreId::new(3)).expect("open");
        assert_eq!(journal.append(&second).expect("append"), CommitRev(2));
        drop(journal);

        let bytes = fs::read(&path).expect("bytes");
        assert_eq!(
            kinds(&bytes),
            vec![KIND_PAYLOAD, KIND_COMMIT, KIND_PAYLOAD_V2, KIND_COMMIT],
            "the first pair keeps its encoding and the append uses the current one"
        );
        let scan = Journal::read_latest(&path, StoreId::new(3)).expect("read mixed");
        assert_eq!(scan.state.as_ref(), Some(&second), "recovery takes the last committed payload");
        assert_eq!(scan.records, 4);

        // Compaction collapses everything into one pair of the current encoding.
        let mut journal = Journal::open_for_append(&path, StoreId::new(3)).expect("open");
        let compacted = journal.compact(&second).expect("compact");
        drop(journal);
        assert_eq!(compacted.commit_rev, CommitRev(2));
        assert_eq!(kinds(&fs::read(&path).expect("bytes")), vec![KIND_PAYLOAD_V2, KIND_COMMIT]);

        let scan = Journal::read_latest(&path, StoreId::new(3)).expect("read compacted");
        assert_eq!(scan.state.as_ref(), Some(&second));
        assert_eq!(scan.tail, None);

        // A state that uses nothing the first encoding cannot express keeps it, so a
        // journal written today still opens under a reader from before decomposition.
        let plain = state_of(&["third"], 3);
        assert_eq!(
            kinds(&checkpoint(StoreId::new(3), &plain)),
            vec![KIND_PAYLOAD, KIND_COMMIT],
            "a state with no copy and no decomposition is written in the first encoding"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_v3_journal_appends_recovers_compacts_and_reads_beside_older_frames() {
        // Discriminates: the interned-string body is a real journal encoding, not only
        // a codec that round-trips. Forced on, every append writes kind-4 frames; an
        // older pair already in the file still reads; compaction collapses to one v3
        // pair; and a torn tail after a v3 payload is damage, not a different state.
        crate::store::frame::test_v3::force(true);
        let dir = std::env::temp_dir().join(format!("acp-kind4-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("scratch");
        let path = dir.join("journal");

        let first = state(1);
        let mut older = preamble(StoreId::new(3)).to_vec();
        older.extend_from_slice(&payload_frame_v1(&first).expect("the older body encodes"));
        older.extend_from_slice(&commit_frame(first.commit_rev).expect("a revision encodes"));
        fs::write(&path, &older).expect("write");

        let second = decomposed(2);
        let mut journal = Journal::open_for_append(&path, StoreId::new(3)).expect("open");
        assert_eq!(journal.append(&second).expect("append"), CommitRev(2));
        drop(journal);
        assert_eq!(
            kinds(&fs::read(&path).expect("bytes")),
            vec![KIND_PAYLOAD, KIND_COMMIT, KIND_PAYLOAD_V3, KIND_COMMIT],
            "the older pair keeps its encoding and the append is kind 4"
        );
        let scan = Journal::read_latest(&path, StoreId::new(3)).expect("read mixed");
        assert_eq!(scan.state.as_ref(), Some(&second), "recovery decodes the v3 body");
        assert_eq!(scan.records, 4);

        // A torn third append leaves the second state as the committed tip.
        let third = state_of(&["third", "third", "third"], 3);
        let mut journal = Journal::open_for_append(&path, StoreId::new(3)).expect("open");
        journal.append(&third).expect("append");
        drop(journal);
        let mut bytes = fs::read(&path).expect("bytes");
        bytes.truncate(bytes.len() - 3);
        fs::write(&path, &bytes).expect("write torn");
        let scan = Journal::read_latest(&path, StoreId::new(3)).expect("read torn");
        assert_eq!(scan.state.as_ref(), Some(&second), "a torn v3 commit is not the tip");
        assert!(scan.tail.is_some(), "the torn tail is reported");

        let mut journal = Journal::open_for_append(&path, StoreId::new(3)).expect("reopen");
        journal.append(&third).expect("append after repair");
        let compacted = journal.compact(&third).expect("compact");
        drop(journal);
        assert_eq!(compacted.commit_rev, CommitRev(3));
        assert_eq!(kinds(&fs::read(&path).expect("bytes")), vec![KIND_PAYLOAD_V3, KIND_COMMIT]);
        let scan = Journal::read_latest(&path, StoreId::new(3)).expect("read compacted");
        assert_eq!(scan.state.as_ref(), Some(&third));
        assert_eq!(scan.tail, None);

        let _ = fs::remove_dir_all(&dir);
    }

    /// Frame kinds in file order, for asserting that a file really is mixed.
    fn kinds(bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut at = PREAMBLE_LEN;
        while at + crate::store::frame::FRAME_HEADER_LEN <= bytes.len() {
            let len = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().expect("length")) as usize;
            out.push(bytes[at + 8]);
            at += crate::store::frame::FRAME_HEADER_LEN + len;
        }
        out
    }

    /// The environment variable that turns the re-invoked binary into the second
    /// writer. The child is this same test binary, so the case needs no helper crate
    /// and no mock: two processes, one journal, both live.
    const SECOND_WRITER: &str = "FOLDER_SECOND_WRITER_JOURNAL";

    #[test]
    fn a_second_process_is_refused_the_writer_lock() {
        // Discriminates: the only thing standing between the child and a silent
        // overwrite is the lock on the sidecar. Without it `open_for_append` succeeds,
        // the child caches a `valid_len` from before the parent's next append, and the
        // two writers each seek to the position they read — one acknowledged pair is
        // overwritten and both callers are told they committed.
        if let Some(journal) = std::env::var_os(SECOND_WRITER) {
            let path = PathBuf::from(journal);
            match Journal::open_for_append(&path, StoreId::new(3)) {
                Err(StoreError::WriterBusy { .. }) => {
                    println!("refused: another handle holds the writer lock");
                    return;
                }
                Ok(_) => panic!("a second live process opened the journal for writing"),
                Err(other) => panic!("expected the typed refusal, got {other:?}"),
            }
        }

        let dir = std::env::temp_dir().join(format!("acp-writer-lock-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("a scratch directory");
        let path = dir.join("journal.acp");

        // The first writer. Its handle stays open across the child's run, which is what
        // makes the child's attempt a second *live* handle rather than a stale one.
        let mut writer = Journal::create(&path, StoreId::new(3)).expect("the journal is created");
        writer.append(&state(1)).expect("the first writer commits");

        let child = std::process::Command::new(std::env::current_exe().expect("the test binary"))
            .args([
                "--exact",
                "store::file::tests::a_second_process_is_refused_the_writer_lock",
                "--nocapture",
            ])
            .env(SECOND_WRITER, &path)
            .output()
            .expect("the child runs");
        assert!(
            child.status.success(),
            "the second process was not refused: {}{}",
            String::from_utf8_lossy(&child.stdout),
            String::from_utf8_lossy(&child.stderr)
        );

        // The refusal left the acknowledged pair exactly as the first writer left it.
        let scanned = Journal::read_latest(&path, StoreId::new(3)).expect("the journal reads");
        assert_eq!(
            scanned.state.expect("one committed state").commit_rev,
            CommitRev(1),
            "the refused writer must not have touched the file"
        );

        // And the lock is still the first writer's: it appends, and the append lands.
        writer.append(&state(2)).expect("the holder keeps writing");
        let scanned = Journal::read_latest(&path, StoreId::new(3)).expect("the journal reads");
        assert_eq!(scanned.state.expect("one committed state").commit_rev, CommitRev(2));

        // Dropping the handle releases the name, so the next process can take it.
        drop(writer);
        let reopened = Journal::open_for_append(&path, StoreId::new(3));
        assert!(reopened.is_ok(), "a released lock is open to the next writer");
        drop(reopened);

        let _ = fs::remove_dir_all(&dir);
    }
}

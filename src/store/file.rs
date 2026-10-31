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
    commit_frame, preamble, payload_frame, scan, JournalScan, TailDamage, PREAMBLE_LEN,
};
use super::stream::{drive, LatestSink, PositionsSink, RecordsSink, Scan, ScanError};
use super::{io_error, sync_parent_dir, FaultPoint, LatestScan, OpenError, StoreError};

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
            valid_len: PREAMBLE_LEN,
            records: 0,
            last_commit_rev: None,
            tail: None,
            poisoned: None,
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
    pub fn open_for_append(path: &Path, expected: StoreId) -> Result<Journal, StoreError> {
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
            valid_len: positions.valid_len,
            records: scanned.records,
            last_commit_rev: sink.last_commit_rev,
            tail: positions.tail,
            poisoned: None,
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
        if state.store != self.store {
            return Err(StoreError::MixedStore { at: self.valid_len, expected: self.store, found: state.store });
        }
        self.discard_tail()?;
        let payload = payload_frame(state);
        let commit = commit_frame(state.commit_rev);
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
    /// * `tip` must be *exactly* the last committed state. A checkpoint of any
    ///   other state would drop acknowledged commits, so a candidate that is not
    ///   [`Journal::last_commit_rev`] is refused rather than written.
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
        let bytes_before = file_len(&self.path)?;
        let temp = self.temp_path();
        self.remove_stale_temp(&temp);
        let bytes_after = match self.write_checkpoint(&temp, tip) {
            Ok(bytes) => bytes,
            Err(error) => {
                // A half-written or unsynced temporary file is garbage, not a
                // checkpoint: removing it keeps the next attempt from finding it.
                let _ = fs::remove_file(&temp);
                return Err(error);
            }
        };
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
        // The replacement is a different inode. Reopening now, before the next
        // append, is what keeps appends landing in the file readers open.
        let mut fresh = match Journal::open_for_append(&self.path, self.store) {
            Ok(fresh) => fresh,
            Err(error) => {
                self.poisoned = Some("compaction replaced the journal but reopening it failed");
                return Err(error);
            }
        };
        fresh.armed = std::mem::take(&mut self.armed);
        let records_removed = self.records.saturating_sub(2);
        *self = fresh;
        if self.take_fault(FaultPoint::CompactDirSync) {
            return Err(StoreError::Injected { at: FaultPoint::CompactDirSync });
        }
        // The rename is visible here but not yet known to survive a crash. Failing
        // to sync the directory is reported, not hidden: the journal holds the same
        // state either way, so the caller may continue, but it may not claim the
        // replacement is durable.
        sync_parent_dir(&self.path).map_err(|error| io_error("sync_dir", &error))?;
        Ok(Compaction {
            bytes_before,
            bytes_after,
            records_removed,
            commit_rev: tip.commit_rev,
        })
    }

    /// Write the checkpoint to `temp` and make it durable; see [`Journal::compact`].
    fn write_checkpoint(&mut self, temp: &Path, tip: &State) -> Result<usize, StoreError> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(temp)
            .map_err(|error| io_error("temp", &error))?;
        let payload = payload_frame(tip);
        let commit = commit_frame(tip.commit_rev);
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
    use crate::kernel::Kernel;
    use crate::Incarnation;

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
        bytes.extend_from_slice(&payload_frame(state));
        bytes.extend_from_slice(&commit_frame(state.commit_rev));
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
        wrong_commit.extend_from_slice(&payload_frame(&tip));
        wrong_commit.extend_from_slice(&commit_frame(CommitRev(9)));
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
}

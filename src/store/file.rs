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

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use crate::journal::Kind;
use crate::kernel::State;
use crate::{CommitRev, StoreId};

use super::frame::{
    commit_frame, preamble, payload_frame, scan, JournalScan, TailDamage, PREAMBLE_LEN,
};
use super::{io_error, sync_parent_dir, FaultPoint, StoreError};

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
    /// cannot accidentally get the ability to append.
    pub fn read(path: &Path, expected: StoreId) -> Result<JournalScan, StoreError> {
        let mut file = File::open(path).map_err(|error| io_error("open", &error))?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).map_err(|error| io_error("read", &error))?;
        scan(&bytes, expected)
    }

    /// Open an existing journal for appending.
    ///
    /// Opening must not modify one byte: the file's shape decides what recovery
    /// will read, so establishing the append position may not repair it first.
    /// The repair happens in [`Journal::append`], where it is part of the same
    /// ordered sequence as the write it protects.
    pub fn open_for_append(path: &Path, expected: StoreId) -> Result<Journal, StoreError> {
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .map_err(|error| io_error("open", &error))?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).map_err(|error| io_error("read", &error))?;
        let scanned = scan(&bytes, expected)?;
        let positions = AppendPositions::of(&scanned);
        Ok(Journal {
            path: path.to_path_buf(),
            store: expected,
            file,
            valid_len: positions.valid_len,
            last_commit_rev: scanned.records.iter().rev().find_map(|record| match &record.kind {
                Kind::Commit { commit_rev } => Some(*commit_rev),
                Kind::Payload { .. } => None,
            }),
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
        if self.poisoned.is_some() {
            return Err(StoreError::WriteRefused);
        }
        if state.store != self.store {
            return Err(StoreError::MixedStore { at: self.valid_len, expected: self.store, found: state.store });
        }
        self.discard_tail()?;
        let payload = payload_frame(state);
        let commit = commit_frame(state.commit_rev);
        match self.write_pair(&payload, &commit) {
            Ok(()) => {
                self.valid_len += payload.len() + commit.len();
                self.last_commit_rev = Some(state.commit_rev);
                Ok(state.commit_rev)
            }
            Err(failure) => {
                self.roll_back();
                Err(failure)
            }
        }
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

impl AppendPositions {
    /// The append point is the end of the last *committed* pair, not the end of
    /// the last complete frame. The two differ when the file ends with a payload
    /// frame whose commit never landed: that payload is a candidate, and starting
    /// the next append behind it would give recovery a payload with no commit
    /// followed by a pair, which it must then refuse.
    fn of(scan: &JournalScan) -> AppendPositions {
        let dangling = matches!(scan.records.last().map(|record| &record.kind), Some(Kind::Payload { .. }));
        if scan.tail.is_none() && !dangling {
            return AppendPositions { valid_len: scan.valid_len, tail: None };
        }
        let at = scan.committed_len;
        AppendPositions { valid_len: at, tail: Some(TailDamage { at, len: scan.file_len - at }) }
    }
}

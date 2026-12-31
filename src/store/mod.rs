//! File-backed durability for the kernel: a real journal file, a deterministic
//! state codec, and an external rollback floor.
//!
//! [`crate::journal`] models *ordered append-only records with an atomic commit
//! gate*. That model is the protocol; this module is the medium. Keeping them
//! apart is deliberate: the protocol can be read, reasoned about and compared
//! against an in-memory replay, while the medium has to answer questions the
//! in-memory log cannot even pose — what is a torn frame, what does a rename
//! guarantee, which bytes are on disk after a process dies.
//!
//! Three artefacts, each answering one question:
//!
//! * [`Journal`] (`journal` on disk) — the log itself. A 32-byte-plus-checksum
//!   preamble names the format and the store namespace, then frames. Each commit
//!   is two frames: a `payload` carrying the whole encoded [`State`], then a
//!   `commit` carrying only the revision it binds. The pair is the commit gate:
//!   the payload is made durable *before* the commit frame exists, so a crash can
//!   lose a commit but can never expose a committed revision whose state never
//!   landed.
//! * [`codec`] — one canonical byte string per state. The decoder refuses any
//!   encoding the encoder would not have produced (map order, duplicate keys,
//!   trailing bytes, out-of-range tags), so "the bytes decode" and "the bytes are
//!   the canonical form of what decoded" are the same statement. That is what
//!   makes a byte-level comparison between a replayed and a recovered state a
//!   real equality test rather than a hope.
//! * [`FloorFile`] — the one value that must not be reconstructed from the log.
//!   A journal can only ever be as fresh as its own last bytes; a floor written
//!   after the commit became durable is the only evidence that a *later* state
//!   once existed. Comparing the recovered revision against it is how a stale
//!   restore is refused instead of adopted.
//!
//! Failure posture is uniform and fail-closed: [nothing falls back][StoreError].
//! A damaged prefix, a mixed namespace, an unsupported format or a floor that
//! cannot be read is an error. Silently returning an older state would make a
//! rollback indistinguishable from a normal restart, which is exactly the
//! condition the floor exists to detect.
//!
//! # Simulated faults
//!
//! [`Journal::inject`] and [`FloorFile::inject`] arm *simulated* failures: the
//! library lies about the outcome of one write, sync, rename or rollback call and
//! the error path runs anyway. The operating system still has the bytes, so these
//! tests prove the error handling and the ordering of the calls, **not** what a
//! power cut leaves behind. Only the truncation and byte-flip tests in
//! `tests/durable.rs` and the process-abort tests in `tests/durable_crash.rs`
//! create real partial or real dead-process files. Both kinds are needed, and the
//! distinction is load-bearing when reading the evidence.
//!
//! [State]: crate::kernel::State
//! [nothing falls back]: StoreError

use std::io;
use std::path::{Path, PathBuf};

pub mod codec;
pub mod crc;
pub mod file;
pub mod floor;
pub mod frame;
pub mod host;
mod stream;

pub use codec::{decode_state, encode_state, CodecError};
pub use file::{Compaction, Journal};
pub use floor::{FloorError, FloorFile};
pub use frame::{
    scan, FrameDefect, JournalScan, TailDamage, TailKind, FLOOR_LEN, FORMAT_MAJOR, FORMAT_MINOR,
    FRAME_HEADER_LEN, PREAMBLE_LEN,
};
pub use host::{DurableError, DurableHost};
pub use stream::LatestScan;

use crate::journal::RecoverError;
use crate::{CommitRev, StoreId};

/// One simulated failure site. Arming a point makes exactly one call at that site
/// report failure; the point is consumed when it fires.
///
/// The points are named after the *step* they interrupt, not the function that
/// runs it, because the interesting property of each is what the on-disk artefact
/// looks like afterwards: a half-written payload frame, a payload frame whose
/// commit never landed, a rename that did not happen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FaultPoint {
    /// The preamble was written but its `sync_all` did not happen.
    PreambleSync,
    /// Half of the payload frame reached the file, then the write failed.
    PayloadWrite,
    /// The payload frame is complete but its `sync_data` did not happen.
    PayloadSync,
    /// Half of the commit frame reached the file, then the write failed.
    CommitWrite,
    /// The commit frame is complete but its `sync_data` did not happen.
    CommitSync,
    /// The rollback after a failed append could not truncate or could not sync.
    RollbackSync,
    /// The temporary floor record was opened but not written.
    FloorWrite,
    /// The temporary floor record is complete but its `sync_all` did not happen.
    FloorSync,
    /// The temporary floor record is durable but the rename over the target did
    /// not happen, so the previous floor is still the visible one.
    FloorRename,
    /// The rename happened but the parent directory was not synced, so the rename
    /// is not yet known to survive a crash.
    FloorDirSync,
    /// Half of the checkpoint's payload reached the temporary file, then the write
    /// failed. The journal itself is untouched.
    CompactWrite,
    /// The temporary checkpoint is complete but its `sync_all` did not happen.
    CompactSync,
    /// The checkpoint is written and verified but was not renamed over the journal,
    /// so the journal on disk is still the long one.
    CompactRename,
    /// The rename happened but the parent directory was not synced, so the
    /// replacement is not yet known to survive a crash.
    CompactDirSync,
}

/// Why the journal could not be created, read, scanned or appended to.
///
/// Every variant other than the two write-path ones is a refusal to interpret
/// bytes: the file is left alone and no state is returned. [`WriteRefused`] and
/// [`Injected`] are the write path, where "what is on disk" is the thing that
/// decides whether the journal may be used again.
///
/// [`WriteRefused`]: StoreError::WriteRefused
/// [`Injected`]: StoreError::Injected
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StoreError {
    /// A filesystem call failed. `op` names the step (`create`, `preamble`,
    /// `sync`, `sync_dir`, `open`, `read`, `write`, `seek`, `truncate`,
    /// `rollback`), so a caller can tell a full disk from a missing directory
    /// without a second syscall.
    Io { op: &'static str, kind: io::ErrorKind },
    /// Fewer bytes than a whole preamble. Nothing about the file is trustworthy,
    /// not even its namespace, so this is not treated as "an empty journal".
    TruncatedPreamble { len: usize },
    /// The file is not a journal of this format at all.
    BadPreamble { found: [u8; 8] },
    /// A format generation this build cannot interpret. Refusing is the only
    /// honest answer: guessing at a later layout would decode bytes as fields
    /// they are not.
    UnsupportedFormat { major: u16, minor: u16 },
    /// Reserved format bits are set by a writer that knew something this build
    /// does not. The bits are a promise about the body, so they cannot be ignored.
    UnsupportedFlags { flags: u32 },
    /// The preamble checksum does not cover the preamble. A corrupted `store`
    /// field would otherwise masquerade as a foreign file.
    PreambleChecksum { declared: u32, computed: u32 },
    /// The file names a different store. Its capabilities are not ours, so not
    /// even "read the last state" is a safe thing to do with it.
    ForeignStore { expected: StoreId, found: StoreId },
    /// Damage inside an otherwise committed prefix: a valid frame exists *after*
    /// the damage, so the damaged region is not the tail and truncating there
    /// would discard committed history.
    DamagedPrefix { at: usize },
    /// A checksum-valid frame that is structurally invalid. Checksums rule out
    /// physical damage, so this is a defect in the writer or in the format and is
    /// never a recoverable tail.
    CorruptFrame { at: usize, defect: FrameDefect },
    /// A frame whose payload belongs to a different store. Two namespaces in one
    /// file means the file was assembled by something that ignored the preamble.
    MixedStore { at: usize, expected: StoreId, found: StoreId },
    /// A compaction was asked for a state that is not the last committed one. A
    /// checkpoint of any other state would drop acknowledged commits or resurrect
    /// a revision the journal never durably held, so the candidate is refused
    /// instead of written. `durable` is `None` before the first commit.
    NotTheTip { durable: Option<CommitRev>, candidate: CommitRev },
    /// A compaction was asked for a state whose revision is the durable tip but
    /// whose encoded form is not the payload the journal holds. Two states can
    /// share a revision and differ in the incarnation, the spent ledger, the
    /// accounting or the block set; checkpointing the wrong one would replace
    /// acknowledged state with state the journal never held.
    TipMismatch { commit_rev: CommitRev },
    /// The temporary checkpoint did not read back as exactly one committed pair
    /// holding the candidate state. Nothing was replaced.
    CompactionUnverified,
    /// This journal was poisoned by a failed rollback, so its tail is unknown and
    /// every further append could leave a commit frame without its payload.
    WriteRefused,
    /// A simulated failure fired at `at` (see the module docs on simulated faults).
    Injected { at: FaultPoint },
    /// A frame body is longer than the header's `u32` length field can describe, so
    /// the frame has no encoding. It is refused before anything is written: a
    /// clamped header would acknowledge a commit that reads back as a damaged tail.
    FrameTooLarge { len: u64 },
    /// Another live handle already holds this journal's writer lock. The crate's
    /// model is one writer, one filesystem; a second handle would append at a
    /// `valid_len` it cached before the first one wrote, overwriting an
    /// acknowledged pair. Refused rather than queued: the caller cannot see the
    /// other writer and must not pretend it is alone.
    WriterBusy { path: PathBuf },
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreError::Io { op, kind } => write!(f, "journal {} failed: {:?}", op, kind),
            StoreError::TruncatedPreamble { len } => write!(f, "preamble truncated at {} bytes", len),
            StoreError::BadPreamble { found } => write!(f, "not a journal: {:?}", found),
            StoreError::UnsupportedFormat { major, minor } => {
                write!(f, "unsupported journal format {}.{}", major, minor)
            }
            StoreError::UnsupportedFlags { flags } => write!(f, "unsupported format flags {:#x}", flags),
            StoreError::PreambleChecksum { declared, computed } => {
                write!(f, "preamble checksum {:#010x} != {:#010x}", declared, computed)
            }
            StoreError::ForeignStore { expected, found } => {
                write!(f, "journal belongs to {:?}, not {:?}", found, expected)
            }
            StoreError::DamagedPrefix { at } => write!(f, "damage inside the committed prefix at byte {}", at),
            StoreError::CorruptFrame { at, defect } => write!(f, "corrupt frame at byte {}: {:?}", at, defect),
            StoreError::MixedStore { at, expected, found } => {
                write!(f, "frame at byte {} holds {:?}, expected {:?}", at, found, expected)
            }
            StoreError::NotTheTip { durable, candidate } => match durable {
                Some(durable) => {
                    write!(f, "cannot checkpoint revision {:?}: the durable tip is {:?}", candidate, durable)
                }
                None => write!(f, "cannot checkpoint revision {:?}: nothing is committed", candidate),
            },
            StoreError::TipMismatch { commit_rev } => write!(
                f,
                "cannot checkpoint revision {:?}: the committed payload holds a different state",
                commit_rev
            ),
            StoreError::CompactionUnverified => {
                write!(f, "the checkpoint did not read back as the committed state")
            }
            StoreError::WriteRefused => write!(f, "journal is poisoned and refuses further writes"),
            StoreError::Injected { at } => write!(f, "simulated failure at {:?}", at),
            StoreError::FrameTooLarge { len } => {
                write!(f, "a {} byte body has no frame encoding", len)
            }
            StoreError::WriterBusy { path } => {
                write!(f, "{} is already open for writing by another handle", path.display())
            }
        }
    }
}

impl std::error::Error for StoreError {}

/// A recovery that could not even reach the identity contract.
///
/// The split matters: [`Store`] means the file did not yield a log, so nothing was
/// decided about identity; [`Recover`] means a log existed and the identity
/// contract refused it. A caller retrying the first is doing I/O repair; a caller
/// hitting the second is looking at the wrong lifetime or the wrong store.
///
/// [`Store`]: OpenError::Store
/// [`Recover`]: OpenError::Recover
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpenError {
    Store(StoreError),
    Recover(RecoverError),
}

impl From<StoreError> for OpenError {
    fn from(e: StoreError) -> OpenError {
        OpenError::Store(e)
    }
}

impl From<RecoverError> for OpenError {
    fn from(e: RecoverError) -> OpenError {
        OpenError::Recover(e)
    }
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OpenError::Store(e) => write!(f, "{}", e),
            OpenError::Recover(e) => write!(f, "recovery refused: {:?}", e),
        }
    }
}

impl std::error::Error for OpenError {}

/// Map an I/O error to the step that produced it, keeping only the kind.
///
/// The kind is kept rather than the whole `io::Error` so the error enum stays
/// `Clone + PartialEq + Eq` and tests can assert one exact failure instead of
/// matching on a message.
pub(crate) fn io_error(op: &'static str, error: &io::Error) -> StoreError {
    StoreError::Io { op, kind: error.kind() }
}

/// Make a directory entry durable.
///
/// A file's own `sync_all` does not promise its *name* survives a crash: on a
/// POSIX filesystem the directory entry is separate metadata. Opening the parent
/// directory and syncing it is the portable way to ask for that second promise,
/// and it is what makes "the journal was created" survive the next power cut.
pub(crate) fn sync_parent_dir(path: &Path) -> io::Result<()> {
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let dir = std::fs::File::open(parent)?;
    dir.sync_all()
}

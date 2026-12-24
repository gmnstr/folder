//! The rollback floor: one number, stored outside the journal, that says how far
//! the host has ever been durable.
//!
//! A journal can only ever be as fresh as its own last bytes, so it cannot notice
//! that it *used to be* longer. The floor is the missing memory: it is written
//! after a commit became durable and never moves backwards, so a recovered
//! revision below the floor is proof that a later commit existed and is now gone.
//! That is the difference between "a normal restart" and "someone restored an old
//! copy", and it is the reason this file is separate from the journal rather than
//! one more record inside it — a record inside the journal would be lost by the
//! same event that loses the commits.
//!
//! Writing it is a three-step dance, in this order:
//!
//! 1. write the new record to `<path>.tmp` and sync it — the new value is durable
//!    before it can be seen;
//! 2. rename the temporary file over the target — the target is replaced
//!    atomically, so a reader sees either the old record or the new one and never
//!    a half-written one;
//! 3. sync the parent directory — the rename itself is durable.
//!
//! A stale `<path>.tmp` left by a dead process is not evidence of anything, so it
//! is removed before the next update rather than adopted or reported.
//!
//! A damaged floor is an error, never "absent". Treating an unreadable floor as
//! missing would disable exactly the check it exists for, so a caller that cannot
//! read it must decide to stop, not to continue without fencing.

use std::cell::RefCell;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use crate::{RollbackSeq, StoreId};

use super::crc::crc32;
use super::frame::{fixed, FLOOR_MAGIC, FLOOR_LEN, FORMAT_MAJOR, FORMAT_MINOR};
use super::{sync_parent_dir, FaultPoint};

/// Why a floor record could not be read or advanced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FloorError {
    /// A filesystem call failed. `op` names the step (`open`, `read`, `temp`,
    /// `write`, `sync`, `rename`, `sync_dir`).
    Io { op: &'static str, kind: std::io::ErrorKind },
    /// Fewer bytes than one record. Not "absent": a truncated record is a damaged
    /// record, and the durable value it held is unknown.
    Truncated { len: usize },
    /// More bytes than one record. The extra bytes were not written by this format.
    Trailing { len: usize },
    /// The file is not a floor record at all.
    BadMagic { found: [u8; 8] },
    /// A format generation this build cannot interpret.
    UnsupportedFormat { major: u16, minor: u16 },
    /// The record names a different store, so it says nothing about our durability.
    ForeignStore { expected: StoreId, found: StoreId },
    /// The record does not match its checksum. A corrupted sequence number must
    /// not be read as a lower one, which would look like an ordinary restart.
    Checksum { declared: u32, computed: u32 },
    /// The candidate is behind the durable floor, so writing it would erase the
    /// only evidence that a later state existed.
    Regression { durable: RollbackSeq, candidate: RollbackSeq },
    /// A simulated failure fired at `at` (see the module docs on simulated faults).
    Injected { at: FaultPoint },
    /// Another live handle already holds this floor's writer lock. Refused rather
    /// than queued: the caller that queued would write a position it decided from a
    /// read that the other writer has since moved.
    Busy { path: PathBuf },
}

impl std::fmt::Display for FloorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FloorError::Io { op, kind } => write!(f, "floor {} failed: {:?}", op, kind),
            FloorError::Truncated { len } => write!(f, "floor truncated at {} bytes", len),
            FloorError::Trailing { len } => write!(f, "floor has {} bytes, expected {}", len, FLOOR_LEN),
            FloorError::BadMagic { found } => write!(f, "not a floor record: {:?}", found),
            FloorError::UnsupportedFormat { major, minor } => {
                write!(f, "unsupported floor format {}.{}", major, minor)
            }
            FloorError::ForeignStore { expected, found } => {
                write!(f, "floor belongs to {:?}, not {:?}", found, expected)
            }
            FloorError::Checksum { declared, computed } => {
                write!(f, "floor checksum {:#010x} != {:#010x}", declared, computed)
            }
            FloorError::Regression { durable, candidate } => {
                write!(f, "floor candidate {} is behind durable {}", candidate.0, durable.0)
            }
            FloorError::Injected { at } => write!(f, "simulated failure at {:?}", at),
            FloorError::Busy { path } => {
                write!(f, "{} is already open for writing by another handle", path.display())
            }
        }
    }
}

impl std::error::Error for FloorError {}

/// A handle to one floor record. Cheap: it holds a path, a namespace and a lock
/// file, never a descriptor on the record itself, because the record must be
/// replaced by rename and a handle to the old inode would keep writing to the
/// unlinked one.
#[derive(Debug)]
pub struct FloorFile {
    path: PathBuf,
    store: StoreId,
    armed: RefCell<Vec<FaultPoint>>,
    /// The writer lock, taken on the first advance and held until this handle is
    /// dropped. `None` before the first write, because a handle that only reads
    /// needs no exclusion; `RefCell` because acquiring it is what `advance(&self)`
    /// does and the handle is not `Sync`.
    lock: RefCell<Option<File>>,
}

impl FloorFile {
    /// A handle for `path`'s record in `store`'s namespace.
    ///
    /// The store is part of the handle rather than an argument to every call
    /// because a floor that cannot say whose floor it is cannot verify the one
    /// thing it is read for. Every read and write therefore checks the namespace,
    /// and a record for another store is refused instead of adopted.
    pub fn new(path: &Path, store: StoreId) -> FloorFile {
        FloorFile {
            path: path.to_path_buf(),
            store,
            armed: RefCell::new(Vec::new()),
            lock: RefCell::new(None),
        }
    }

    /// The durable floor, or `None` when no record exists yet.
    ///
    /// Only a missing file means "no floor". Every other failure — truncated,
    /// foreign, unsupported, corrupted — is returned as an error, because a floor
    /// that cannot be read cannot prove anything and silence would be a lie.
    pub fn read(&self) -> Result<Option<RollbackSeq>, FloorError> {
        let mut file = match File::open(&self.path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(io_error("open", &error)),
        };
        // One record is all this format holds. Reading to the end would let a
        // damaged or hostile file choose how much memory recovery allocates before
        // the length is even validated, so the read stops one byte past the record
        // and the length the error reports comes from the metadata instead.
        let len = file.metadata().map_err(|error| io_error("stat", &error))?.len();
        let len = usize::try_from(len).unwrap_or(usize::MAX);
        if len > FLOOR_LEN {
            return Err(FloorError::Trailing { len });
        }
        let mut bytes = Vec::with_capacity(len);
        (&mut file)
            .take(FLOOR_LEN as u64)
            .read_to_end(&mut bytes)
            .map_err(|error| io_error("read", &error))?;
        self.decode(&bytes).map(Some)
    }

    /// Write `seq` as the durable floor.
    ///
    /// Advancing is idempotent but never regressive: re-writing the current value
    /// is allowed (a retry after a crash must be able to confirm what is already
    /// there), while a lower value is refused with the durable one in the error so
    /// the caller sees what it is trying to undo.
    ///
    /// The read, the comparison and the replacement happen under one writer lock
    /// taken on the first advance. Without it two live handles each read the same
    /// durable value and each write their own successor, so the later write can be
    /// the lower one and "never regressive" holds per handle while failing across
    /// handles. A second handle is refused with [`FloorError::Busy`], not queued:
    /// its comparison was made against a value the holder may already have moved.
    pub fn advance(&self, seq: RollbackSeq) -> Result<(), FloorError> {
        let mut lock = self.lock.borrow_mut();
        if lock.is_none() {
            *lock = Some(lock_floor(&self.path)?);
        }
        if let Some(durable) = self.read()? {
            if seq.0 < durable.0 {
                return Err(FloorError::Regression { durable, candidate: seq });
            }
        }
        self.write_record(seq)
    }

    /// Arm a simulated failure at `point`.
    ///
    /// The two directory-related points model the two distinct failures at the
    /// rename: [`FaultPoint::FloorRename`] stops before `std::fs::rename`, so nothing
    /// becomes visible and the previous floor still reads back; [`FaultPoint::FloorDirSync`]
    /// stops after the rename succeeded and before the parent directory is synced, so
    /// this process reads the *new* floor while its durability across a power cut is
    /// unknown. The second one is deliberately the awkward case: a caller told the
    /// advance failed must not assume the durable value did not move, and the test in
    /// `tests/durable.rs` records both halves of that split.
    #[doc(hidden)]
    pub fn inject(&self, point: FaultPoint) {
        self.armed.borrow_mut().push(point);
    }

    /// How many armed faults have not fired yet, so a test can prove the fault it
    /// armed is the one that fired.
    #[doc(hidden)]
    pub fn armed(&self) -> usize {
        self.armed.borrow().len()
    }

    /// The record's path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The store this handle answers for.
    pub fn store(&self) -> StoreId {
        self.store
    }

    fn decode(&self, bytes: &[u8]) -> Result<RollbackSeq, FloorError> {
        if bytes.len() < FLOOR_LEN {
            return Err(FloorError::Truncated { len: bytes.len() });
        }
        if bytes.len() > FLOOR_LEN {
            return Err(FloorError::Trailing { len: bytes.len() });
        }
        let record = match fixed::<FLOOR_LEN>(bytes) {
            Some(record) => record,
            None => return Err(FloorError::Truncated { len: bytes.len() }),
        };
        let mut magic = [0u8; 8];
        magic.copy_from_slice(&record[..8]);
        if magic != FLOOR_MAGIC {
            return Err(FloorError::BadMagic { found: magic });
        }
        let major = u16::from_le_bytes([record[8], record[9]]);
        let minor = u16::from_le_bytes([record[10], record[11]]);
        if (major, minor) != (FORMAT_MAJOR, FORMAT_MINOR) {
            return Err(FloorError::UnsupportedFormat { major, minor });
        }
        let computed = crc32(&record[..36]);
        let declared = u32::from_le_bytes([record[36], record[37], record[38], record[39]]);
        if declared != computed {
            return Err(FloorError::Checksum { declared, computed });
        }
        let mut raw = [0u8; 16];
        raw.copy_from_slice(&record[12..28]);
        let found = StoreId(u128::from_le_bytes(raw));
        if found != self.store {
            return Err(FloorError::ForeignStore { expected: self.store, found });
        }
        let mut seq = [0u8; 8];
        seq.copy_from_slice(&record[28..36]);
        Ok(RollbackSeq(u64::from_le_bytes(seq)))
    }

    fn write_record(&self, seq: RollbackSeq) -> Result<(), FloorError> {
        let temp = self.temp_path();
        // A temporary file from a process that died mid-update is not evidence of
        // anything: it is removed rather than trusted, and a failure to remove it
        // shows up as the `create_new` below refusing to run.
        let _ = std::fs::remove_file(&temp);
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
            .map_err(|error| io_error("temp", &error))?;
        if self.take_fault(FaultPoint::FloorWrite) {
            return Err(FloorError::Injected { at: FaultPoint::FloorWrite });
        }
        file.write_all(&encode_record(self.store, seq)).map_err(|error| io_error("write", &error))?;
        if self.take_fault(FaultPoint::FloorSync) {
            return Err(FloorError::Injected { at: FaultPoint::FloorSync });
        }
        file.sync_all().map_err(|error| io_error("sync", &error))?;
        drop(file);
        // The rename fails: nothing becomes visible, the temporary file is all that
        // is left, and the previous floor is still the one that reads back.
        if self.take_fault(FaultPoint::FloorRename) {
            return Err(FloorError::Injected { at: FaultPoint::FloorRename });
        }
        std::fs::rename(&temp, &self.path).map_err(|error| io_error("rename", &error))?;
        // The rename succeeded and only the durability of the directory entry was
        // lost. This process sees the new floor, which is the state a real power cut
        // in this window leaves behind: the record is at the new name, and whether
        // that name survives the cut is the filesystem's decision, not ours.
        if self.take_fault(FaultPoint::FloorDirSync) {
            return Err(FloorError::Injected { at: FaultPoint::FloorDirSync });
        }
        sync_parent_dir(&self.path).map_err(|error| io_error("sync_dir", &error))?;
        Ok(())
    }

    fn temp_path(&self) -> PathBuf {
        let mut temp = self.path.clone().into_os_string();
        temp.push(".tmp");
        PathBuf::from(temp)
    }

    fn take_fault(&self, point: FaultPoint) -> bool {
        let mut armed = self.armed.borrow_mut();
        match armed.iter().position(|candidate| *candidate == point) {
            Some(index) => {
                armed.remove(index);
                true
            }
            None => false,
        }
    }
}

/// The lock file beside the record.
///
/// The record itself is replaced by rename, so its inode changes and a lock taken
/// on it would guard a file the next writer never opens. The sidecar's name never
/// moves, so it is the name that is locked.
fn lock_path(path: &Path) -> PathBuf {
    let mut lock = path.to_path_buf().into_os_string();
    lock.push(".lock");
    PathBuf::from(lock)
}

/// Take the one-writer lock for `path`, or refuse with [`FloorError::Busy`].
///
/// Non-blocking on purpose: a caller that queued here would compare its candidate
/// against a value read before it queued, and losing that comparison silently is
/// the same defect as having no lock at all.
fn lock_floor(path: &Path) -> Result<File, FloorError> {
    use std::os::unix::io::AsRawFd;
    extern "C" {
        fn flock(fd: i32, operation: i32) -> i32;
    }
    const LOCK_EX: i32 = 2;
    const LOCK_NB: i32 = 4;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path(path))
        .map_err(|error| io_error("lock", &error))?;
    if unsafe { flock(lock.as_raw_fd(), LOCK_EX | LOCK_NB) } != 0 {
        return Err(FloorError::Busy { path: path.to_path_buf() });
    }
    Ok(lock)
}

/// One record: magic, version, store, sequence, checksum over all of it.
fn encode_record(store: StoreId, seq: RollbackSeq) -> [u8; FLOOR_LEN] {
    let mut buf = [0u8; FLOOR_LEN];
    buf[..8].copy_from_slice(&FLOOR_MAGIC);
    buf[8..10].copy_from_slice(&FORMAT_MAJOR.to_le_bytes());
    buf[10..12].copy_from_slice(&FORMAT_MINOR.to_le_bytes());
    buf[12..28].copy_from_slice(&store.0.to_le_bytes());
    buf[28..36].copy_from_slice(&seq.0.to_le_bytes());
    let crc = crc32(&buf[..36]);
    buf[36..].copy_from_slice(&crc.to_le_bytes());
    buf
}

fn io_error(op: &'static str, error: &std::io::Error) -> FloorError {
    FloorError::Io { op, kind: error.kind() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("acp-floor-unit-{}-{}", std::process::id(), name));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        dir.join("floor")
    }

    #[test]
    fn a_record_round_trips_and_a_damaged_one_is_an_error() {
        // Discriminates: corruption must never read as absence, because absence
        // disables rollback detection.
        let path = scratch("roundtrip");
        let floor = FloorFile::new(&path, StoreId::new(5));
        assert_eq!(floor.read(), Ok(None));
        floor.advance(RollbackSeq(3)).expect("first write");
        assert_eq!(floor.read(), Ok(Some(RollbackSeq(3))));
        assert!(matches!(
            floor.advance(RollbackSeq(2)),
            Err(FloorError::Regression { durable, candidate })
                if durable == RollbackSeq(3) && candidate == RollbackSeq(2)
        ));

        let mut bytes = std::fs::read(&path).expect("read back");
        let last = bytes.len() - 1;
        bytes[last] ^= 0xff;
        std::fs::write(&path, &bytes).expect("corrupt");
        assert!(matches!(floor.read(), Err(FloorError::Checksum { .. })));
    }

    #[test]
    fn a_dir_sync_fault_models_the_rename_that_landed() {
        // Discriminates: the two directory points are different failures. FloorRename
        // stops before std::fs::rename, so the old floor is still what reads back;
        // FloorDirSync stops after it succeeded, so the new floor is visible here and
        // only its survival across a power cut is unknown.
        let path = scratch("dir-sync");
        let floor = FloorFile::new(&path, StoreId::new(5));
        floor.advance(RollbackSeq(4)).expect("write a floor");

        floor.inject(FaultPoint::FloorRename);
        assert!(matches!(
            floor.advance(RollbackSeq(5)),
            Err(FloorError::Injected { at: FaultPoint::FloorRename })
        ));
        assert_eq!(floor.read(), Ok(Some(RollbackSeq(4))), "a failed rename leaves the old floor in place");

        floor.inject(FaultPoint::FloorDirSync);
        assert!(matches!(
            floor.advance(RollbackSeq(5)),
            Err(FloorError::Injected { at: FaultPoint::FloorDirSync })
        ));
        assert_eq!(
            floor.read(),
            Ok(Some(RollbackSeq(5))),
            "the rename landed, so the new floor is the one this process reads"
        );
        // The writer names its temporary by appending `.tmp` to the whole path, so
        // for an extensioned floor name that is not `Path::with_extension("tmp")`.
        let temp = floor.temp_path();
        assert!(!temp.exists(), "the rename moved the temporary file, so nothing is left behind");
    }

    #[test]
    fn a_failed_rename_leaves_the_temporary_at_the_path_the_writer_built() {
        // Discriminates: `FloorRename` stops before `std::fs::rename`, so the only
        // name a failed advance adds is the writer's temporary file — and for a
        // floor file with an extension that name is `floor.acp.tmp`, which is not
        // what `Path::with_extension("tmp")` names. A probe derived from the floor
        // path therefore reports "nothing left behind" about a file the code did
        // write, and the absence it proves is about a name that never existed.
        let path = scratch("failed-rename").with_file_name("floor.acp");
        let floor = FloorFile::new(&path, StoreId::new(5));
        floor.advance(RollbackSeq(4)).expect("write a floor");

        floor.inject(FaultPoint::FloorRename);
        assert!(matches!(
            floor.advance(RollbackSeq(5)),
            Err(FloorError::Injected { at: FaultPoint::FloorRename })
        ));
        // The probe is the writer's own temporary path (`floor.acp.tmp` here), not a
        // path derived from the floor name, so it names the file the code writes.
        let temp = floor.temp_path();
        assert!(
            temp.exists(),
            "the rename never ran, so the writer's temporary file is still on disk"
        );
    }

    #[test]
    fn a_record_for_another_store_is_refused() {
        let path = scratch("foreign");
        let written = encode_record(StoreId::new(1), RollbackSeq(4));
        std::fs::write(&path, written).expect("seed a foreign record");
        let floor = FloorFile::new(&path, StoreId::new(2));
        assert_eq!(
            floor.read(),
            Err(FloorError::ForeignStore { expected: StoreId::new(2), found: StoreId::new(1) })
        );
    }

    /// The environment variable that turns the re-invoked binary into the second
    /// writer. The child is this same test binary, so the case involves two real
    /// processes and no mock.
    const SECOND_WRITER: &str = "FOLDER_SECOND_WRITER_FLOOR";

    #[test]
    fn a_second_process_is_refused_the_floor_lock() {
        // Discriminates: with no lock the child reads 5, writes 7 and reports success,
        // and the holder's own advance to 6 then compares against 7 or overwrites it —
        // the exact lost update the lock exists to prevent. The child reports through
        // its exit status because a panic in a child process is not a panic in this
        // one; exit 3 means "I advanced", which is the refusal failing.
        if let Some(floor_path) = std::env::var_os(SECOND_WRITER) {
            let floor = FloorFile::new(Path::new(&floor_path), StoreId::new(5));
            match floor.advance(RollbackSeq(7)) {
                Err(FloorError::Busy { .. }) => {
                    println!("refused: another handle holds the floor lock");
                    return;
                }
                Ok(()) => {
                    println!("advanced over a live holder");
                    std::process::exit(3);
                }
                Err(other) => panic!("expected the typed refusal, got {other:?}"),
            }
        }

        let path = scratch("second-process");
        let floor = FloorFile::new(&path, StoreId::new(5));
        floor.advance(RollbackSeq(5)).expect("the first writer takes the lock");

        let child = std::process::Command::new(std::env::current_exe().expect("the test binary"))
            .args([
                "--exact",
                "store::floor::tests::a_second_process_is_refused_the_floor_lock",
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

        // The refusal left the record at the holder's value, and the holder can still
        // move it forward from what it itself last wrote.
        assert_eq!(floor.read(), Ok(Some(RollbackSeq(5))), "the refused writer wrote nothing");
        floor.advance(RollbackSeq(6)).expect("the holder keeps writing");
        assert_eq!(floor.read(), Ok(Some(RollbackSeq(6))));

        // Dropping the handle releases the lock, so the next process can take it.
        drop(floor);
        let next = FloorFile::new(&path, StoreId::new(5));
        next.advance(RollbackSeq(8)).expect("a released lock is open to the next writer");
        assert_eq!(next.read(), Ok(Some(RollbackSeq(8))));
    }
}

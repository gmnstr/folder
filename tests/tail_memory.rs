//! What a damaged tail is allowed to cost.
//!
//! The look-ahead that tells a damaged tail from a damaged prefix has to test
//! candidate offsets, and a damaged header is free to declare any body length that
//! still fits the file. If that length were trusted before the checksum ran, the
//! memory a recovery spends would be chosen by the damaged bytes rather than by the
//! state it adopts — the bound the store claims would hold for intact journals only,
//! which is the case it never needs.
//!
//! This binary has its own counting allocator so the assertion is on bytes actually
//! requested, not on the file size after the fact.

use std::alloc::{GlobalAlloc, Layout, System};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use folder_core::history::History;
use folder_core::kernel::Kernel;
use folder_core::store::frame::{FRAME_MAGIC, KIND_PAYLOAD};
use folder_core::store::{Journal, FRAME_HEADER_LEN};
use folder_core::{Incarnation, StoreId};

// ---------------------------------------------------------------------------
// counting allocator
// ---------------------------------------------------------------------------

struct Counting;

/// Bytes currently handed out; adjusted on every alloc/dealloc.
static LIVE: AtomicUsize = AtomicUsize::new(0);
/// High-water mark of `LIVE` since the last reset.
static PEAK: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let pointer = System.alloc(layout);
        if !pointer.is_null() {
            let live = LIVE.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
            PEAK.fetch_max(live, Ordering::Relaxed);
        }
        pointer
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        System.dealloc(pointer, layout);
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// Run `body` and report the highest live total it reached above its start.
fn peak_of<T>(body: impl FnOnce() -> T) -> (T, usize) {
    let start = LIVE.load(Ordering::Relaxed);
    PEAK.store(start, Ordering::Relaxed);
    let value = body();
    let peak = PEAK.load(Ordering::Relaxed).saturating_sub(start);
    (value, peak)
}

// ---------------------------------------------------------------------------
// fixtures
// ---------------------------------------------------------------------------

/// A scratch directory that removes itself.
struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Scratch {
        let root = match std::env::var_os("ACP_DURABLE_TEST_DIR") {
            Some(dir) => PathBuf::from(dir),
            None => std::env::temp_dir(),
        };
        let dir = root.join(format!("acp-tail-memory-{}-{}", std::process::id(), name));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("scratch directory");
        Scratch { dir }
    }

    fn path(&self) -> PathBuf {
        self.dir.join("journal")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn state(messages: usize) -> folder_core::kernel::State {
    let mut history = History::new();
    for index in 0..messages {
        history.append(format!("message {}", index + 1));
    }
    Kernel::with_identity(StoreId::new(3), Incarnation::new(1), &history).state().clone()
}

/// Append damage that a header declares to be `body_len` bytes long.
fn damage(path: &Path, body_len: usize) {
    let mut header = [0u8; FRAME_HEADER_LEN];
    header[..4].copy_from_slice(&FRAME_MAGIC);
    header[4..8].copy_from_slice(&(body_len as u32).to_le_bytes());
    header[8] = KIND_PAYLOAD;
    // The checksum field is left zero, and this asserts the claim that makes the
    // zero a mismatch rather than an accident of the pairing: the scanner's
    // checksum for this exact header prefix and body is not zero. The header bytes
    // before the checksum are the prefix `crc32_pair` is fed, so the assertion
    // below is the same computation the scan performs.
    let mut prefix = [0u8; FRAME_HEADER_LEN - 4];
    prefix.copy_from_slice(&header[..FRAME_HEADER_LEN - 4]);
    let body = vec![0xA5u8; body_len];
    assert_ne!(
        folder_core::store::crc::crc32_pair(&prefix, &body),
        0,
        "a zeroed checksum field must mismatch this header/body pair"
    );
    let mut file = OpenOptions::new().append(true).open(path).expect("open for damage");
    file.write_all(&header).expect("header");
    file.write_all(&body).expect("body");
    file.sync_all().expect("sync damage");
}

// ---------------------------------------------------------------------------
// the property
// ---------------------------------------------------------------------------

#[test]
fn a_damaged_tail_cannot_make_recovery_allocate_its_declared_length() {
    // Discriminates: a look-ahead that buffered the declared body would allocate
    // `body_len` per candidate offset, so a header claiming a megabyte would make
    // recovery's peak a function of the file. The damaged tail is still a tail —
    // no complete frame follows it — so recovery must reach the committed state
    // while holding a constant amount of memory per candidate.
    let scratch = Scratch::new("declared-length");
    let path = scratch.path();

    let mut journal = Journal::create(&path, StoreId::new(3)).expect("create");
    journal.append(&state(200)).expect("append");
    drop(journal);

    const DECLARED: usize = 1 << 20;
    damage(&path, DECLARED);
    let file_len = fs::metadata(&path).expect("metadata").len() as usize;
    assert!(file_len > DECLARED, "the damaged body must be in the file: {file_len} <= {DECLARED}");

    let (scan, peak) = peak_of(|| Journal::read_latest(&path, StoreId::new(3)).expect("recovery"));

    assert!(scan.state.is_some(), "the committed state is before the damage and must be adopted");
    assert!(
        peak < DECLARED / 2,
        "recovery allocated {peak} bytes for a {DECLARED}-byte declared body in a {file_len}-byte file"
    );
}

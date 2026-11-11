//! Streaming scan: the framing rules of [`super::frame`] driven over a reader, so
//! that recovering a journal never requires holding the journal in memory.
//!
//! The framing itself is defined once, in `frame.rs`: what a preamble must be,
//! which header bytes are trusted, when a body's checksum covers it, and which
//! failures are physically recoverable (a torn tail) as opposed to semantic (a
//! frame this format cannot interpret). This module only *drives* those rules in
//! file order and hands each complete record to a sink:
//!
//! * [`RecordsSink`] materialises every record, which is what the byte-slice
//!   [`super::frame::scan`] exposes. Its memory is proportional to the number of
//!   records.
//! * [`LatestSink`] keeps only the last committed [`State`] and validates the pair
//!   chain as it goes, which is what recovery actually needs. Its memory is
//!   proportional to one state, not to the number of commits — the property that
//!   makes the store's recovery cost independent of its history.
//!
//! # Memory bound
//!
//! One frame body is buffered at a time, because interpreting a payload means
//! decoding the whole encoded state. That is the floor: recovery has to hold the
//! state it adopts. What this module removes is the *other* term, the accumulated
//! record list, which for an append-only journal grew with every commit ever made.
//!
//! The look-ahead that distinguishes a damaged tail from a damaged prefix also
//! stays bounded: it seeks to candidate offsets and folds at most [`TAIL_CHUNK`]
//! bytes at a time into a running checksum, instead of buffering a candidate body
//! whose declared length a damaged header is free to inflate, or scanning a byte
//! slice that is already in memory.

use std::convert::Infallible;
use std::io::{Read, Seek, SeekFrom};

use crate::journal::{CommittedChain, Kind, Record, RecoverError};
use crate::kernel::State;
use crate::{CommitRev, StoreId};

use super::crc::{crc32_pair, Crc32};
use super::frame::{
    check_frame_store, check_preamble, classify, tail_kind, FrameDefect, TailDamage, TailKind,
    FRAME_HEADER_FIELDS, FRAME_HEADER_LEN, FRAME_MAGIC, PREAMBLE_LEN,
};
use super::{io_error, StoreError};

/// What a scan knows once it reaches the end of the readable region.
///
/// Offsets, not records: a caller that wants the records supplies a sink that
/// keeps them, and a caller that wants only the tip supplies one that does not.
pub(crate) struct Scan {
    /// The store the preamble names (checked against the caller's expectation).
    pub store: StoreId,
    /// How many complete frames were handed to the sink.
    pub records: usize,
    /// End of the last complete frame.
    pub valid_len: usize,
    /// End of the last complete commit frame.
    pub committed_len: usize,
    /// The file's length, so `valid_len < file_len` exactly when there is a tail.
    pub file_len: usize,
    /// The damaged region at the end, if one was found.
    pub tail: Option<TailDamage>,
}

/// A scan that ended on the last committed state instead of on a record list.
///
/// This is the shape recovery reads: one adopted state, plus the offsets a writer
/// needs to know where the committed history stops. Everything the journal ever
/// committed before that state is, by construction, contained in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LatestScan {
    /// The store the file names.
    pub store: StoreId,
    /// The last committed state, or `None` before the first commit.
    pub state: Option<State>,
    /// How many complete frames the file held.
    pub records: usize,
    /// End of the last complete frame.
    pub valid_len: usize,
    /// End of the last complete committed pair.
    pub committed_len: usize,
    /// The file's length.
    pub file_len: usize,
    /// The damaged region at the end, if one was found.
    pub tail: Option<TailDamage>,
}

impl LatestScan {
    /// Classify what follows the last committed pair; see
    /// [`super::frame::JournalScan::tail_kind`].
    pub fn tail_kind(&self) -> TailKind {
        tail_kind(self.committed_len, self.valid_len, self.tail.as_ref())
    }
}

/// Why a scan stopped: the bytes were refused, or the sink refused a record.
///
/// The sink error is its own variant rather than folded into [`StoreError`],
/// because "the file is not readable" and "the log is not a valid chain" are
/// different answers to different questions — and because a sink that can never
/// fail (the materialising one) must be able to say so in its type.
pub(crate) enum ScanError<E> {
    Store(StoreError),
    Sink(E),
}

impl<E> From<StoreError> for ScanError<E> {
    fn from(error: StoreError) -> ScanError<E> {
        ScanError::Store(error)
    }
}

/// What a scan does with each complete record, in file order.
pub(crate) trait Sink {
    type Error;

    /// One complete, checksum-valid, structurally valid frame.
    ///
    /// `index` is its zero-based position among the frames of the file, which is
    /// the index every recovery error uses: a caller that reports "the pair at 4"
    /// and a caller that indexes a `Vec<Record>` must agree.
    fn record(&mut self, index: usize, kind: Kind) -> Result<(), Self::Error>;
}

/// Every record, in file order. The materialising view.
#[derive(Default)]
pub(crate) struct RecordsSink {
    pub records: Vec<Record>,
}

impl Sink for RecordsSink {
    type Error = Infallible;

    fn record(&mut self, index: usize, kind: Kind) -> Result<(), Infallible> {
        self.records.push(Record { seq: index as u32, torn: false, kind });
        Ok(())
    }
}

/// The last committed state, and nothing else.
///
/// The chain validation is the file's half of what `Log::recover` does for the
/// in-memory log: a payload must be followed by a commit naming the same
/// revision, revisions must be contiguous from the first commit, and a commit may
/// not appear without a payload. A trailing payload is an uncommitted candidate
/// and is simply dropped.
pub(crate) struct LatestSink {
    chain: CommittedChain,
    pending: Option<(usize, State)>,
}

impl LatestSink {
    pub(crate) fn new() -> LatestSink {
        LatestSink { chain: CommittedChain::new(), pending: None }
    }

    pub(crate) fn into_state(self) -> Option<State> {
        self.chain.into_state()
    }
}

impl Sink for LatestSink {
    type Error = RecoverError;

    fn record(&mut self, index: usize, kind: Kind) -> Result<(), RecoverError> {
        match kind {
            Kind::Payload { state } => {
                if let Some((at, pending)) = self.pending.take() {
                    // Two payloads with no commit between them: the first one's
                    // commit decision never landed, and the next payload proves a
                    // position was skipped rather than interrupted.
                    return Err(RecoverError::PayloadMismatch {
                        at,
                        expected: self.chain.next_rev().map(CommitRev),
                        found: Some(pending.commit_rev),
                    });
                }
                self.pending = Some((index, state));
                Ok(())
            }
            Kind::Commit { commit_rev } => match self.pending.take() {
                Some((at, state)) => self.chain.commit(at, state, commit_rev),
                None => Err(RecoverError::OrphanCommit { at: index, commit_rev }),
            },
        }
    }
}

/// What the *writer* needs to know about a file it is about to append to: the
/// position of the last commit and whether the file ends on an uncommitted
/// payload. No pairing rules are enforced here — opening for append must not
/// reinterpret a log that recovery would reject later; it only locates the point.
#[derive(Default)]
pub(crate) struct PositionsSink {
    pub last_commit_rev: Option<CommitRev>,
    pub last_is_payload: bool,
}

impl Sink for PositionsSink {
    type Error = Infallible;

    fn record(&mut self, _index: usize, kind: Kind) -> Result<(), Infallible> {
        self.last_is_payload = matches!(kind, Kind::Payload { .. });
        if let Kind::Commit { commit_rev } = kind {
            self.last_commit_rev = Some(commit_rev);
        }
        Ok(())
    }
}

/// Drive the framing rules over `reader`, handing each record to `sink`.
///
/// The reader is consumed sequentially apart from the look-ahead seek that
/// distinguishes damage inside the prefix from damage at the tail. Nothing is
/// written and no offset is repaired: what recovery reads is what the file holds.
pub(crate) fn drive<R: Read + Seek, S: Sink>(
    reader: &mut R,
    expected: StoreId,
    sink: &mut S,
) -> Result<Scan, ScanError<S::Error>> {
    let file_len = length(reader).map_err(ScanError::Store)?;
    reader.seek(SeekFrom::Start(0)).map_err(|error| ScanError::Store(io_error("seek", &error)))?;

    let mut preamble = [0u8; PREAMBLE_LEN];
    let got = fill(reader, &mut preamble).map_err(|error| ScanError::Store(io_error("read", &error)))?;
    if got < PREAMBLE_LEN {
        return Err(ScanError::Store(StoreError::TruncatedPreamble { len: got }));
    }
    let store = check_preamble(&preamble, expected).map_err(ScanError::Store)?;

    let mut records = 0usize;
    let mut committed_len = PREAMBLE_LEN;
    let mut at = PREAMBLE_LEN;
    while at < file_len {
        match probe(reader, at, file_len).map_err(ScanError::Store)? {
            Probe::Complete { kind, body_len } => {
                check_frame_store(&kind, at, store).map_err(ScanError::Store)?;
                let end = at + FRAME_HEADER_LEN + body_len;
                let is_commit = matches!(kind, Kind::Commit { .. });
                sink.record(records, kind).map_err(ScanError::Sink)?;
                records += 1;
                at = end;
                if is_commit {
                    committed_len = at;
                }
            }
            Probe::Semantic(defect) => {
                return Err(ScanError::Store(StoreError::CorruptFrame { at, defect }))
            }
            Probe::Physical => {
                // Damage is a tail only when nothing valid follows it: a valid
                // frame later in the file means committed history surrounds the
                // damage, and truncating there would discard it.
                if find_valid_frame(reader, at + 1, file_len).map_err(ScanError::Store)?.is_some() {
                    return Err(ScanError::Store(StoreError::DamagedPrefix { at }));
                }
                return Ok(Scan {
                    store,
                    records,
                    valid_len: at,
                    committed_len,
                    file_len,
                    tail: Some(TailDamage { at, len: file_len - at }),
                });
            }
        }
    }
    Ok(Scan { store, records, valid_len: at, committed_len, file_len, tail: None })
}

/// What one frame looks like at the current offset.
enum Probe {
    /// Header and body are present, the checksum covers both, and the frame is
    /// structurally valid.
    Complete { kind: Kind, body_len: usize },
    /// Damage an interrupted write can cause: something is missing or the bytes do
    /// not match their checksum.
    Physical,
    /// The bytes match their checksum but do not describe a frame this format has.
    Semantic(FrameDefect),
}

/// Fold a frame body into its header's checksum, reading it in fixed-size pieces.
///
/// `reader` must sit at the first body byte. Returns `None` if the file ends before
/// the declared length — the caller treats that as physical damage. The point of the
/// chunking is that the declared length is attacker- or damage-chosen: until the
/// checksum has matched, the bytes are not known to be a body at all, so their
/// declared size must not decide an allocation.
fn body_checksum<R: Read>(
    reader: &mut R,
    header: &[u8; FRAME_HEADER_LEN],
    body_len: usize,
) -> Result<Option<u32>, StoreError> {
    let mut crc = Crc32::new();
    crc.update(&header[..FRAME_HEADER_FIELDS]);
    let mut remaining = body_len;
    let mut chunk = vec![0u8; body_len.min(TAIL_CHUNK)];
    while remaining > 0 {
        let want = remaining.min(chunk.len());
        if fill(reader, &mut chunk[..want]).map_err(|error| io_error("read", &error))? < want {
            return Ok(None);
        }
        crc.update(&chunk[..want]);
        remaining -= want;
    }
    Ok(Some(crc.finish()))
}

/// Read and classify one frame at `at`, buffering only its body.
///
/// The body is materialised only after its checksum has matched; a header whose
/// declared length fits the file but whose bytes do not checksum cannot make this
/// function allocate that length.
fn probe<R: Read + Seek>(reader: &mut R, at: usize, file_len: usize) -> Result<Probe, StoreError> {
    if file_len.saturating_sub(at) < FRAME_HEADER_LEN {
        return Ok(Probe::Physical);
    }
    reader.seek(SeekFrom::Start(at as u64)).map_err(|error| io_error("seek", &error))?;
    let mut header = [0u8; FRAME_HEADER_LEN];
    fill(reader, &mut header).map_err(|error| io_error("read", &error))?;
    if header[..4] != FRAME_MAGIC {
        return Ok(Probe::Physical);
    }
    let body_len = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
    let end = match FRAME_HEADER_LEN.checked_add(body_len as usize) {
        Some(end) => end,
        None => return Ok(Probe::Physical),
    };
    if end > file_len - at {
        return Ok(Probe::Physical);
    }
    let declared = u32::from_le_bytes([header[12], header[13], header[14], header[15]]);
    // A body small enough to be one chunk is read once and checked in place; a
    // larger one is folded into the checksum first and materialised only after it
    // matches, so a damaged header cannot choose the allocation.
    let body = if body_len as usize <= TAIL_CHUNK {
        let mut body = vec![0u8; body_len as usize];
        fill(reader, &mut body).map_err(|error| io_error("read", &error))?;
        if crc32_pair(&header[..FRAME_HEADER_FIELDS], &body) != declared {
            return Ok(Probe::Physical);
        }
        body
    } else {
        match body_checksum(reader, &header, body_len as usize)? {
            Some(checksum) if checksum == declared => {}
            _ => return Ok(Probe::Physical),
        }
        reader
            .seek(SeekFrom::Start((at + FRAME_HEADER_LEN) as u64))
            .map_err(|error| io_error("seek", &error))?;
        let mut body = vec![0u8; body_len as usize];
        fill(reader, &mut body).map_err(|error| io_error("read", &error))?;
        body
    };
    if header[9] != 0 || header[10] != 0 || header[11] != 0 {
        return Ok(Probe::Semantic(FrameDefect::ReservedBits { reserved: [header[9], header[10], header[11]] }));
    }
    match classify(header[8], &body) {
        Ok(kind) => Ok(Probe::Complete { kind, body_len: body_len as usize }),
        Err(defect) => Ok(Probe::Semantic(defect)),
    }
}

/// True when a complete, checksum-valid frame starts at `from`.
///
/// The body is deliberately not decoded here, and neither is the kind interpreted:
/// this search only has to answer "is there more frame-shaped data after the
/// damage", and being generous is safe because a false positive ends in
/// [`StoreError::DamagedPrefix`] rather than in a truncated log. Detection is
/// kind-agnostic; interpretation is not — [`classify`] is what rejects a kind this
/// format does not have, and it must get the chance to, instead of the frame being
/// written off as damage.
fn find_valid_frame<R: Read + Seek>(reader: &mut R, from: usize, file_len: usize) -> Result<Option<usize>, StoreError> {
    let mut at = from;
    while at + FRAME_HEADER_LEN <= file_len {
        reader.seek(SeekFrom::Start(at as u64)).map_err(|error| io_error("seek", &error))?;
        let mut header = [0u8; FRAME_HEADER_LEN];
        if fill(reader, &mut header).map_err(|error| io_error("read", &error))? < FRAME_HEADER_LEN {
            return Ok(None);
        }
        if header[..4] != FRAME_MAGIC {
            at += 1;
            continue;
        }
        let body_len = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
        let fits = FRAME_HEADER_LEN.checked_add(body_len).map(|end| at + end <= file_len) == Some(true);
        if !fits {
            at += 1;
            continue;
        }
        let declared = u32::from_le_bytes([header[12], header[13], header[14], header[15]]);
        match body_checksum(reader, &header, body_len)? {
            Some(checksum) if checksum == declared => return Ok(Some(at)),
            Some(_) => {}
            None => return Ok(None),
        }
        at += 1;
    }
    Ok(None)
}

/// The number of bytes a tail search folds into the checksum per read.
///
/// A damaged header can declare a length that still fits the file, so the search
/// must never buffer a candidate body whole; this is the memory it may spend on any
/// one candidate, whatever the file length.
const TAIL_CHUNK: usize = 64 * 1024;

/// The readable length of the file behind `reader`.
fn length<R: Seek>(reader: &mut R) -> Result<usize, StoreError> {
    let end = reader.seek(SeekFrom::End(0)).map_err(|error| io_error("seek", &error))?;
    Ok(end as usize)
}

/// Read until `buf` is full or the reader ends; returns how many bytes landed.
///
/// A short read is not an error here: it is either a torn tail or a file that is
/// shorter than its metadata claimed, and both are classified by the caller. An
/// `Interrupted` read is retried rather than reported, because it says nothing
/// about the file.
fn fill<R: Read>(reader: &mut R, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut filled = 0usize;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(read) => filled += read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    Ok(filled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::crc::crc32_pair;
    use crate::store::frame::{commit_frame, frame, preamble, KIND_COMMIT};
    use crate::store::scan;
    use crate::{CommitRev, StoreId};

    /// A complete, checksum-valid frame whose reserved header bytes are not zero.
    ///
    /// The envelope is exactly what the writer would produce; only the three bytes
    /// this format reserves are set, and the checksum is recomputed over them so the
    /// frame is genuine evidence of a writer that this reader does not understand.
    fn reserved_frame() -> Vec<u8> {
        let genuine = commit_frame(CommitRev(1)).expect("a revision encodes");
        let mut bytes = frame(KIND_COMMIT, &genuine[FRAME_HEADER_LEN..]).expect("a small body encodes");
        bytes[9] = 1;
        let checksum = crc32_pair(&bytes[..FRAME_HEADER_FIELDS], &bytes[FRAME_HEADER_LEN..]);
        bytes[12..16].copy_from_slice(&checksum.to_le_bytes());
        bytes
    }

    /// A damaged byte followed by a checksum-valid frame is damage inside the
    /// prefix, whatever that frame's reserved bits say.
    ///
    /// The look-ahead that tells a torn tail from a damaged prefix only has to
    /// answer "is there more frame-shaped data after the damage". A frame that is
    /// checksum-valid answers yes; if the search ignores it because of a header
    /// field this reader does not interpret, the damage is written off as a
    /// discardable tail and the next append truncates the file past it.
    #[test]
    fn a_checksum_valid_frame_with_reserved_bits_is_not_a_tail() {
        let store = StoreId::new(11);
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&preamble(store));
        bytes.push(0x7f);
        bytes.extend_from_slice(&reserved_frame());

        match scan(&bytes, store) {
            Err(StoreError::DamagedPrefix { at }) => assert_eq!(at, PREAMBLE_LEN),
            other => panic!("a valid frame after damage must be refused as prefix damage, got {other:?}"),
        }
    }
}

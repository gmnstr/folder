//! The bytes on disk: one preamble and a sequence of frames, plus the scan that
//! reads a byte string back as records, damage or neither.
//!
//! Everything here exists to answer one question *before* any state is
//! interpreted: which part of this file is known to have been written completely?
//! The answer cannot come from the file's length — a torn write leaves a length
//! behind — so each region carries its own checksum, and the scan proceeds only
//! while the checksums agree.
//!
//! The distinction the scan draws is between two kinds of bad frame, and it is
//! the whole safety argument:
//!
//! * **Physical** damage (a short header, a short body, bad magic, a checksum
//!   that does not cover the bytes) is what an interrupted write or a power cut
//!   leaves. It is tolerable *at the end of the file* — that region is the tail,
//!   nothing after it committed, and the writer truncates it before appending.
//!   The same damage is fatal anywhere else, because then a valid frame exists
//!   *after* it: committed history surrounds the damage, and reading past it would
//!   mean skipping data that may have been part of a commit.
//! * **Semantic** damage (a frame whose checksum is valid but whose contents are
//!   not what this format says: an unknown kind, a commit body of the wrong size,
//!   a payload that does not decode, non-zero reserved bits) cannot be the result
//!   of a torn write, because the checksum covers those bytes. It is a defect in
//!   the writer or a format this build does not know. It is always fatal, and it
//!   is never silently treated as the end of the log: an unknown frame kind is
//!   exactly what a newer writer would append, and stopping there would resurrect
//!   an older state as if the newer commits had never happened.
//!
//! Deciding between the two is one-directional on purpose: when in doubt, the
//! scan searches for any checksum-valid known frame later in the file, and a false
//! positive only turns a recoverable tail into a fail-closed error. The reverse
//! mistake — calling damage a tail and truncating committed history — cannot
//! happen that way.

use crate::journal::{Kind, Record};
use crate::kernel::State;
use crate::{CommitRev, StoreId};

use super::codec::decode_state;
use super::crc::{crc32, crc32_pair};
use super::StoreError;

/// The format generation this build writes and the only one it reads.
///
/// A major mismatch means fields this build would misread as fields it knows; a
/// minor mismatch means a writer knew something extra. Both are refused rather
/// than guessed at, because a journal is read to decide what is durable.
pub const FORMAT_MAJOR: u16 = 1;
/// See [`FORMAT_MAJOR`].
pub const FORMAT_MINOR: u16 = 0;

/// Names a journal file.
pub const PREAMBLE_MAGIC: [u8; 8] = *b"ACPTXNLG";
/// Names one frame inside a journal.
pub const FRAME_MAGIC: [u8; 4] = *b"ACPF";
/// Names a rollback-floor record.
pub const FLOOR_MAGIC: [u8; 8] = *b"ACPTXNFL";

/// Bytes before the preamble checksum: magic, version, flags, store.
const PREAMBLE_FIELDS: usize = 32;
/// The whole preamble, fields plus checksum. The checksum covers `0..32`.
pub const PREAMBLE_LEN: usize = PREAMBLE_FIELDS + 4;

/// Header bytes before the checksum: magic, body length, kind, reserved.
const FRAME_HEADER_FIELDS: usize = 12;
/// The whole frame header, fields plus checksum.
pub const FRAME_HEADER_LEN: usize = 16;

/// Bytes of a floor record before its checksum.
const FLOOR_FIELDS: usize = 36;
/// The whole floor record. The checksum covers `0..36`.
pub const FLOOR_LEN: usize = FLOOR_FIELDS + 4;

/// A frame body carrying a whole encoded [`State`].
pub const KIND_PAYLOAD: u8 = 1;
/// A frame body carrying only the revision the preceding payload is committed at.
pub const KIND_COMMIT: u8 = 2;

/// What survives of a journal after the scan stops at a damaged tail.
///
/// The tail is not an error because it is the normal shape of an interrupted
/// append: the writer will truncate from [`at`](TailDamage::at) and carry on. It
/// is reported anyway so the writer knows it must truncate before appending, and
/// so a caller can see that the file was longer than its records.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TailDamage {
    /// Offset where the uninterpretable region begins.
    pub at: usize,
    /// How many bytes were not interpreted.
    pub len: usize,
}

/// A journal read back as far as its checksums allow.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JournalScan {
    /// Complete records, in file order, each with its index as `seq`.
    pub records: Vec<Record>,
    /// End of the last complete frame. Equal to [`PREAMBLE_LEN`] for a journal
    /// that was created but never committed to.
    pub valid_len: usize,
    /// End of the last complete *commit* frame, or [`PREAMBLE_LEN`] before the
    /// first commit. A writer appending after `valid_len` instead would append
    /// behind a payload whose commit never landed, so this is the offset an append
    /// may safely start at; the two differ exactly when the file ends with an
    /// uncommitted candidate.
    pub committed_len: usize,
    /// The file's length. `valid_len < file_len` exactly when there is a tail.
    pub file_len: usize,
    /// The damaged region at the end, if one was found.
    pub tail: Option<TailDamage>,
}

/// What the end of the file holds beyond the last committed pair.
///
/// The distinction exists because the two shapes mean opposite things. A complete,
/// checksum-valid payload with no commit after it is *not* damage: it is the
/// candidate half of an append that stopped before its commit decision, and
/// discarding it is the correct, expected repair. Bytes that do not form a whole
/// frame are the residue of an interrupted write. Only the second may be called
/// damage, and only physical damage is ever recoverable as a tail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TailKind {
    /// The file ends exactly where its last commit frame ends.
    Clean,
    /// A complete payload frame that no commit frame follows: an uncommitted
    /// candidate, which recovery discards and the writer truncates.
    UncommittedPayload {
        /// Offset where the candidate payload begins — the last commit boundary.
        at: usize,
        /// How many bytes the candidate occupies.
        len: usize,
    },
    /// Bytes that are not a whole frame: the residue of an interrupted write.
    Damaged(TailDamage),
}

impl JournalScan {
    /// Classify what follows the last committed pair.
    ///
    /// A damaged tail takes precedence over an uncommitted payload when both are
    /// present (a candidate payload followed by a partial commit frame): the
    /// damage is the fact a caller must act on, and the candidate is still visible
    /// in [`records`](JournalScan::records).
    pub fn tail_kind(&self) -> TailKind {
        if let Some(damage) = &self.tail {
            return TailKind::Damaged(damage.clone());
        }
        if self.committed_len < self.valid_len {
            return TailKind::UncommittedPayload {
                at: self.committed_len,
                len: self.valid_len - self.committed_len,
            };
        }
        TailKind::Clean
    }
}

/// Why a checksum-valid frame is still not a frame this format defines.
///
/// None of these can be produced by a torn write, because the checksum covers the
/// bytes in question; each one therefore names a real disagreement between writer
/// and reader and is fatal rather than recoverable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FrameDefect {
    /// A kind this build does not define. A newer writer's commit looks exactly
    /// like this, which is why it may never be read as the end of the log.
    UnknownKind { kind: u8 },
    /// Header bytes reserved for a later format generation are set.
    ReservedBits { reserved: [u8; 3] },
    /// A commit frame's body is not exactly one `u64` revision.
    CommitBodyLength { len: u32 },
    /// A payload frame whose body is not a canonical state.
    Payload(super::codec::CodecError),
}

/// Read a journal file's records.
///
/// Validation is ordered so that the *cheapest, most general* failure is reported
/// first: this is not a journal at all, then this is a journal this build cannot
/// read, then this journal is not ours, and only then the frames. A caller
/// diagnosis of "wrong file" should not depend on the frames being intact.
pub fn scan(bytes: &[u8], expected: StoreId) -> Result<JournalScan, StoreError> {
    let store = check_preamble(bytes, expected)?;
    let mut records: Vec<Record> = Vec::new();
    let mut committed_len = PREAMBLE_LEN;
    let mut at = PREAMBLE_LEN;
    while at < bytes.len() {
        match inspect_frame(&bytes[at..]) {
            Probe::Complete { kind, body_len } => {
                check_frame_store(&kind, at, store)?;
                records.push(Record { seq: records.len() as u32, torn: false, kind: *kind });
                at += FRAME_HEADER_LEN + body_len;
                if matches!(records.last().map(|record| &record.kind), Some(Kind::Commit { .. })) {
                    committed_len = at;
                }
            }
            Probe::Semantic(defect) => return Err(StoreError::CorruptFrame { at, defect }),
            Probe::Physical => return register_damage(bytes, at, records, committed_len),
        }
    }
    Ok(JournalScan { records, valid_len: at, committed_len, file_len: bytes.len(), tail: None })
}

/// The preamble's store, or a refusal.
fn check_preamble(bytes: &[u8], expected: StoreId) -> Result<StoreId, StoreError> {
    let preamble = fixed::<PREAMBLE_LEN>(bytes).ok_or(StoreError::TruncatedPreamble { len: bytes.len() })?;
    let mut magic = [0u8; 8];
    magic.copy_from_slice(&preamble[..8]);
    if magic != PREAMBLE_MAGIC {
        return Err(StoreError::BadPreamble { found: magic });
    }
    let major = u16::from_le_bytes([preamble[8], preamble[9]]);
    let minor = u16::from_le_bytes([preamble[10], preamble[11]]);
    if (major, minor) != (FORMAT_MAJOR, FORMAT_MINOR) {
        return Err(StoreError::UnsupportedFormat { major, minor });
    }
    let flags = u32::from_le_bytes([preamble[12], preamble[13], preamble[14], preamble[15]]);
    if flags != 0 {
        return Err(StoreError::UnsupportedFlags { flags });
    }
    let computed = crc32(&preamble[..PREAMBLE_FIELDS]);
    let declared = u32::from_le_bytes([preamble[32], preamble[33], preamble[34], preamble[35]]);
    if declared != computed {
        return Err(StoreError::PreambleChecksum { declared, computed });
    }
    let mut raw = [0u8; 16];
    raw.copy_from_slice(&preamble[16..32]);
    let found = StoreId(u128::from_le_bytes(raw));
    if found != expected {
        return Err(StoreError::ForeignStore { expected, found });
    }
    Ok(found)
}

/// A payload is allowed to carry any state *except* one that names another store:
/// the preamble is the namespace of the whole file, and two namespaces in one log
/// would mean recovery decided which store it was reading twice.
fn check_frame_store(kind: &Kind, at: usize, store: StoreId) -> Result<(), StoreError> {
    match kind {
        Kind::Payload { state } if state.store != store => {
            Err(StoreError::MixedStore { at, expected: store, found: state.store })
        }
        _ => Ok(()),
    }
}

/// A physical failure at `at` is a tail only when nothing valid follows it.
fn register_damage(
    bytes: &[u8],
    at: usize,
    records: Vec<Record>,
    committed_len: usize,
) -> Result<JournalScan, StoreError> {
    if find_valid_frame(bytes, at + 1).is_some() {
        return Err(StoreError::DamagedPrefix { at });
    }
    let tail = TailDamage { at, len: bytes.len() - at };
    Ok(JournalScan { records, valid_len: at, committed_len, file_len: bytes.len(), tail: Some(tail) })
}

/// What one frame looks like at the current offset.
enum Probe {
    /// Header and body are present, the checksum covers both, and the frame is
    /// structurally valid.
    ///
    /// The record is boxed because a payload record carries a whole `State`: the
    /// interesting probes on a damaged file are the cheap ones, and paying the
    /// allocation only for a frame that is actually complete keeps the failure
    /// paths allocation-free.
    Complete { kind: Box<Kind>, body_len: usize },
    /// Damage an interrupted write can cause: something is missing or the bytes do
    /// not match their checksum.
    Physical,
    /// The bytes match their checksum but do not describe a frame this format has.
    Semantic(FrameDefect),
}

fn inspect_frame(rest: &[u8]) -> Probe {
    let header = match fixed::<FRAME_HEADER_LEN>(rest) {
        Some(header) => header,
        None => return Probe::Physical,
    };
    if header[..4] != FRAME_MAGIC {
        return Probe::Physical;
    }
    let body_len = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
    let end = match FRAME_HEADER_LEN.checked_add(body_len as usize) {
        Some(end) => end,
        None => return Probe::Physical,
    };
    let body = match rest.get(FRAME_HEADER_LEN..end) {
        Some(body) => body,
        None => return Probe::Physical,
    };
    let declared = u32::from_le_bytes([header[12], header[13], header[14], header[15]]);
    if crc32_pair(&header[..FRAME_HEADER_FIELDS], body) != declared {
        return Probe::Physical;
    }
    if header[9] != 0 || header[10] != 0 || header[11] != 0 {
        return Probe::Semantic(FrameDefect::ReservedBits { reserved: [header[9], header[10], header[11]] });
    }
    let kind = match classify(header[8], body) {
        Ok(kind) => kind,
        Err(defect) => return Probe::Semantic(defect),
    };
    Probe::Complete { kind: Box::new(kind), body_len: body_len as usize }
}

/// Interpret a checksum-valid body by its kind tag.
fn classify(tag: u8, body: &[u8]) -> Result<Kind, FrameDefect> {
    match tag {
        KIND_PAYLOAD => match decode_state(body) {
            Ok(state) => Ok(Kind::Payload { state }),
            Err(error) => Err(FrameDefect::Payload(error)),
        },
        KIND_COMMIT => match fixed::<8>(body) {
            Some(raw) => {
                let mut value = [0u8; 8];
                value.copy_from_slice(raw);
                Ok(Kind::Commit { commit_rev: CommitRev(u64::from_le_bytes(value)) })
            }
            None => Err(FrameDefect::CommitBodyLength { len: body.len() as u32 }),
        },
        kind => Err(FrameDefect::UnknownKind { kind }),
    }
}

/// True when a complete, checksum-valid frame starts at `from`.
///
/// The payload body is deliberately not decoded here, and neither is the kind
/// interpreted: this search only has to answer "is there more frame-shaped data
/// after the damage", and being generous is safe because a false positive ends in
/// [`StoreError::DamagedPrefix`] rather than in a truncated log. Detection is
/// kind-agnostic; interpretation is not — [`classify`] is what rejects a kind this
/// format does not have, and it must get the chance to, instead of the frame being
/// written off as damage.
fn find_valid_frame(bytes: &[u8], from: usize) -> Option<usize> {
    let mut at = from;
    while at + FRAME_HEADER_LEN <= bytes.len() {
        if is_whole_frame(&bytes[at..]) {
            return Some(at);
        }
        at += 1;
    }
    None
}

fn is_whole_frame(rest: &[u8]) -> bool {
    let header = match fixed::<FRAME_HEADER_LEN>(rest) {
        Some(header) => header,
        None => return false,
    };
    if header[..4] != FRAME_MAGIC || header[9] != 0 || header[10] != 0 || header[11] != 0 {
        return false;
    }
    let body_len = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
    let body = match FRAME_HEADER_LEN.checked_add(body_len).and_then(|end| rest.get(FRAME_HEADER_LEN..end)) {
        Some(body) => body,
        None => return false,
    };
    let declared = u32::from_le_bytes([header[12], header[13], header[14], header[15]]);
    crc32_pair(&header[..FRAME_HEADER_FIELDS], body) == declared
}

/// The first `N` bytes as a fixed-size array, or `None`.
///
/// Used instead of indexing so that every read below is checked once, by length,
/// rather than at each field: a journal is untrusted input and a short file must
/// end in an error, not a panic.
pub(crate) fn fixed<const N: usize>(bytes: &[u8]) -> Option<&[u8; N]> {
    bytes.first_chunk::<N>()
}

/// The preamble for a journal in `store`'s namespace.
pub(crate) fn preamble(store: StoreId) -> [u8; PREAMBLE_LEN] {
    let mut buf = [0u8; PREAMBLE_LEN];
    buf[..8].copy_from_slice(&PREAMBLE_MAGIC);
    buf[8..10].copy_from_slice(&FORMAT_MAJOR.to_le_bytes());
    buf[10..12].copy_from_slice(&FORMAT_MINOR.to_le_bytes());
    // Flags are reserved and must be zero; this writer defines none.
    buf[16..32].copy_from_slice(&store.0.to_le_bytes());
    let crc = crc32(&buf[..PREAMBLE_FIELDS]);
    buf[PREAMBLE_FIELDS..].copy_from_slice(&crc.to_le_bytes());
    buf
}

/// One frame: header, then body, checksum over both.
///
/// The checksum is computed over the bytes *as written*, including the length and
/// kind the reader will act on, so a frame whose header disagrees with its body
/// cannot pass as intact.
pub(crate) fn frame(kind: u8, body: &[u8]) -> Vec<u8> {
    // A body longer than `u32::MAX` has no encoding. Clamping the declared length
    // is the safe direction: the header checksum covers the length field, so such a
    // frame reads back as short-and-damaged (a tail) instead of as a well-formed
    // frame with a wrong body.
    let body_len = body.len().min(u32::MAX as usize) as u32;
    let mut buf = vec![0u8; FRAME_HEADER_LEN + body.len()];
    buf[..4].copy_from_slice(&FRAME_MAGIC);
    buf[4..8].copy_from_slice(&body_len.to_le_bytes());
    buf[8] = kind;
    let crc = crc32_pair(&buf[..FRAME_HEADER_FIELDS], body);
    buf[FRAME_HEADER_FIELDS..FRAME_HEADER_LEN].copy_from_slice(&crc.to_le_bytes());
    buf[FRAME_HEADER_LEN..].copy_from_slice(body);
    buf
}

/// The payload half of a commit: the entire state.
pub(crate) fn payload_frame(state: &State) -> Vec<u8> {
    frame(KIND_PAYLOAD, &super::codec::encode_state(state))
}

/// The commit half: the revision the preceding payload becomes durable at.
///
/// It carries the revision rather than a flag because recovery has to bind a
/// payload to a position: a payload whose own `commit_rev` disagrees with this
/// frame is a damaged pair, not a commit.
pub(crate) fn commit_frame(commit_rev: CommitRev) -> Vec<u8> {
    frame(KIND_COMMIT, &commit_rev.0.to_le_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::History;
    use crate::kernel::Kernel;

    fn session() -> State {
        let mut history = History::new();
        history.append("first");
        Kernel::with_identity(StoreId::new(1), crate::Incarnation::new(1), &history).state().clone()
    }

    fn committed(store: StoreId, state: &State) -> Vec<u8> {
        let mut bytes = preamble(store).to_vec();
        bytes.extend_from_slice(&payload_frame(state));
        bytes.extend_from_slice(&commit_frame(state.commit_rev));
        bytes
    }

    #[test]
    fn a_preamble_is_checked_before_anything_in_it_is_trusted() {
        // Discriminates: the length and the checksum are the two things a later
        // reader relies on. A hash that did not cover the store field would let a
        // flipped byte masquerade as a foreign journal instead of as damage.
        let bytes = preamble(StoreId::new(9));
        assert_eq!(bytes.len(), PREAMBLE_LEN);
        assert_eq!(scan(&bytes, StoreId::new(9)).expect("own preamble").valid_len, PREAMBLE_LEN);

        let mut corrupt = bytes;
        corrupt[20] ^= 0xff;
        assert!(matches!(
            scan(&corrupt, StoreId::new(9)),
            Err(StoreError::PreambleChecksum { .. })
        ));
        assert!(matches!(scan(&bytes[..PREAMBLE_LEN - 1], StoreId::new(9)), Err(StoreError::TruncatedPreamble { .. })));
    }

    #[test]
    fn a_frame_round_trips_and_the_scan_ends_on_a_frame_boundary() {
        let state = session();
        let bytes = committed(StoreId::new(1), &state);
        let scan = scan(&bytes, StoreId::new(1)).expect("intact journal");
        assert_eq!(scan.valid_len, bytes.len());
        assert_eq!(scan.tail, None);
        assert_eq!(scan.records.len(), 2);
        assert_eq!(
            scan.records[0].kind,
            Kind::Payload { state: state.clone() }
        );
        assert_eq!(scan.records[1].kind, Kind::Commit { commit_rev: state.commit_rev });
    }

    #[test]
    fn a_complete_payload_without_a_commit_is_a_candidate_not_damage() {
        // Discriminates: the scan may not call a checksum-valid frame damage. A
        // payload whose commit decision never landed is the ordinary uncommitted
        // candidate, and confusing the two would either truncate a good frame or
        // treat an interrupted append as a corrupt file.
        let state = session();
        let mut bytes = preamble(StoreId::new(1)).to_vec();
        bytes.extend_from_slice(&payload_frame(&state));
        let scanned = scan(&bytes, StoreId::new(1)).expect("a candidate scans clean");
        assert_eq!(scanned.tail, None, "a whole frame is not damage");
        assert_eq!(scanned.committed_len, PREAMBLE_LEN);
        assert_eq!(scanned.valid_len, bytes.len());
        assert_eq!(
            scanned.tail_kind(),
            TailKind::UncommittedPayload { at: PREAMBLE_LEN, len: bytes.len() - PREAMBLE_LEN }
        );

        let mut committed = bytes.clone();
        committed.extend_from_slice(&commit_frame(state.commit_rev));
        assert_eq!(scan(&committed, StoreId::new(1)).expect("intact").tail_kind(), TailKind::Clean);
    }

    #[test]
    fn an_interrupted_write_is_a_tail_but_damage_with_data_after_it_is_a_prefix() {
        // Discriminates: the same byte-level failure means different things
        // depending on what follows. A cut at the end is the normal torn append;
        // a flipped byte with a valid frame behind it means committed history was
        // damaged and truncating would silently drop it.
        let state = session();
        let bytes = committed(StoreId::new(1), &state);
        let cut = scan(&bytes[..bytes.len() - 3], StoreId::new(1)).expect("torn tail scans");
        // The last complete frame is the payload; the commit frame was cut short.
        assert_eq!(cut.valid_len, bytes.len() - FRAME_HEADER_LEN - 8);
        assert_eq!(cut.tail, Some(TailDamage { at: cut.valid_len, len: 21 }));

        let mut flipped = bytes.clone();
        flipped[PREAMBLE_LEN + FRAME_HEADER_LEN] ^= 0xff;
        assert!(matches!(scan(&flipped, StoreId::new(1)), Err(StoreError::DamagedPrefix { .. })));
    }

    #[test]
    fn a_checksum_valid_unknown_kind_is_a_defect_not_an_end_of_log() {
        // Discriminates: an unknown kind is exactly what a newer writer appends.
        // Treating it as the tail would recover an older state as if the newer
        // commit had never happened.
        let state = session();
        let mut bytes = committed(StoreId::new(1), &state);
        let unknown = frame(9, b"whatever");
        bytes.extend_from_slice(&unknown);
        assert_eq!(
            scan(&bytes, StoreId::new(1)),
            Err(StoreError::CorruptFrame {
                at: bytes.len() - unknown.len(),
                defect: FrameDefect::UnknownKind { kind: 9 },
            })
        );
    }

    #[test]
    fn a_payload_from_another_store_is_refused() {
        let state = session();
        let bytes = committed(StoreId::new(1), &state);
        assert!(matches!(
            scan(&bytes, StoreId::new(2)),
            Err(StoreError::ForeignStore { expected, found }) if expected == StoreId::new(2) && found == StoreId::new(1)
        ));
    }
}

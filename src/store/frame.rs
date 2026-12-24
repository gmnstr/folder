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

use std::io::Cursor;

use crate::journal::{Kind, Record};
use crate::kernel::{BlockStatus, Retirement, State};
use crate::{CommitRev, StoreId};

use super::codec::{decode_state, decode_state_v1, decode_state_v3};
use super::crc::{crc32, crc32_pair};
use super::stream::{drive, RecordsSink, ScanError};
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
pub(crate) const FRAME_HEADER_FIELDS: usize = 12;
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
/// A payload body in the current encoding, which may carry copied provenance and
/// decomposed retirement.
///
/// The envelope version stays where it is, because the frame already names its own
/// body encoding here: a journal written before decomposition keeps `KIND_PAYLOAD`
/// frames that decode exactly as they always did, and a journal that gained new
/// frames since is still readable frame by frame rather than needing a rewrite. A
/// reader that predates this tag refuses it as an unknown kind, which is the honest
/// failure — it cannot know what the body means.
pub const KIND_PAYLOAD_V2: u8 = 3;

/// Payload in the interned-string body (prototype K1).
pub const KIND_PAYLOAD_V3: u8 = 4;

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
        tail_kind(self.committed_len, self.valid_len, self.tail.as_ref())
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
///
/// This is the materialising view of one scan; [`super::stream`] drives the same
/// framing rules over a reader, so the rules live in one place and a caller that
/// only wants the last committed state never holds the whole file.
pub fn scan(bytes: &[u8], expected: StoreId) -> Result<JournalScan, StoreError> {
    let mut sink = RecordsSink::default();
    let mut reader = Cursor::new(bytes);
    match drive(&mut reader, expected, &mut sink) {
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

/// Classify what follows the last committed pair.
///
/// Shared by both scan shapes so a streaming caller and a materialising caller
/// cannot disagree about whether the file ends clean, on a candidate, or in damage.
pub(crate) fn tail_kind(committed_len: usize, valid_len: usize, tail: Option<&TailDamage>) -> TailKind {
    if let Some(damage) = tail {
        return TailKind::Damaged(damage.clone());
    }
    if committed_len < valid_len {
        return TailKind::UncommittedPayload { at: committed_len, len: valid_len - committed_len };
    }
    TailKind::Clean
}

/// The preamble's store, or a refusal.
pub(crate) fn check_preamble(bytes: &[u8], expected: StoreId) -> Result<StoreId, StoreError> {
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
pub(crate) fn check_frame_store(kind: &Kind, at: usize, store: StoreId) -> Result<(), StoreError> {
    match kind {
        Kind::Payload { state } if state.store != store => {
            Err(StoreError::MixedStore { at, expected: store, found: state.store })
        }
        _ => Ok(()),
    }
}

/// Interpret a checksum-valid body by its kind tag.
pub(crate) fn classify(tag: u8, body: &[u8]) -> Result<Kind, FrameDefect> {
    match tag {
        KIND_PAYLOAD => match decode_state_v1(body) {
            Ok(state) => Ok(Kind::Payload { state }),
            Err(error) => Err(FrameDefect::Payload(error)),
        },
        KIND_PAYLOAD_V2 => match decode_state(body) {
            Ok(state) => Ok(Kind::Payload { state }),
            Err(error) => Err(FrameDefect::Payload(error)),
        },
        KIND_PAYLOAD_V3 => match decode_state_v3(body) {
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

/// The length field a frame body of `body_len` bytes can declare.
///
/// The header spends one `u32` on the body length, so a body above `u32::MAX` has
/// no encoding at all. This is the one place that decision is made, and it is a
/// refusal rather than a clamp: clamping wrote a frame whose header describes a
/// different body, which a reader can only see as damage in the tail — the writer
/// had already acknowledged a commit it could not read back. There is no correct
/// truncation of a frame, so a body this format cannot describe is refused before
/// anything is written.
pub(crate) fn length_field(body_len: usize) -> Result<u32, StoreError> {
    u32::try_from(body_len).map_err(|_| StoreError::FrameTooLarge { len: body_len as u64 })
}

/// One frame: header, then body, checksum over both.
///
/// The checksum is computed over the bytes *as written*, including the length and
/// kind the reader will act on, so a frame whose header disagrees with its body
/// cannot pass as intact.
pub(crate) fn frame(kind: u8, body: &[u8]) -> Result<Vec<u8>, StoreError> {
    let body_len = length_field(body.len())?;
    let mut buf = vec![0u8; FRAME_HEADER_LEN + body.len()];
    buf[..4].copy_from_slice(&FRAME_MAGIC);
    buf[4..8].copy_from_slice(&body_len.to_le_bytes());
    buf[8] = kind;
    let crc = crc32_pair(&buf[..FRAME_HEADER_FIELDS], body);
    buf[FRAME_HEADER_FIELDS..FRAME_HEADER_LEN].copy_from_slice(&crc.to_le_bytes());
    buf[FRAME_HEADER_LEN..].copy_from_slice(body);
    Ok(buf)
}

/// The payload half of a commit: the entire state, in the narrowest encoding it fits.
///
/// A state whose blocks only use what the first body encoding can express is written in
/// that encoding. The next identity follows at the end of either body as a tagged field
/// (`codec::write_state`); a state without one stays byte-identical to what a build before
/// decomposition would have written.
/// Anything newer needs the second encoding, and the frame's kind is what tells a
/// reader which body to expect.
pub(crate) fn payload_frame(state: &State) -> Result<Vec<u8>, StoreError> {
    if v3_enabled() {
        return frame(KIND_PAYLOAD_V3, &super::codec::encode_state_v3(state));
    }
    if fits_first_encoding(state) {
        frame(KIND_PAYLOAD, &super::codec::encode_state_v1(state))
    } else {
        frame(KIND_PAYLOAD_V2, &super::codec::encode_state(state))
    }
}

/// Whether every block fits what the first payload encoding can express.
///
/// The split between the two encodings was the frontier fields, so a `copied` edge
/// and a block retired by decomposition both need the second one. A tombstone is
/// included even though today's reader would accept its tag in either encoding:
/// `Retirement::Invalidated` is a tag that encoding never defined, and a kind-1
/// frame is a promise about the body that a reader from that era can keep.
fn fits_first_encoding(state: &State) -> bool {
    state.blocks.values().all(|block| {
        block.copied.is_empty()
            && !matches!(
                block.status,
                BlockStatus::Retired(Retirement::Decomposed { .. } | Retirement::Invalidated)
            )
    })
}

/// The payload half of a commit in the first encoding, whatever the state holds.
///
/// The frame above already chooses the first encoding whenever it is exact; this
/// forces it, so a store written before decomposition can be reproduced in the
/// shape it was actually written in even after the state has moved on.
#[cfg(test)]
pub(crate) fn payload_frame_v1(state: &State) -> Result<Vec<u8>, StoreError> {
    frame(KIND_PAYLOAD, &super::codec::encode_state_v1(state))
}

/// The commit half: the revision the preceding payload becomes durable at.
///
/// It carries the revision rather than a flag because recovery has to bind a
/// payload to a position: a payload whose own `commit_rev` disagrees with this
/// frame is a damaged pair, not a commit.
pub(crate) fn commit_frame(commit_rev: CommitRev) -> Result<Vec<u8>, StoreError> {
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
        bytes.extend_from_slice(&payload_frame(state).expect("a session state encodes"));
        bytes.extend_from_slice(&commit_frame(state.commit_rev).expect("a revision encodes"));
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
        bytes.extend_from_slice(&payload_frame(&state).expect("a state encodes"));
        let scanned = scan(&bytes, StoreId::new(1)).expect("a candidate scans clean");
        assert_eq!(scanned.tail, None, "a whole frame is not damage");
        assert_eq!(scanned.committed_len, PREAMBLE_LEN);
        assert_eq!(scanned.valid_len, bytes.len());
        assert_eq!(
            scanned.tail_kind(),
            TailKind::UncommittedPayload { at: PREAMBLE_LEN, len: bytes.len() - PREAMBLE_LEN }
        );

        let mut committed = bytes.clone();
        committed.extend_from_slice(&commit_frame(state.commit_rev).expect("a revision encodes"));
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
        let unknown = frame(9, b"whatever").expect("a two byte body encodes");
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

    /// A state with one folded block and nothing newer in it.
    fn folded() -> State {
        let mut history = History::new();
        history.append("first");
        history.append("second");
        let mut kernel =
            Kernel::with_identity(StoreId::new(1), crate::Incarnation::new(1), &history);
        let view_id = kernel.issue_view(&history).expect("a view");
        let (first, second) = {
            let view = kernel.view(view_id).expect("the view is retained");
            (
                view.msg_ref_at(0).expect("a message"),
                view.msg_ref_at(1).expect("a message"),
            )
        };
        let dispositions = vec![
            crate::kernel::Disposition::cover(first.id, 0),
            crate::kernel::Disposition::cover(second.id, 0),
        ];
        let prepared = kernel
            .prepare(
                &history,
                crate::kernel::ProposalDef {
                    id: crate::ProposalId(1),
                    base_view: view_id,
                    ops: vec![crate::kernel::Op::Fold {
                        sources: vec![first, second],
                        children: Vec::new(),
                        summary: "both messages".to_string(),
                        tier: 1,
                    }],
                    dispositions,
                },
            )
            .expect("the fold prepares");
        kernel.accept(&history, &prepared).expect("the fold commits");
        kernel.state().clone()
    }

    /// The kind byte of a frame, which is what a reader classifies on.
    fn kind_of(payload: &[u8]) -> u8 {
        payload[8]
    }

    #[test]
    fn a_state_that_fits_the_first_encoding_is_written_in_it() {
        test_v3::force(false);
        // Discriminates: the encoding follows the state, not the writer's age. A fold
        // with no copy and no decomposition is exactly what the build before the
        // frontier fields wrote, so the frame must claim the older body — and the body
        // must genuinely be that encoding, not current bytes behind an older tag,
        // because a kind-1 frame is read with the older reader.
        let state = folded();
        let payload = payload_frame(&state).expect("a folded state encodes");
        assert_eq!(kind_of(&payload), KIND_PAYLOAD, "a plain fold is written in the first encoding");
        let body = &payload[FRAME_HEADER_LEN..];
        assert_eq!(
            body,
            crate::store::codec::encode_state_v1(&state).as_slice(),
            "the body is the first encoding, not the current one"
        );
        assert_eq!(decode_state_v1(body).expect("the older body decodes"), state);

        let bytes = committed(StoreId::new(1), &state);
        let scanned = scan(&bytes, StoreId::new(1)).expect("intact");
        assert_eq!(
            scanned.records[0].kind,
            Kind::Payload { state: state.clone() },
            "recovery reads the encoding the writer chose"
        );
    }

    #[test]
    fn frontier_state_is_written_in_the_second_encoding() {
        test_v3::force(false);
        // Discriminates: each of the three things the first encoding cannot express
        // forces the current encoding. Without the selection the plain case above
        // fails; without this one a state carrying a copy edge would be written under
        // a tag whose reader truncates the block.
        let plain = folded();
        let id = *plain.blocks.keys().next().expect("the fold allocated a block");

        let mut copied = plain.clone();
        copied.blocks.get_mut(&id).expect("the block").copied = vec![id];
        let payload = payload_frame(&copied).expect("a copied state encodes");
        assert_eq!(kind_of(&payload), KIND_PAYLOAD_V2, "a copy edge needs the second encoding");
        assert_eq!(decode_state(&payload[FRAME_HEADER_LEN..]).expect("the current body decodes"), copied);

        let mut decomposed = plain.clone();
        decomposed.blocks.get_mut(&id).expect("the block").status =
            BlockStatus::Retired(Retirement::Decomposed { into: vec![id] });
        assert_eq!(
            kind_of(&payload_frame(&decomposed).expect("a decomposed state encodes")),
            KIND_PAYLOAD_V2,
            "a decomposition does too"
        );

        let mut tombstoned = plain.clone();
        tombstoned.blocks.get_mut(&id).expect("the block").status =
            BlockStatus::Retired(Retirement::Invalidated);
        assert_eq!(
            kind_of(&payload_frame(&tombstoned).expect("a tombstoned state encodes")),
            KIND_PAYLOAD_V2,
            "invalidation is a tag the first encoding never defined"
        );
    }

    #[test]
    fn a_body_above_the_length_field_is_refused_not_clamped() {
        // Discriminates: the length field is the format's only place for a body
        // size, so a body it cannot describe has no encoding. Clamping wrote a
        // frame whose header described a different body: the checksum then covered
        // the clamped length, the frame read back as a damaged tail, and the writer
        // had already reported the commit as durable. The decision is made by
        // `length_field`, which is what `frame` calls with the body it was given.
        //
        // Targets: the body size this test approaches exists only where `usize` is
        // wider than 32 bits. On a 32-bit target `u32::MAX as usize + 1` is a
        // folded overflow that the compiler denies (`#[deny(arithmetic_overflow)]`),
        // so the binary would not build at all — the value is bound at runtime here,
        // and the test says it did not run rather than passing on a target that has
        // no such body size to offer.
        if usize::BITS <= 32 {
            println!(
                "skipping: a 32-bit usize has no value above u32::MAX, so there is no over-bound body length to hand `length_field`"
            );
            return;
        }
        let over = u32::MAX as usize + 1;
        assert_eq!(length_field(u32::MAX as usize), Ok(u32::MAX));
        assert_eq!(
            length_field(over),
            Err(StoreError::FrameTooLarge { len: u32::MAX as u64 + 1 })
        );
        assert_eq!(
            frame(KIND_COMMIT, &[0u8; 8]).map(|bytes| bytes.len()),
            Ok(FRAME_HEADER_LEN + 8),
            "a body inside the field still encodes"
        );
    }

    #[test]
    fn a_declared_length_past_the_end_of_the_file_is_damage_not_a_defect() {
        // Discriminates: the reader must not launder an impossible length into a
        // generic corruption. A header claiming a `u32::MAX` body over a file that
        // ends right after it is a torn write — the checksum cannot even be
        // computed — so it is a damaged tail, and the classification must say so
        // rather than refusing the whole journal as `CorruptFrame`.
        let mut bytes = preamble(StoreId::new(1)).to_vec();
        let at = bytes.len();
        let mut header = [0u8; FRAME_HEADER_LEN];
        header[..4].copy_from_slice(&FRAME_MAGIC);
        header[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        header[8] = KIND_COMMIT;
        bytes.extend_from_slice(&header);

        let scanned = scan(&bytes, StoreId::new(1)).expect("the committed prefix is intact");
        assert_eq!(scanned.committed_len, at, "the impossible frame commits nothing");
        assert_eq!(
            scanned.tail_kind(),
            TailKind::Damaged(TailDamage { at, len: FRAME_HEADER_LEN }),
            "an over-claim is torn, not corrupt"
        );
    }
}

/// Prototype switch: write payloads in the interned-string body
/// (`FOLDER_TXN_PAYLOAD_V3`). Tests can override it per thread, so a suite run with the
/// variable set still checks the default encodings and the V3 path explicitly.
fn v3_enabled() -> bool {
    #[cfg(test)]
    if let Some(forced) = test_v3::FORCED.with(|cell| cell.get()) {
        return forced;
    }
    use std::sync::OnceLock;
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("FOLDER_TXN_PAYLOAD_V3").is_some())
}

#[cfg(test)]
pub(crate) mod test_v3 {
    use std::cell::Cell;
    thread_local! {
        pub(crate) static FORCED: Cell<Option<bool>> = const { Cell::new(None) };
    }
    /// Pin the payload encoding choice for the current test thread.
    pub(crate) fn force(on: bool) {
        FORCED.with(|cell| cell.set(Some(on)));
    }
}

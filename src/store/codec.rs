//! Canonical encoding of one committed [`State`].
//!
//! The journal is a byte log, but the property the tests need is stronger than
//! "these bytes decode to something": a recovered state must be *equal* to the
//! state that was committed, and `PartialEq` on a `State` is not enough to prove
//! that two byte strings carry the same authority. So the codec has one canon —
//! for every value there is exactly one encoding, and the decoder accepts nothing
//! else. Two consequences make the rest of the durability tests meaningful:
//!
//! * collections carry a count and then their items in a fixed order, and maps
//!   carry keys in strictly ascending order — out-of-order or duplicate keys are
//!   [`CodecError::NonCanonicalOrder`], so an accepted byte string re-encodes to
//!   itself, byte for byte;
//! * nothing is skipped or defaulted. Every field of [`State`] is written, in the
//!   order the struct declares it, so a decoder can never silently supply a
//!   `false` for a flag that the record never mentioned.
//!
//! The decoder is total on arbitrary input: it never panics and never trusts a
//! length. A declared length is checked against the bytes that actually remain
//! ([`CodecError::LengthOverflow`]) *before* anything is reserved, so a corrupted
//! count cannot ask for a huge allocation, and a short buffer is
//! [`CodecError::Truncated`] rather than a slice panic.
//!
//! All integers are little-endian and fixed width. There are no varints: a
//! variable-length integer would make the encoding depend on the value's
//! magnitude, and the point of this format is that a reader can find field `n`
//! by counting bytes, not by decoding fields `0..n`.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::history::Message;
use crate::kernel::{
    Accounted, Applied, Binding, Block, BlockRef, BlockStatus, Disposition, FoldRange, FrontierPart, MsgRef,
    OmitReason, Op, Proposal, RangePoint, RenderSlot, RenderView, Retirement, State, View, ViewItem,
};
use crate::{
    BlockId, CommitRev, Epoch, GroupId, HistoryRev, Incarnation, KernelRev, MsgId, ProposalId, Seq, StoreId, ViewId,
};

// The version this codec writes. Re-exported here because the codec and the
// container must agree: a body that decodes under one format generation must not
// be accepted under another.
pub use super::frame::{FORMAT_MAJOR, FORMAT_MINOR};

/// Why a byte string is not a canonical encoding of a state.
///
/// The variants are grouped by what a reader should do about them:
/// [`Truncated`] and [`LengthOverflow`] mean the record is incomplete,
/// [`NonCanonicalOrder`] means the writer was not this codec, and the rest mean a
/// byte is not a value this format has. All of them are refusals: no partial
/// state is ever returned.
///
/// [`Truncated`]: CodecError::Truncated
/// [`LengthOverflow`]: CodecError::LengthOverflow
/// [`NonCanonicalOrder`]: CodecError::NonCanonicalOrder
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodecError {
    /// The buffer ended before a fixed-width field did. `at` is the offset the
    /// field started at, so a caller can point at the torn region.
    Truncated { at: usize, needed: usize, remaining: usize },
    /// A declared count or length exceeds the bytes that remain. Rejected before
    /// any allocation: a length field is a claim, not an instruction.
    LengthOverflow { at: usize, declared: u32, remaining: usize },
    /// A map key or set member did not strictly increase. `at` is the index of the
    /// offending item, so a duplicate and a swap are distinguishable.
    NonCanonicalOrder { at: usize },
    /// An enum tag this format does not define.
    InvalidTag { at: usize, tag: u8 },
    /// A `bool` byte other than `0` or `1`.
    InvalidBool { at: usize, value: u8 },
    /// A `u64` value that does not fit this platform's `usize`.
    OutOfRange { at: usize, value: u64 },
    /// A string field whose bytes are not UTF-8.
    InvalidUtf8 { at: usize },
    /// Bytes left over after the value. A record whose surplus bytes are ignored
    /// could hide a field this build does not know about.
    TrailingBytes { at: usize },
    /// Accepted exclusion receipts and the required extension disagree.
    ExclusionLedgerMismatch,
}

impl std::fmt::Display for CodecError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CodecError::Truncated { at, needed, remaining } => {
                write!(f, "truncated at {}: needed {} bytes, {} remain", at, needed, remaining)
            }
            CodecError::LengthOverflow { at, declared, remaining } => {
                write!(f, "length {} at {} exceeds {} remaining bytes", declared, at, remaining)
            }
            CodecError::NonCanonicalOrder { at } => write!(f, "non-canonical collection order at item {}", at),
            CodecError::InvalidTag { at, tag } => write!(f, "invalid tag {} at byte {}", tag, at),
            CodecError::InvalidBool { at, value } => write!(f, "invalid bool {} at byte {}", value, at),
            CodecError::OutOfRange { at, value } => write!(f, "value {} at byte {} does not fit usize", value, at),
            CodecError::InvalidUtf8 { at } => write!(f, "invalid UTF-8 in string at byte {}", at),
            CodecError::TrailingBytes { at } => write!(f, "trailing bytes at byte {}", at),
            CodecError::ExclusionLedgerMismatch => write!(f, "exclusion ledger does not match accepted receipts"),
        }
    }
}

impl std::error::Error for CodecError {}

/// Encode one state. The result is the canonical form: `encode_state` of the
/// decoded value is this exact byte string.
pub fn encode_state(state: &State) -> Vec<u8> {
    encode_with(state, Format::V2)
}

/// Encode one state in the first body encoding: blocks carry no `copied` list.
///
/// Nothing in this crate writes it to a journal — new commits are always the
/// current encoding. It exists so a store written by the first payload encoding
/// can be reproduced byte for byte, which is what makes old-store recovery
/// testable rather than merely asserted.
pub fn encode_state_v1(state: &State) -> Vec<u8> {
    encode_with(state, Format::V1)
}

fn encode_with(state: &State, format: Format) -> Vec<u8> {
    let mut writer = Writer::with_format(format);
    write_state(&mut writer, state);
    writer.into_bytes()
}

/// Decode one state, or refuse. Trailing bytes are a refusal, not extra data.
///
/// This reads the current body encoding. A journal frame written before the
/// frontier fields existed carries the older body encoding and is decoded by
/// [`decode_state_v1`], which the frame classifier selects from the frame's kind
/// tag — so an existing store keeps recovering without being rewritten.
pub fn decode_state(bytes: &[u8]) -> Result<State, CodecError> {
    decode_with(bytes, Format::V2)
}

/// Decode a state body written by the first payload encoding: blocks carry no
/// `copied` list, and no block is retired by decomposition. Everything else is
/// field-for-field the same, which is why one reader serves both.
///
/// `Retirement::Invalidated` decodes too, because the retirement tag list is not
/// format-gated — but no writer ever puts one in this body: the tag did not exist when
/// this encoding was the only one, so a reader from that era would refuse it. The
/// writer's rule (`store::frame::payload_frame`) therefore keeps an invalidated or
/// frontier state in the current encoding.
pub fn decode_state_v1(bytes: &[u8]) -> Result<State, CodecError> {
    decode_with(bytes, Format::V1)
}

/// Encode one state in the interned-string body (prototype K1).
pub fn encode_state_v3(state: &State) -> Vec<u8> {
    encode_with(state, Format::V3)
}

/// Decode a body written by [`encode_state_v3`].
pub fn decode_state_v3(bytes: &[u8]) -> Result<State, CodecError> {
    decode_with(bytes, Format::V3)
}

fn decode_with(bytes: &[u8], format: Format) -> Result<State, CodecError> {
    let mut reader = Reader::with_format(bytes, format);
    let state = read_state(&mut reader)?;
    reader.finish()?;
    Ok(state)
}

/// Which body encoding a reader is looking at.
///
/// The difference is additive: a later body may end a block with fields an
/// earlier one never wrote, so the reader has to know whether the bytes it is
/// about to consume belong to this block or to the next one. Nothing else about
/// the two encodings differs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Format {
    V1,
    V2,
    /// V2's fields, with strings of at least [`INTERN_MIN`] bytes interned.
    V3,
}

/// Strings shorter than this are always written inline: a back-reference costs
/// five bytes, and short strings are ids and labels, not message bodies.
pub(crate) const INTERN_MIN: usize = 32;

impl Format {
    /// Whether blocks in this encoding may carry copied provenance.
    pub(crate) fn has_copied(self) -> bool {
        match self {
            Format::V1 => false,
            Format::V2 | Format::V3 => true,
        }
    }
}

// ---------------------------------------------------------------------------
// Buffers
// ---------------------------------------------------------------------------

/// The write side of the format. One buffer, appended in field order, and the
/// body encoding it is writing — the mirror of [`Reader::format`], so the older
/// encoding stays producible for compatibility tests and migrations.
pub(crate) struct Writer {
    buf: Vec<u8>,
    format: Format,
    /// V3 only: hash of an interned string -> its indices; index -> its bytes in `buf`.
    interned: HashMap<u64, Vec<u32>>,
    spans: Vec<(usize, usize)>,
}

impl Writer {
    /// A writer for the current encoding. Only tests build one directly — every
    /// production path names a format.
    #[cfg(test)]
    pub(crate) fn new() -> Writer {
        Writer::with_format(Format::V2)
    }

    pub(crate) fn with_format(format: Format) -> Writer {
        Writer { buf: Vec::new(), format, interned: HashMap::new(), spans: Vec::new() }
    }

    pub(crate) fn format(&self) -> Format {
        self.format
    }

    pub(crate) fn u8(&mut self, value: u8) {
        self.buf.push(value);
    }

    /// An enum discriminant. Written as one byte; the decoder rejects any value
    /// the match does not name, so a tag is never silently reinterpreted.
    pub(crate) fn tag(&mut self, value: u8) {
        self.u8(value);
    }

    pub(crate) fn boolean(&mut self, value: bool) {
        self.u8(u8::from(value));
    }

    pub(crate) fn u32(&mut self, value: u32) {
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    pub(crate) fn u64(&mut self, value: u64) {
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    pub(crate) fn u128(&mut self, value: u128) {
        self.buf.extend_from_slice(&value.to_le_bytes());
    }

    /// A collection length. The format bounds one field to [`u32::MAX`] items; a
    /// 32-bit `usize` cannot exceed that bound at all.
    ///
    /// The encoder is total. A build with assertions refuses a larger value here; a
    /// release build, where the assertion is compiled out, truncates the field to
    /// its low 32 bits instead. Such bytes do not round-trip — the declared length
    /// is no longer the length that was encoded — so the bound is a development
    /// fault, not a value the format can carry.
    pub(crate) fn count(&mut self, value: usize) {
        debug_assert!(value <= u32::MAX as usize, "a collection longer than u32::MAX has no encoding");
        self.u32(value as u32);
    }

    pub(crate) fn bytes(&mut self, value: &[u8]) {
        self.buf.extend_from_slice(value);
    }

    /// A length-prefixed UTF-8 string. The length is in bytes, not characters, so
    /// a reader can skip a string it does not need without decoding it.
    pub(crate) fn string(&mut self, value: &str) {
        let bytes = value.as_bytes();
        if self.format == Format::V3 {
            // 0: inline (length + bytes); 1: back-reference to the n-th interned string.
            if bytes.len() >= INTERN_MIN {
                let hash = intern_hash(bytes);
                if let Some(candidates) = self.interned.get(&hash) {
                    for &index in candidates {
                        let (start, len) = self.spans[index as usize];
                        if &self.buf[start..start + len] == bytes {
                            self.u8(1);
                            self.u32(index);
                            return;
                        }
                    }
                }
                self.u8(0);
                self.count(bytes.len());
                let index = self.spans.len() as u32;
                self.spans.push((self.buf.len(), bytes.len()));
                self.interned.entry(hash).or_default().push(index);
                self.bytes(bytes);
                return;
            }
            self.u8(0);
        }
        self.count(bytes.len());
        self.bytes(bytes);
    }

    pub(crate) fn into_bytes(self) -> Vec<u8> {
        self.buf
    }
}

/// The read side of the format. Every accessor is bounds-checked and reports the
/// offset it failed at.
pub(crate) struct Reader<'a> {
    buf: &'a [u8],
    at: usize,
    format: Format,
    /// V3 only: the byte ranges of the strings interned so far, in order.
    spans: Vec<(usize, usize)>,
}

impl<'a> Reader<'a> {
    /// A reader for the current encoding. Only tests build one directly — every
    /// production path names a format.
    #[cfg(test)]
    pub(crate) fn new(buf: &'a [u8]) -> Reader<'a> {
        Reader::with_format(buf, Format::V2)
    }

    pub(crate) fn with_format(buf: &'a [u8], format: Format) -> Reader<'a> {
        Reader { buf, at: 0, format, spans: Vec::new() }
    }

    /// The body encoding this reader applies, so a field an older body never
    /// wrote is read only where the format says it exists.
    pub(crate) fn format(&self) -> Format {
        self.format
    }

    pub(crate) fn remaining(&self) -> usize {
        self.buf.len() - self.at
    }

    /// The only place a slice is taken from the buffer, so the only place that can
    /// fail on a short buffer.
    pub(crate) fn take(&mut self, needed: usize) -> Result<&'a [u8], CodecError> {
        let remaining = self.remaining();
        if needed > remaining {
            return Err(CodecError::Truncated { at: self.at, needed, remaining });
        }
        let start = self.at;
        self.at += needed;
        Ok(&self.buf[start..self.at])
    }

    pub(crate) fn u8(&mut self) -> Result<u8, CodecError> {
        Ok(self.take(1)?[0])
    }

    pub(crate) fn tag(&mut self) -> Result<(usize, u8), CodecError> {
        let at = self.at;
        Ok((at, self.u8()?))
    }

    pub(crate) fn boolean(&mut self) -> Result<bool, CodecError> {
        let at = self.at;
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            value => Err(CodecError::InvalidBool { at, value }),
        }
    }

    pub(crate) fn u32(&mut self) -> Result<u32, CodecError> {
        let bytes = self.take(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    pub(crate) fn u64(&mut self) -> Result<u64, CodecError> {
        let bytes = self.take(8)?;
        let mut field = [0u8; 8];
        field.copy_from_slice(bytes);
        Ok(u64::from_le_bytes(field))
    }

    pub(crate) fn u128(&mut self) -> Result<u128, CodecError> {
        let bytes = self.take(16)?;
        let mut field = [0u8; 16];
        field.copy_from_slice(bytes);
        Ok(u128::from_le_bytes(field))
    }

    /// A declared count. Checked against the remaining bytes before it is used, so
    /// no caller can be talked into reserving more than the buffer can hold.
    pub(crate) fn count(&mut self) -> Result<usize, CodecError> {
        let at = self.at;
        let declared = self.u32()?;
        let remaining = self.remaining();
        if declared as usize > remaining {
            return Err(CodecError::LengthOverflow { at, declared, remaining });
        }
        Ok(declared as usize)
    }

    pub(crate) fn string(&mut self) -> Result<String, CodecError> {
        let at = self.at;
        if self.format == Format::V3 {
            match self.u8()? {
                0 => {
                    let length = self.count()?;
                    let start = self.at;
                    let bytes = self.take(length)?;
                    let text = std::str::from_utf8(bytes).map_err(|_| CodecError::InvalidUtf8 { at })?;
                    if length >= INTERN_MIN {
                        self.spans.push((start, length));
                    }
                    return Ok(text.to_string());
                }
                1 => {
                    let index = self.u32()?;
                    let Some(&(start, len)) = self.spans.get(index as usize) else {
                        return Err(CodecError::OutOfRange { at, value: u64::from(index) });
                    };
                    // Already validated as UTF-8 when it was first read.
                    return Ok(std::str::from_utf8(&self.buf[start..start + len]).map_err(|_| CodecError::InvalidUtf8 { at })?.to_string());
                }
                tag => return Err(CodecError::InvalidTag { at, tag }),
            }
        }
        let length = self.count()?;
        let bytes = self.take(length)?;
        match std::str::from_utf8(bytes) {
            Ok(text) => Ok(text.to_string()),
            Err(_) => Err(CodecError::InvalidUtf8 { at }),
        }
    }

    /// No byte may be left over: surplus bytes would be a field this build cannot
    /// name, and naming a format while ignoring part of it is how silent format
    /// drift starts.
    pub(crate) fn finish(&self) -> Result<(), CodecError> {
        if self.at == self.buf.len() {
            Ok(())
        } else {
            Err(CodecError::TrailingBytes { at: self.at })
        }
    }
}

// ---------------------------------------------------------------------------
// Collection plumbing
// ---------------------------------------------------------------------------

/// How one item of a collection is written, as a plain function so the collection
/// helpers stay non-generic at the call site and the codec reads by type.
pub(crate) type WriteFn<T> = fn(&mut Writer, &T);

/// How one item of a collection is read.
pub(crate) type ReadFn<T> = for<'a, 'b> fn(&'a mut Reader<'b>) -> Result<T, CodecError>;

pub(crate) fn write_list<T>(writer: &mut Writer, items: &[T], write: WriteFn<T>) {
    writer.count(items.len());
    for item in items {
        write(writer, item);
    }
}

/// The most rows any collection reserves before its first row is decoded.
///
/// A count is an untrusted claim: `Reader::count` can only refuse a claim larger
/// than the bytes behind it, and one decoded row occupies far more memory than
/// the bytes that encode it. Reserving the claim would spend the claimant's
/// number; the reservation is capped here and the vector grows as rows are
/// actually decoded, so the memory a decode spends is bounded by the bytes it
/// reads rather than by the number they promise.
const PREALLOC: usize = 1024;

pub(crate) fn read_list<T>(reader: &mut Reader<'_>, read: ReadFn<T>) -> Result<Vec<T>, CodecError> {
    let count = reader.count()?;
    let mut items = Vec::with_capacity(count.min(PREALLOC));
    for _ in 0..count {
        items.push(read(&mut *reader)?);
    }
    Ok(items)
}

/// Write a map in key order. `BTreeMap` iterates ascending, which is exactly the
/// canonical order, so the encoder never sorts or allocates a second structure.
pub(crate) fn write_map<K: Ord, V>(writer: &mut Writer, map: &BTreeMap<K, V>, key: WriteFn<K>, value: WriteFn<V>) {
    writer.count(map.len());
    for (k, v) in map {
        key(writer, k);
        value(writer, v);
    }
}

/// Read a map, refusing anything but strictly ascending keys.
///
/// Strict ascent is what makes the accepted byte string canonical: equality of
/// decoded maps is not enough, because a map with a duplicate key would decode to
/// the same value while re-encoding to fewer bytes. Refusing here means the
/// journal's "the bytes survived" and "the value is the one written" stay the
/// same claim.
pub(crate) fn read_map<K: Ord, V>(
    reader: &mut Reader<'_>,
    key: ReadFn<K>,
    value: ReadFn<V>,
) -> Result<BTreeMap<K, V>, CodecError> {
    let count = reader.count()?;
    let mut map = BTreeMap::new();
    for index in 0..count {
        let k = key(&mut *reader)?;
        // Compare against the map itself: `K` need not be `Clone`, and the last
        // key is exactly the one to beat.
        if let Some(last) = map.keys().next_back() {
            if last >= &k {
                return Err(CodecError::NonCanonicalOrder { at: index });
            }
        }
        let v = value(&mut *reader)?;
        map.insert(k, v);
    }
    Ok(map)
}

// ---------------------------------------------------------------------------
// Primitives that carry meaning
// ---------------------------------------------------------------------------

fn write_store_id(writer: &mut Writer, value: &StoreId) {
    writer.u128(value.0);
}

fn read_store_id(reader: &mut Reader<'_>) -> Result<StoreId, CodecError> {
    Ok(StoreId(reader.u128()?))
}

fn write_incarnation(writer: &mut Writer, value: &Incarnation) {
    writer.u128(value.0);
}

fn read_incarnation(reader: &mut Reader<'_>) -> Result<Incarnation, CodecError> {
    Ok(Incarnation(reader.u128()?))
}

fn write_msg_id(writer: &mut Writer, value: &MsgId) {
    writer.u64(value.0);
}

fn read_msg_id(reader: &mut Reader<'_>) -> Result<MsgId, CodecError> {
    Ok(MsgId(reader.u64()?))
}

fn write_group_id(writer: &mut Writer, value: &GroupId) {
    writer.u64(value.0);
}

fn read_group_id(reader: &mut Reader<'_>) -> Result<GroupId, CodecError> {
    Ok(GroupId(reader.u64()?))
}

fn write_block_id(writer: &mut Writer, value: &BlockId) {
    writer.u64(value.0);
}

fn read_block_id(reader: &mut Reader<'_>) -> Result<BlockId, CodecError> {
    Ok(BlockId(reader.u64()?))
}

fn write_view_id(writer: &mut Writer, value: &ViewId) {
    writer.u64(value.0);
}

fn read_view_id(reader: &mut Reader<'_>) -> Result<ViewId, CodecError> {
    Ok(ViewId(reader.u64()?))
}

fn write_proposal_id(writer: &mut Writer, value: &ProposalId) {
    writer.u64(value.0);
}

fn read_proposal_id(reader: &mut Reader<'_>) -> Result<ProposalId, CodecError> {
    Ok(ProposalId(reader.u64()?))
}

fn write_seq(writer: &mut Writer, value: &Seq) {
    writer.u64(value.0);
}

fn read_seq(reader: &mut Reader<'_>) -> Result<Seq, CodecError> {
    Ok(Seq(reader.u64()?))
}

fn write_epoch(writer: &mut Writer, value: &Epoch) {
    writer.u64(value.0);
}

fn read_epoch(reader: &mut Reader<'_>) -> Result<Epoch, CodecError> {
    Ok(Epoch(reader.u64()?))
}

fn write_history_rev(writer: &mut Writer, value: &HistoryRev) {
    writer.u64(value.0);
}

fn read_history_rev(reader: &mut Reader<'_>) -> Result<HistoryRev, CodecError> {
    Ok(HistoryRev(reader.u64()?))
}

fn write_kernel_rev(writer: &mut Writer, value: &KernelRev) {
    writer.u64(value.0);
}

fn read_kernel_rev(reader: &mut Reader<'_>) -> Result<KernelRev, CodecError> {
    Ok(KernelRev(reader.u64()?))
}

fn write_commit_rev(writer: &mut Writer, value: &CommitRev) {
    writer.u64(value.0);
}

fn read_commit_rev(reader: &mut Reader<'_>) -> Result<CommitRev, CodecError> {
    Ok(CommitRev(reader.u64()?))
}

fn write_option<T>(writer: &mut Writer, value: &Option<T>, write: WriteFn<T>) {
    match value {
        None => writer.tag(0),
        Some(inner) => {
            writer.tag(1);
            write(writer, inner);
        }
    }
}

fn read_option<T>(reader: &mut Reader<'_>, read: ReadFn<T>) -> Result<Option<T>, CodecError> {
    let (at, tag) = reader.tag()?;
    match tag {
        0 => Ok(None),
        1 => Ok(Some(read(&mut *reader)?)),
        other => Err(CodecError::InvalidTag { at, tag: other }),
    }
}

/// `Disposition::cover` is an *index into this proposal's block-producing ops*, not
/// an id: it is defined relative to the proposal that carries it and has no meaning
/// outside it. It is written as a `u64` so the width is fixed even on a 32-bit
/// target.
fn write_cover(writer: &mut Writer, value: &Option<usize>) {
    match value {
        None => writer.tag(0),
        Some(index) => {
            writer.tag(1);
            writer.u64(*index as u64);
        }
    }
}

fn read_cover(reader: &mut Reader<'_>) -> Result<Option<usize>, CodecError> {
    let (at, tag) = reader.tag()?;
    match tag {
        0 => Ok(None),
        1 => {
            let value = reader.u64()?;
            match usize::try_from(value) {
                Ok(index) => Ok(Some(index)),
                Err(_) => Err(CodecError::OutOfRange { at, value }),
            }
        }
        other => Err(CodecError::InvalidTag { at, tag: other }),
    }
}

// ---------------------------------------------------------------------------
// History and views
// ---------------------------------------------------------------------------

fn write_message(writer: &mut Writer, value: &Message) {
    write_msg_id(writer, &value.id);
    write_seq(writer, &value.seq);
    writer.string(&value.content);
    write_option(writer, &value.group, write_group_id);
}

fn read_message(reader: &mut Reader<'_>) -> Result<Message, CodecError> {
    Ok(Message {
        id: read_msg_id(reader)?,
        seq: read_seq(reader)?,
        content: reader.string()?,
        group: read_option(reader, read_group_id)?,
    })
}

fn write_view_item(writer: &mut Writer, value: &ViewItem) {
    write_msg_id(writer, &value.id);
    write_seq(writer, &value.seq);
    writer.string(&value.content);
    write_option(writer, &value.group, write_group_id);
}

fn read_view_item(reader: &mut Reader<'_>) -> Result<ViewItem, CodecError> {
    Ok(ViewItem {
        id: read_msg_id(reader)?,
        seq: read_seq(reader)?,
        content: reader.string()?,
        group: read_option(reader, read_group_id)?,
    })
}

fn write_view(writer: &mut Writer, value: &View) {
    write_view_id(writer, &value.id);
    write_store_id(writer, &value.store);
    write_incarnation(writer, &value.incarnation);
    write_epoch(writer, &value.epoch);
    write_history_rev(writer, &value.history_rev);
    write_list(writer, &value.items, write_view_item);
}

fn read_view(reader: &mut Reader<'_>) -> Result<View, CodecError> {
    Ok(View {
        id: read_view_id(reader)?,
        store: read_store_id(reader)?,
        incarnation: read_incarnation(reader)?,
        epoch: read_epoch(reader)?,
        history_rev: read_history_rev(reader)?,
        items: read_list(reader, read_view_item)?,
    })
}

fn write_msg_ref(writer: &mut Writer, value: &MsgRef) {
    write_store_id(writer, &value.store);
    write_incarnation(writer, &value.incarnation);
    write_epoch(writer, &value.epoch);
    write_view_id(writer, &value.view);
    write_msg_id(writer, &value.id);
    write_seq(writer, &value.seq);
    writer.string(&value.content);
}

fn read_msg_ref(reader: &mut Reader<'_>) -> Result<MsgRef, CodecError> {
    Ok(MsgRef {
        store: read_store_id(reader)?,
        incarnation: read_incarnation(reader)?,
        epoch: read_epoch(reader)?,
        view: read_view_id(reader)?,
        id: read_msg_id(reader)?,
        seq: read_seq(reader)?,
        content: reader.string()?,
    })
}

fn write_block_ref(writer: &mut Writer, value: &BlockRef) {
    write_store_id(writer, &value.store);
    write_incarnation(writer, &value.incarnation);
    write_epoch(writer, &value.epoch);
    write_block_id(writer, &value.block);
    write_seq(writer, &value.anchor);
    writer.u32(value.summary_version);
}

fn read_block_ref(reader: &mut Reader<'_>) -> Result<BlockRef, CodecError> {
    Ok(BlockRef {
        store: read_store_id(reader)?,
        incarnation: read_incarnation(reader)?,
        epoch: read_epoch(reader)?,
        block: read_block_id(reader)?,
        anchor: read_seq(reader)?,
        summary_version: reader.u32()?,
    })
}

fn write_range_point(writer: &mut Writer, value: &RangePoint) {
    match value {
        RangePoint::Msg(reference) => {
            writer.tag(0);
            write_msg_ref(writer, reference);
        }
        RangePoint::Block(reference) => {
            writer.tag(1);
            write_block_ref(writer, reference);
        }
    }
}

fn read_range_point(reader: &mut Reader<'_>) -> Result<RangePoint, CodecError> {
    let (at, tag) = reader.tag()?;
    match tag {
        0 => Ok(RangePoint::Msg(read_msg_ref(reader)?)),
        1 => Ok(RangePoint::Block(read_block_ref(reader)?)),
        other => Err(CodecError::InvalidTag { at, tag: other }),
    }
}

fn write_fold_range(writer: &mut Writer, value: &FoldRange) {
    write_range_point(writer, &value.start);
    write_range_point(writer, &value.end);
}

fn read_fold_range(reader: &mut Reader<'_>) -> Result<FoldRange, CodecError> {
    Ok(FoldRange { start: read_range_point(reader)?, end: read_range_point(reader)? })
}

fn write_render_slot(writer: &mut Writer, value: &RenderSlot) {
    match value {
        RenderSlot::Message { msg } => {
            writer.tag(0);
            write_msg_ref(writer, msg);
        }
        RenderSlot::Summary { block, summary, covers } => {
            writer.tag(1);
            write_block_ref(writer, block);
            writer.string(summary);
            write_list(writer, covers, write_msg_id);
        }
    }
}

fn read_render_slot(reader: &mut Reader<'_>) -> Result<RenderSlot, CodecError> {
    let (at, tag) = reader.tag()?;
    match tag {
        0 => Ok(RenderSlot::Message { msg: read_msg_ref(reader)? }),
        1 => Ok(RenderSlot::Summary {
            block: read_block_ref(reader)?,
            summary: reader.string()?,
            covers: read_list(reader, read_msg_id)?,
        }),
        other => Err(CodecError::InvalidTag { at, tag: other }),
    }
}

fn write_render_view(writer: &mut Writer, value: &RenderView) {
    write_view_id(writer, &value.id);
    write_store_id(writer, &value.store);
    write_incarnation(writer, &value.incarnation);
    write_epoch(writer, &value.epoch);
    write_history_rev(writer, &value.history_rev);
    write_list(writer, &value.slots, write_render_slot);
}

fn read_render_view(reader: &mut Reader<'_>) -> Result<RenderView, CodecError> {
    Ok(RenderView {
        id: read_view_id(reader)?,
        store: read_store_id(reader)?,
        incarnation: read_incarnation(reader)?,
        epoch: read_epoch(reader)?,
        history_rev: read_history_rev(reader)?,
        slots: read_list(reader, read_render_slot)?,
    })
}

// ---------------------------------------------------------------------------
// Blocks
// ---------------------------------------------------------------------------

fn write_retirement(writer: &mut Writer, value: &Retirement) {
    match value {
        Retirement::Unfolded => writer.tag(0),
        Retirement::Consumed(by) => {
            writer.tag(1);
            write_block_id(writer, by);
        }
        Retirement::Decomposed { into } => {
            writer.tag(2);
            write_list(writer, into, write_block_id);
        }
        Retirement::Invalidated => writer.tag(3),
    }
}

fn read_retirement(reader: &mut Reader<'_>) -> Result<Retirement, CodecError> {
    let (at, tag) = reader.tag()?;
    match tag {
        0 => Ok(Retirement::Unfolded),
        1 => Ok(Retirement::Consumed(read_block_id(reader)?)),
        2 => Ok(Retirement::Decomposed { into: read_list(reader, read_block_id)? }),
        3 => Ok(Retirement::Invalidated),
        other => Err(CodecError::InvalidTag { at, tag: other }),
    }
}

fn write_block_status(writer: &mut Writer, value: &BlockStatus) {
    match value {
        BlockStatus::Active => writer.tag(0),
        BlockStatus::Retired(retirement) => {
            writer.tag(1);
            write_retirement(writer, retirement);
        }
    }
}

fn read_block_status(reader: &mut Reader<'_>) -> Result<BlockStatus, CodecError> {
    let (at, tag) = reader.tag()?;
    match tag {
        0 => Ok(BlockStatus::Active),
        1 => Ok(BlockStatus::Retired(read_retirement(reader)?)),
        other => Err(CodecError::InvalidTag { at, tag: other }),
    }
}

fn write_block(writer: &mut Writer, value: &Block) {
    write_block_id(writer, &value.id);
    write_epoch(writer, &value.epoch);
    writer.u8(value.tier);
    writer.string(&value.summary);
    write_list(writer, &value.sources, write_view_item);
    write_list(writer, &value.children, write_block_id);
    write_block_status(writer, &value.status);
    writer.boolean(value.restored);
    writer.u32(value.refolds);
    if writer.format().has_copied() {
        write_list(writer, &value.copied, write_block_id);
    }
}

fn read_block(reader: &mut Reader<'_>) -> Result<Block, CodecError> {
    let id = read_block_id(reader)?;
    let epoch = read_epoch(reader)?;
    let tier = reader.u8()?;
    let summary = reader.string()?;
    let sources = read_list(reader, read_view_item)?;
    let children = read_list(reader, read_block_id)?;
    let status = read_block_status(reader)?;
    let restored = reader.boolean()?;
    let refolds = reader.u32()?;
    // A body written before frontier decomposition ended the block here, so the
    // list is read only where the encoding says it was written.
    let copied = if reader.format().has_copied() { read_list(reader, read_block_id)? } else { Vec::new() };
    Ok(Block { id, epoch, tier, summary, sources, children, copied, status, restored, refolds })
}

// ---------------------------------------------------------------------------
// Proposals and dispositions
// ---------------------------------------------------------------------------

fn write_omit_reason(writer: &mut Writer, value: &OmitReason) {
    match value {
        OmitReason::PolicyBudget => writer.tag(0),
        OmitReason::Unspecified => writer.tag(1),
    }
}

fn read_omit_reason(reader: &mut Reader<'_>) -> Result<OmitReason, CodecError> {
    let (at, tag) = reader.tag()?;
    match tag {
        0 => Ok(OmitReason::PolicyBudget),
        1 => Ok(OmitReason::Unspecified),
        other => Err(CodecError::InvalidTag { at, tag: other }),
    }
}

fn write_disposition(writer: &mut Writer, value: &Disposition) {
    write_msg_id(writer, &value.msg);
    writer.boolean(value.retain);
    write_cover(writer, &value.cover);
    write_option(writer, &value.omit, write_omit_reason);
    writer.boolean(value.carry);
}

fn read_disposition(reader: &mut Reader<'_>) -> Result<Disposition, CodecError> {
    Ok(Disposition {
        msg: read_msg_id(reader)?,
        retain: reader.boolean()?,
        cover: read_cover(reader)?,
        omit: read_option(reader, read_omit_reason)?,
        carry: reader.boolean()?,
    })
}

fn write_op(writer: &mut Writer, value: &Op) {
    match value {
        Op::Fold { sources, children, summary, tier } => {
            writer.tag(0);
            write_list(writer, sources, write_msg_ref);
            write_list(writer, children, write_block_id);
            writer.string(summary);
            writer.u8(*tier);
        }
        Op::FoldRange { range, children, summary, tier } => {
            writer.tag(1);
            write_fold_range(writer, range);
            write_list(writer, children, write_block_id);
            writer.string(summary);
            writer.u8(*tier);
        }
        Op::Restore { block } => {
            writer.tag(2);
            write_block_ref(writer, block);
        }
        Op::Unfold { block } => {
            writer.tag(3);
            write_block_ref(writer, block);
        }
        Op::Refold { block, summary, tier } => {
            writer.tag(4);
            write_block_ref(writer, block);
            writer.string(summary);
            write_option(writer, tier, write_tier);
        }
        Op::Exclude { message } => {
            writer.tag(5);
            write_msg_ref(writer, message);
        }
        Op::Decompose { block, parts } => {
            writer.tag(6);
            write_block_ref(writer, block);
            write_list(writer, parts, write_frontier_part);
        }
    }
}

fn write_frontier_part(writer: &mut Writer, value: &FrontierPart) {
    write_list(writer, &value.sources, write_msg_ref);
    write_list(writer, &value.children, write_block_id);
    write_option(writer, &value.copy_of, write_block_id);
    writer.string(&value.summary);
    writer.u8(value.tier);
}

fn read_frontier_part(reader: &mut Reader<'_>) -> Result<FrontierPart, CodecError> {
    Ok(FrontierPart {
        sources: read_list(reader, read_msg_ref)?,
        children: read_list(reader, read_block_id)?,
        copy_of: read_option(reader, read_block_id)?,
        summary: reader.string()?,
        tier: reader.u8()?,
    })
}

/// `Op::Refold`'s tier is optional because keeping the current tier and setting a
/// new one are different instructions: `None` means "unchanged", not "default".
fn write_tier(writer: &mut Writer, value: &u8) {
    writer.u8(*value);
}

fn read_tier(reader: &mut Reader<'_>) -> Result<u8, CodecError> {
    reader.u8()
}

fn read_op(reader: &mut Reader<'_>) -> Result<Op, CodecError> {
    let (at, tag) = reader.tag()?;
    match tag {
        0 => {
            let sources = read_list(reader, read_msg_ref)?;
            let children = read_list(reader, read_block_id)?;
            let summary = reader.string()?;
            let tier = reader.u8()?;
            Ok(Op::Fold { sources, children, summary, tier })
        }
        1 => {
            let range = read_fold_range(reader)?;
            let children = read_list(reader, read_block_id)?;
            let summary = reader.string()?;
            let tier = reader.u8()?;
            Ok(Op::FoldRange { range, children, summary, tier })
        }
        2 => Ok(Op::Restore { block: read_block_ref(reader)? }),
        3 => Ok(Op::Unfold { block: read_block_ref(reader)? }),
        4 => {
            let block = read_block_ref(reader)?;
            let summary = reader.string()?;
            let tier = read_option(reader, read_tier)?;
            Ok(Op::Refold { block, summary, tier })
        }
        5 => Ok(Op::Exclude { message: read_msg_ref(reader)? }),
        6 => {
            let block = read_block_ref(reader)?;
            let parts = read_list(reader, read_frontier_part)?;
            Ok(Op::Decompose { block, parts })
        }
        other => Err(CodecError::InvalidTag { at, tag: other }),
    }
}

fn write_proposal(writer: &mut Writer, value: &Proposal) {
    write_proposal_id(writer, &value.id);
    write_epoch(writer, &value.epoch);
    write_history_rev(writer, &value.history_rev);
    write_kernel_rev(writer, &value.kernel_rev);
    write_view_id(writer, &value.base_view);
    write_list(writer, &value.ops, write_op);
    write_list(writer, &value.dispositions, write_disposition);
}

fn read_proposal(reader: &mut Reader<'_>) -> Result<Proposal, CodecError> {
    Ok(Proposal {
        id: read_proposal_id(reader)?,
        epoch: read_epoch(reader)?,
        history_rev: read_history_rev(reader)?,
        kernel_rev: read_kernel_rev(reader)?,
        base_view: read_view_id(reader)?,
        ops: read_list(reader, read_op)?,
        dispositions: read_list(reader, read_disposition)?,
    })
}

fn write_applied(writer: &mut Writer, value: &Applied) {
    write_commit_rev(writer, &value.commit_rev);
    write_proposal(writer, &value.proposal);
}

fn read_applied(reader: &mut Reader<'_>) -> Result<Applied, CodecError> {
    Ok(Applied { commit_rev: read_commit_rev(reader)?, proposal: read_proposal(reader)? })
}

fn write_accounted(writer: &mut Writer, value: &Accounted) {
    writer.boolean(value.retain);
    write_option(writer, &value.cover, write_block_id);
    write_option(writer, &value.omit, write_omit_reason);
}

fn read_accounted(reader: &mut Reader<'_>) -> Result<Accounted, CodecError> {
    Ok(Accounted {
        retain: reader.boolean()?,
        cover: read_option(reader, read_block_id)?,
        omit: read_option(reader, read_omit_reason)?,
    })
}

fn write_binding(writer: &mut Writer, value: &Binding) {
    write_epoch(writer, &value.epoch);
    write_history_rev(writer, &value.history_rev);
    write_list(writer, &value.items, write_message);
}

fn read_binding(reader: &mut Reader<'_>) -> Result<Binding, CodecError> {
    Ok(Binding {
        epoch: read_epoch(reader)?,
        history_rev: read_history_rev(reader)?,
        // Recorded at the end of the state, see `write_state`.
        next_id: None,
        items: read_list(reader, read_message)?,
    })
}

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

fn write_state(writer: &mut Writer, state: &State) {
    write_store_id(writer, &state.store);
    write_incarnation(writer, &state.incarnation);
    write_incarnation_set(writer, &state.spent);
    write_epoch(writer, &state.epoch);
    write_history_rev(writer, &state.history_rev);
    write_kernel_rev(writer, &state.kernel_rev);
    write_commit_rev(writer, &state.commit_rev);
    writer.u64(state.next_block);
    writer.u64(state.next_view);
    write_binding(writer, &state.binding);
    write_map(writer, &state.blocks, write_block_id, write_block);
    write_map(writer, &state.views, write_view_id, write_view);
    write_map(writer, &state.rendered, write_view_id, write_render_view);
    write_map(writer, &state.applied, write_proposal_id, write_applied);
    write_map(writer, &state.accounting, write_msg_id, write_accounted);
    // Preserve the exact legacy encoding when no exclusion has ever been made.
    // An old decoder refuses the extension rather than ignoring it.
    if !state.excluded.is_empty() {
        writer.tag(0xe1);
        writer.count(state.excluded.len());
        for id in &state.excluded {
            write_msg_id(writer, id);
        }
    }
    // The next identity follows as its own tagged field, in every body encoding. A record written
    // before it was kept ends here, and an old decoder refuses the field rather than ignoring it.
    if let Some(next) = &state.binding.next_id {
        writer.tag(NEXT_IDENTITY);
        write_msg_id(writer, next);
    }
}

/// Marks the binding's next identity at the end of a state.
const NEXT_IDENTITY: u8 = 0xe2;

fn read_state(reader: &mut Reader<'_>) -> Result<State, CodecError> {
    let store = read_store_id(reader)?;
    let incarnation = read_incarnation(reader)?;
    let spent = read_incarnation_set(reader)?;
    let epoch = read_epoch(reader)?;
    let history_rev = read_history_rev(reader)?;
    let kernel_rev = read_kernel_rev(reader)?;
    let commit_rev = read_commit_rev(reader)?;
    let next_block = reader.u64()?;
    let next_view = reader.u64()?;
    let mut binding = read_binding(reader)?;
    let blocks = read_map(reader, read_block_id, read_block)?;
    let views = read_map(reader, read_view_id, read_view)?;
    let rendered = read_map(reader, read_view_id, read_render_view)?;
    let applied = read_map(reader, read_proposal_id, read_applied)?;
    let accounting = read_map(reader, read_msg_id, read_accounted)?;
    let mut excluded = BTreeSet::new();
    let mut field = next_field(reader)?;
    if let Some((at, 0xe1)) = field {
        let count = reader.count()?;
        if count == 0 {
            return Err(CodecError::NonCanonicalOrder { at });
        }
        let mut previous = None;
        for index in 0..count {
            let id = read_msg_id(reader)?;
            if previous.is_some_and(|last| last >= id) {
                return Err(CodecError::NonCanonicalOrder { at: index });
            }
            excluded.insert(id);
            previous = Some(id);
        }
        field = next_field(reader)?;
    }
    if let Some((_, NEXT_IDENTITY)) = field {
        binding.next_id = Some(read_msg_id(reader)?);
        field = next_field(reader)?;
    }
    if let Some((at, _)) = field {
        return Err(CodecError::TrailingBytes { at });
    }
    let declared: BTreeSet<_> = applied.values().flat_map(|entry: &Applied| &entry.proposal.ops).filter_map(|op| {
        match op {
            Op::Exclude { message } => Some(message.id),
            _ => None,
        }
    }).collect();
    if declared != excluded {
        return Err(CodecError::ExclusionLedgerMismatch);
    }
    Ok(State {
        store,
        incarnation,
        spent,
        epoch,
        history_rev,
        kernel_rev,
        commit_rev,
        next_block,
        next_view,
        binding,
        blocks,
        views,
        rendered,
        applied,
        accounting,
        excluded,
    })
}

/// The tag of the field that follows, if any does.
fn next_field(reader: &mut Reader<'_>) -> Result<Option<(usize, u8)>, CodecError> {
    if reader.remaining() == 0 {
        return Ok(None);
    }
    reader.tag().map(Some)
}

/// The spent ledger is a set, so it is written as a list in ascending order and
/// read back with the same strictness as a map key: a set that could hold a
/// duplicate would encode two different byte strings for one value.
fn write_incarnation_set(writer: &mut Writer, value: &BTreeSet<Incarnation>) {
    writer.count(value.len());
    for incarnation in value {
        write_incarnation(writer, incarnation);
    }
}

fn read_incarnation_set(reader: &mut Reader<'_>) -> Result<BTreeSet<Incarnation>, CodecError> {
    let count = reader.count()?;
    let mut set = BTreeSet::new();
    let mut previous: Option<Incarnation> = None;
    for index in 0..count {
        let incarnation = read_incarnation(reader)?;
        if let Some(last) = previous {
            if last >= incarnation {
                return Err(CodecError::NonCanonicalOrder { at: index });
            }
        }
        set.insert(incarnation);
        previous = Some(incarnation);
    }
    Ok(set)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::History;
    use crate::kernel::Kernel;

    fn bootstrap_state() -> State {
        let mut history = History::new();
        history.append("first");
        history.append("second");
        Kernel::with_identity(StoreId::new(7), Incarnation::new(3), &history).state().clone()
    }

    #[test]
    fn a_state_round_trips_to_the_same_bytes() {
        // Discriminates: the encoder and decoder agree field for field, in order,
        // including the empty collections and the spent ledger. If any field were
        // read out of order, the values would still parse but the re-encoding
        // would differ.
        let state = bootstrap_state();
        let bytes = encode_state(&state);
        let decoded = decode_state(&bytes).expect("canonical bytes decode");
        assert_eq!(decoded, state);
        assert_eq!(encode_state(&decoded), bytes, "every accepted encoding re-encodes to itself");
    }

    #[test]
    fn an_empty_buffer_is_truncated_and_never_panics() {
        // Discriminates: the decoder is total on short input. A slice panic here
        // would be a crash on a damaged journal, which is the one input the whole
        // module exists to survive.
        assert!(matches!(decode_state(&[]), Err(CodecError::Truncated { .. })));
        let state = bootstrap_state();
        let bytes = encode_state(&state);
        for cut in 0..bytes.len() {
            let got = decode_state(&bytes[..cut]);
            // Without its last field, the next identity, the body is one from before that field was
            // kept. It reads as such: the identity is unknown, not made up.
            if cut == bytes.len() - 9 {
                let mut older = state.clone();
                older.binding.next_id = None;
                assert_eq!(got, Ok(older));
                continue;
            }
            // Not `Truncated` for every cut: a cut that lands right after a length
            // prefix leaves a count with no bytes behind it, and no bytes is not
            // enough for even one item, so the decoder answers `LengthOverflow`
            // before allocating. The guarantee that matters is that a prefix is
            // never a value and never a panic.
            assert!(got.is_err(), "a {} byte prefix must be refused, not decoded: {:?}", cut, got);
        }
    }

    #[test]
    fn trailing_bytes_are_refused() {
        let mut bytes = encode_state(&bootstrap_state());
        bytes.push(0);
        assert_eq!(decode_state(&bytes), Err(CodecError::TrailingBytes { at: bytes.len() - 1 }));
    }

    #[test]
    fn exclusion_extension_rejects_noncanonical_and_unmatched_ledgers() {
        let mut state = bootstrap_state();
        state.binding.next_id = None;
        let base = encode_state(&state);
        let extension = |ids: &[MsgId]| {
            let mut writer = Writer::new();
            writer.tag(0xe1);
            writer.count(ids.len());
            for id in ids {
                write_msg_id(&mut writer, id);
            }
            let mut bytes = base.clone();
            bytes.extend(writer.into_bytes());
            bytes
        };
        assert!(matches!(decode_state(&extension(&[])), Err(CodecError::NonCanonicalOrder { .. })));
        for ids in [[MsgId(2), MsgId(1)], [MsgId(1), MsgId(1)]] {
            assert!(matches!(decode_state(&extension(&ids)), Err(CodecError::NonCanonicalOrder { .. })));
        }
        assert_eq!(decode_state(&extension(&[MsgId(1)])), Err(CodecError::ExclusionLedgerMismatch));
        // The next identity is the last field, and it is there once.
        let next = [&[NEXT_IDENTITY][..], &3u64.to_le_bytes()].concat();
        assert!(decode_state(&[&base[..], &next].concat()).is_ok());
        let twice = [&base[..], &next, &next].concat();
        assert_eq!(decode_state(&twice), Err(CodecError::TrailingBytes { at: base.len() + next.len() }));
    }

    #[test]
    fn a_declared_length_beyond_the_buffer_is_refused_before_allocating() {
        // Discriminates: the length field is a claim. Here a one-item list claims
        // `u32::MAX` items; the decoder must reject it from the buffer length, not
        // try to reserve and then fail.
        let mut writer = Writer::new();
        writer.count(1);
        writer.u64(0);
        let mut bytes = writer.into_bytes();
        bytes[..4].copy_from_slice(&u32::MAX.to_le_bytes());
        let mut reader = Reader::new(&bytes);
        assert_eq!(
            read_list(&mut reader, read_msg_id),
            Err(CodecError::LengthOverflow { at: 0, declared: u32::MAX, remaining: bytes.len() - 4 })
        );
    }

    #[test]
    fn out_of_order_map_keys_are_not_canonical() {
        // Discriminates: two different byte strings must not decode to the same
        // map. Writing the keys descending is the encoder's order reversed.
        let mut writer = Writer::new();
        writer.count(2);
        write_msg_id(&mut writer, &MsgId(2));
        writer.boolean(true);
        writer.tag(0);
        writer.tag(0);
        write_msg_id(&mut writer, &MsgId(1));
        writer.boolean(true);
        writer.tag(0);
        writer.tag(0);
        let bytes = writer.into_bytes();
        let mut reader = Reader::new(&bytes);
        assert_eq!(read_map(&mut reader, read_msg_id, read_accounted), Err(CodecError::NonCanonicalOrder { at: 1 }));
    }

    #[test]
    fn duplicate_map_keys_are_not_canonical() {
        let mut writer = Writer::new();
        writer.count(2);
        for _ in 0..2 {
            write_msg_id(&mut writer, &MsgId(4));
            writer.boolean(false);
            writer.tag(0);
            writer.tag(0);
        }
        let bytes = writer.into_bytes();
        let mut reader = Reader::new(&bytes);
        assert_eq!(read_map(&mut reader, read_msg_id, read_accounted), Err(CodecError::NonCanonicalOrder { at: 1 }));
    }

    #[test]
    fn a_two_is_not_a_bool_and_255_is_not_a_tag() {
        // Discriminates: `bool` and enum tags are validated, not coerced. A tagged
        // byte that happened to be non-zero would otherwise become `true`, and an
        // unknown op tag would silently mean nothing.
        let mut reader = Reader::new(&[2]);
        assert_eq!(reader.boolean(), Err(CodecError::InvalidBool { at: 0, value: 2 }));
        let mut reader = Reader::new(&[9]);
        assert_eq!(read_op(&mut reader), Err(CodecError::InvalidTag { at: 0, tag: 9 }));
    }

    #[test]
    fn the_spent_ledger_must_ascend() {
        let mut writer = Writer::new();
        writer.count(2);
        write_incarnation(&mut writer, &Incarnation::new(2));
        write_incarnation(&mut writer, &Incarnation::new(2));
        let bytes = writer.into_bytes();
        let mut reader = Reader::new(&bytes);
        assert_eq!(read_incarnation_set(&mut reader), Err(CodecError::NonCanonicalOrder { at: 1 }));
    }

    #[test]
    fn a_count_cannot_reserve_an_item_slot_per_claimed_row() {
        // Discriminates: a declared count is bounded only by the bytes left in the
        // body, while one decoded row costs far more memory than the bytes that
        // encode it. Reserving the claim up front spends the claimant's number
        // instead of the data's, so a body that decodes a handful of rows can
        // still make the decoder ask for one slot per row it merely promised. The
        // reservation must be capped and the rows discovered as they decode.
        let claimed: usize = 1_000_000;
        let mut body = Vec::with_capacity(4 + claimed);
        body.extend_from_slice(&(claimed as u32).to_le_bytes());
        // The filler makes the first row refuse itself (its text length cannot be
        // satisfied), so the only difference between the two behaviours is the
        // reservation made from the claim alone.
        body.resize(4 + claimed, 0xffu8);
        let mut reader = Reader::new(&body);
        let (result, peak) = super::allocation::peak_of(|| read_list(&mut reader, read_message));
        assert!(result.is_err(), "a body with no rows behind its count cannot decode");
        assert!(
            peak < 1 << 20,
            "decoding a {claimed} row claim reserved {peak} bytes before its rows were read"
        );
    }

    #[test]
    fn a_count_beyond_u32_is_refused_where_the_assertion_exists_and_truncates_where_it_does_not() {
        // Discriminates: the choice recorded on `Writer::count` is that the encoder
        // stays total. A build with assertions must refuse a length the format
        // cannot hold, and a release build — where `debug_assert!` is compiled out —
        // truncates the field instead of failing. Neither branch carries the value
        // handed in, which is what makes the bound a development fault rather than
        // an encoding of a shorter collection.
        //
        // Targets: this covers a `usize` wider than 32 bits. Where `usize` is 32
        // bits no length can exceed `u32::MAX`, so the over-bound value this test
        // needs does not exist — the test says so instead of passing quietly, since
        // a pass on such a target would read as evidence it never produced. The
        // value is bound at runtime and not in a `const`: `u32::MAX as usize + 1`
        // is a const-eval overflow on a 32-bit target and would stop this binary
        // compiling at all.
        if usize::BITS <= 32 {
            println!(
                "skipping: a 32-bit usize has no value above u32::MAX, so there is no over-bound count to hand the writer"
            );
            return;
        }
        let over = u32::MAX as usize + 1;
        let outcome = std::panic::catch_unwind(|| {
            let mut writer = Writer::new();
            writer.count(over);
            writer.into_bytes()
        });
        if cfg!(debug_assertions) {
            let payload = outcome.expect_err("a debug build must refuse a count the format cannot hold");
            let text = payload
                .downcast_ref::<&str>()
                .map(|message| (*message).to_string())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_default();
            assert!(
                text.contains("a collection longer than u32::MAX has no encoding"),
                "the assertion should name the encoding bound, got: {text:?}"
            );
        } else {
            assert_eq!(
                outcome.expect("a release build does not panic on an over-long count"),
                vec![0u8; 4],
                "a release build truncates the field to its low 32 bits"
            );
        }
    }
}

/// A thread-local allocation counter, so a test can say what a decode spent before
/// it failed.
///
/// `tests/tail_memory.rs` measures the same thing across a whole process. A unit
/// test cannot: the library test binary runs its tests on parallel threads, and a
/// process-wide peak would be polluted by its neighbours. These counters are
/// thread-local, so an allocation made by another test's thread stays invisible.
#[cfg(test)]
mod allocation {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;

    thread_local! {
        static LIVE: Cell<usize> = const { Cell::new(0) };
        static PEAK: Cell<usize> = const { Cell::new(0) };
    }

    pub(super) struct Counting;

    // SAFETY: every method forwards to `System`, so the allocator contract is
    // exactly `System`'s.
    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            // SAFETY: the caller upholds `GlobalAlloc::alloc`.
            let pointer = unsafe { System.alloc(layout) };
            if !pointer.is_null() {
                add(layout.size());
            }
            pointer
        }

        unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
            // SAFETY: the caller upholds `GlobalAlloc::dealloc`.
            unsafe { System.dealloc(pointer, layout) };
            release(layout.size());
        }
    }

    #[global_allocator]
    static ALLOCATOR: Counting = Counting;

    fn add(bytes: usize) {
        // `try_with` fails once a thread's storage is destroyed, which only happens
        // after the test that owns the counters has finished.
        let _ = LIVE.try_with(|live| {
            let now = live.get().saturating_add(bytes);
            live.set(now);
            let _ = PEAK.try_with(|peak| {
                if now > peak.get() {
                    peak.set(now);
                }
            });
        });
    }

    fn release(bytes: usize) {
        let _ = LIVE.try_with(|live| live.set(live.get().saturating_sub(bytes)));
    }

    /// Run `body` and report the most bytes this thread held live at once above
    /// what it already held when the call started.
    pub(super) fn peak_of<T>(body: impl FnOnce() -> T) -> (T, usize) {
        let start = LIVE.with(Cell::get);
        PEAK.with(|peak| peak.set(start));
        let value = body();
        (value, PEAK.with(Cell::get).saturating_sub(start))
    }
}

/// A chunked FNV-style mix: the 64-bit offset basis, then per eight-byte
/// little-endian word an XOR followed by a wrapping multiply by the FNV prime,
/// with the byte length XORed in at the end. Deterministic across processes,
/// which the canonical form needs.
fn intern_hash(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for chunk in bytes.chunks(8) {
        let mut word = [0u8; 8];
        word[..chunk.len()].copy_from_slice(chunk);
        hash ^= u64::from_le_bytes(word);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash ^ bytes.len() as u64
}

#[cfg(test)]
mod v3_tests {
    use super::*;
    use crate::history::History;
    use crate::kernel::Kernel;

    fn sample() -> State {
        let mut history = History::new();
        for n in 0..40 {
            history.append(format!("m{n}\u{1f}{}", "payload ".repeat(20 + n)));
        }
        let mut kernel = Kernel::new(&history);
        kernel.issue_view(&history).expect("view");
        kernel.issue_view(&history).expect("second view");
        kernel.state().clone()
    }

    #[test]
    fn v3_round_trips_and_is_canonical() {
        let state = sample();
        let bytes = encode_state_v3(&state);
        let decoded = decode_state_v3(&bytes).expect("decodes");
        assert_eq!(decoded, state);
        assert_eq!(encode_state_v3(&decoded), bytes, "decode then encode is the same bytes");
        assert!(bytes.len() * 2 < encode_state(&state).len(), "two views of the same rows are stored once: {} vs {}", bytes.len(), encode_state(&state).len());
    }

    #[test]
    fn v3_refuses_a_reference_to_nothing() {
        let mut writer = Writer::with_format(Format::V3);
        writer.u8(1);
        writer.u32(7);
        let bytes = writer.into_bytes();
        let mut reader = Reader::with_format(&bytes, Format::V3);
        assert!(matches!(reader.string(), Err(CodecError::OutOfRange { .. })));
    }
}

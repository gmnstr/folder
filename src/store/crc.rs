//! CRC-32/IEEE — the only integrity primitive this crate uses.
//!
//! A journal has to answer one question before it may interpret any byte: was
//! this region written completely and in this order? Length fields cannot answer
//! it, because a torn write can leave a plausible length behind. A checksum can,
//! cheaply, and that is why every record here carries one over every preceding
//! byte of that record.
//!
//! The parameters are pinned so that the format is reproducible: reflected
//! polynomial `0xEDB88320`, initial value all ones, final xor all ones — the
//! variant everyone calls CRC-32 and every implementation agrees on. `std` only:
//! the crate has no dependencies and does not gain one for a checksum.
//!
//! The table is built at compile time. A bit-at-a-time loop would be simpler, but
//! a recovery pass runs the checksum over every frame in the file, and the table
//! costs 1 KiB and no runtime work.

/// Reflected CRC-32/IEEE polynomial.
const POLY: u32 = 0xEDB8_8320;

/// Byte-at-a-time lookup table, computed by the compiler.
const TABLE: [u32; 256] = make_table();

const fn make_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut index = 0usize;
    while index < 256 {
        let mut crc = index as u32;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 1 == 1 { (crc >> 1) ^ POLY } else { crc >> 1 };
            bit += 1;
        }
        table[index] = crc;
        index += 1;
    }
    table
}

/// The checksum of one contiguous region.
pub fn crc32(bytes: &[u8]) -> u32 {
    finalize(update(!0, bytes))
}

/// A running checksum, for a region that has to be read in pieces.
///
/// The tail search cannot buffer a candidate body: a damaged header may declare any
/// length that still fits the file, and allocating it before the checksum says
/// anything would make the search's cost a function of the file rather than of the
/// buffer. Feeding the same running value in fixed-size pieces is the same checksum
/// for a constant amount of memory.
pub struct Crc32(u32);

impl Crc32 {
    /// Start a checksum.
    pub fn new() -> Self {
        Crc32(!0)
    }

    /// Fold the next region into the running value.
    pub fn update(&mut self, bytes: &[u8]) {
        self.0 = update(self.0, bytes);
    }

    /// The checksum of everything folded so far.
    pub fn finish(&self) -> u32 {
        finalize(self.0)
    }
}

impl Default for Crc32 {
    fn default() -> Self {
        Self::new()
    }
}

/// The checksum of two adjacent regions, without joining them.
///
/// A frame's checksum covers its header and its body, and those are two slices of
/// the file that a reader already holds. Concatenating them would allocate per
/// frame; continuing the running value is the same checksum for none of the copy.
pub fn crc32_pair(first: &[u8], second: &[u8]) -> u32 {
    finalize(update(update(!0, first), second))
}

fn update(mut crc: u32, bytes: &[u8]) -> u32 {
    for byte in bytes {
        let index = ((crc ^ *byte as u32) & 0xff) as usize;
        crc = TABLE[index] ^ (crc >> 8);
    }
    crc
}

fn finalize(crc: u32) -> u32 {
    crc ^ !0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pinned_parameters_match_the_reference_vectors() {
        // Discriminates: a wrong initial value, a wrong final xor, or an
        // unreversed polynomial all still produce *a* checksum, and only a
        // reference vector tells them apart. "123456789" -> 0xCBF43926 is the
        // value every CRC-32/IEEE implementation publishes.
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0x0000_0000);
        assert_eq!(crc32(b"a"), 0xE8B7_BE43);
    }

    #[test]
    fn a_split_region_hashes_like_the_joined_region() {
        // Discriminates: crc32_pair must continue one running value. Finalizing
        // between the halves would give a different checksum, and a frame whose
        // header and body were hashed separately would not match a reader who
        // hashes the frame the way the writer did.
        let joined = b"FLDF\x08\x00\x00\x00\x01\x00\x00\x00payload!";
        assert_eq!(crc32(joined), crc32_pair(&joined[..12], &joined[12..]));
    }

    #[test]
    fn a_single_flipped_bit_changes_the_checksum() {
        // Discriminates: the checksum is the only thing that detects damage, so
        // a weak one would let a corrupted frame through. Flipping any one bit of
        // a short region must change the result.
        let mut bytes = *b"the payload frame body";
        let clean = crc32(&bytes);
        for index in 0..bytes.len() {
            for bit in 0..8 {
                bytes[index] ^= 1 << bit;
                assert_ne!(crc32(&bytes), clean, "bit {} of byte {} went unnoticed", bit, index);
                bytes[index] ^= 1 << bit;
            }
        }
    }
}

//! FX.25 Forward Error Correction for AX.25.
//!
//! FX.25 wraps an AX.25 frame in a Reed-Solomon coded envelope:
//!
//! ```text
//! [Preamble] [64-bit Correlation Tag] [AX.25 frame padded to fixed size] [RS Check Bytes]
//! ```
//!
//! The correlation tag identifies the RS code parameters. The AX.25 frame
//! (including HDLC flags and FCS) is padded with zeros to the fixed data
//! size, then RS check bytes are appended.
//!
//! Detection: a 64-bit shift register watches the bit stream for correlation
//! tags. When found (within a Hamming distance tolerance), the tag identifies
//! the block size. The receiver then collects that many bytes and runs RS
//! decoding. The corrected data contains the original AX.25 frame.

use bytes::Bytes;

/// RS field polynomial: GF(2^8) with primitive polynomial 0x11d.
/// Same as CCSDS and IL2P.
const _GF_POLY: u32 = 0x11d;

/// Correlation tag definitions.
/// Each tag specifies the block size (n) and data size (k) at the radio
/// level, plus the parent RS(n,k) code before shortening.
#[derive(Debug, Clone, Copy)]
pub struct TagDef {
    /// Tag number (0x01 - 0x0B).
    pub tag_num: u8,
    /// 64-bit correlation tag value (transmitted LSB first).
    pub value: u64,
    /// Total block size on the radio (data + check bytes).
    pub n_radio: usize,
    /// Data bytes (AX.25 frame, padded).
    pub k_radio: usize,
    /// Number of RS check bytes (n_radio - k_radio).
    pub check_bytes: usize,
    /// Maximum correctable byte errors (check_bytes / 2).
    pub correctable: usize,
}

/// All defined FX.25 correlation tags.
pub const TAGS: &[TagDef] = &[
    TagDef {
        tag_num: 0x01,
        value: 0xB74DB7DF8A532F3E,
        n_radio: 255,
        k_radio: 239,
        check_bytes: 16,
        correctable: 8,
    },
    TagDef {
        tag_num: 0x02,
        value: 0x26FF60A600CC8FDE,
        n_radio: 144,
        k_radio: 128,
        check_bytes: 16,
        correctable: 8,
    },
    TagDef {
        tag_num: 0x03,
        value: 0xC7DC0508F3D9B09E,
        n_radio: 80,
        k_radio: 64,
        check_bytes: 16,
        correctable: 8,
    },
    TagDef {
        tag_num: 0x04,
        value: 0x8F056EB4369660EE,
        n_radio: 48,
        k_radio: 32,
        check_bytes: 16,
        correctable: 8,
    },
    TagDef {
        tag_num: 0x05,
        value: 0x6E260B1AC5835FAE,
        n_radio: 255,
        k_radio: 223,
        check_bytes: 32,
        correctable: 16,
    },
    TagDef {
        tag_num: 0x06,
        value: 0xFF94DC634F1CFF4E,
        n_radio: 160,
        k_radio: 128,
        check_bytes: 32,
        correctable: 16,
    },
    TagDef {
        tag_num: 0x07,
        value: 0x1EB7B9CDBC09C00E,
        n_radio: 96,
        k_radio: 64,
        check_bytes: 32,
        correctable: 16,
    },
    TagDef {
        tag_num: 0x08,
        value: 0xDBF869BD2DBB1776,
        n_radio: 64,
        k_radio: 32,
        check_bytes: 32,
        correctable: 16,
    },
    TagDef {
        tag_num: 0x09,
        value: 0x3ADB0C13DEAE2836,
        n_radio: 255,
        k_radio: 191,
        check_bytes: 64,
        correctable: 32,
    },
    TagDef {
        tag_num: 0x0A,
        value: 0xAB69DB6A543188D6,
        n_radio: 192,
        k_radio: 128,
        check_bytes: 64,
        correctable: 32,
    },
    TagDef {
        tag_num: 0x0B,
        value: 0x4A4ABEC4A724B796,
        n_radio: 128,
        k_radio: 64,
        check_bytes: 64,
        correctable: 32,
    },
];

/// Maximum Hamming distance for correlation tag matching.
/// The tags are Gold codes with good autocorrelation — a few bit errors
/// in the tag itself are tolerable.
const MAX_TAG_HAMMING_DISTANCE: u32 = 5;

/// Look up a tag by its 64-bit value, tolerating bit errors.
pub fn match_tag(value: u64) -> Option<&'static TagDef> {
    TAGS.iter()
        .find(|t| (t.value ^ value).count_ones() <= MAX_TAG_HAMMING_DISTANCE)
}

/// Errors from FX.25 decoding.
#[derive(Debug, Clone, thiserror::Error)]
pub enum Fx25Error {
    #[error("RS decode failed: too many errors")]
    RsDecodeFailed,
    #[error("no AX.25 frame found in corrected data")]
    NoFrameFound,
    #[error("buffer too small: need {needed}, have {available}")]
    BufferTooSmall { needed: usize, available: usize },
}

/// FX.25 decoder state machine.
///
/// Watches the bit stream for correlation tags. When one is found,
/// collects the RS codeblock, decodes it, and extracts the AX.25 frame.
pub struct Fx25Decoder {
    /// 64-bit shift register for tag detection.
    shift_reg: u64,
    /// Bits accumulated since start (for tag detection timing).
    bit_count: u64,
    /// State: None = hunting for tag, Some = collecting block bytes.
    collecting: Option<CollectState>,
}

struct CollectState {
    tag: &'static TagDef,
    /// Byte buffer for the RS codeblock.
    block: Vec<u8>,
    /// Current byte being assembled.
    current_byte: u8,
    /// Bits in current_byte (0..8).
    bit_pos: u8,
}

impl Fx25Decoder {
    pub fn new() -> Self {
        Self {
            shift_reg: 0,
            bit_count: 0,
            collecting: None,
        }
    }

    /// Feed one bit. Returns a corrected AX.25 frame (as raw bytes
    /// including FCS) when a complete FX.25 block is received and
    /// RS decoding succeeds.
    pub fn push_bit(&mut self, bit: bool) -> Result<Option<Bytes>, Fx25Error> {
        self.bit_count += 1;

        if let Some(ref mut state) = self.collecting {
            // Collecting RS codeblock bytes.
            // Bits arrive LSB-first, so shift right and insert at MSB.
            state.current_byte = (state.current_byte >> 1) | (u8::from(bit) << 7);
            state.bit_pos += 1;

            if state.bit_pos == 8 {
                state.block.push(state.current_byte);
                state.current_byte = 0;
                state.bit_pos = 0;

                if state.block.len() == state.tag.n_radio {
                    // Complete block received. RS decode.
                    let tag = state.tag;
                    let block = std::mem::take(&mut state.block);
                    self.collecting = None;
                    return self.decode_block(tag, &block);
                }
            }
            return Ok(None);
        }

        // Hunting for correlation tag. Bits arrive LSB-first, so shift
        // right and insert at MSB position 63.
        self.shift_reg = (self.shift_reg >> 1) | (u64::from(bit) << 63);

        if let Some(tag) = match_tag(self.shift_reg) {
            // Found a tag. Start collecting the RS codeblock.
            self.collecting = Some(CollectState {
                tag,
                block: Vec::with_capacity(tag.n_radio),
                current_byte: 0,
                bit_pos: 0,
            });
        }

        Ok(None)
    }

    /// RS decode a complete block, extract the AX.25 frame.
    fn decode_block(&self, tag: &TagDef, block: &[u8]) -> Result<Option<Bytes>, Fx25Error> {
        let nroots = tag.check_bytes;
        let k_full = 255 - nroots;

        let data = &block[..tag.k_radio];
        let parity = &block[tag.k_radio..];

        // Pad data to full k.
        let mut full_data = vec![0u8; k_full - tag.k_radio];
        full_data.extend_from_slice(data);

        // Build the full codeword: data + parity.
        let mut codeword = full_data;
        codeword.extend_from_slice(parity);

        // RS decode using the reed-solomon crate.
        let decoder = reed_solomon::Decoder::new(nroots);
        let corrected = decoder
            .correct(&mut codeword, None)
            .map_err(|_| Fx25Error::RsDecodeFailed)?;

        // Extract the corrected data (strip the padding prefix).
        let padding_len = k_full - tag.k_radio;
        let corrected_data = &corrected.data()[padding_len..];

        // The corrected data is the AX.25 frame with HDLC flags and FCS,
        // padded with zeros. Find the actual frame by looking for the
        // trailing flag (0x7E) or just return the non-zero prefix.
        // Actually, the padded data is: [AX.25 frame bytes] [0x00 padding].
        // The AX.25 frame length is not explicitly encoded — we need to
        // find where the padding starts. The frame ends with FCS bytes
        // (non-zero), followed by zeros.
        let frame_len = corrected_data
            .iter()
            .rposition(|&b| b != 0)
            .map(|i| i + 1)
            .unwrap_or(0);

        if frame_len < 15 {
            return Err(Fx25Error::NoFrameFound);
        }

        Ok(Some(Bytes::copy_from_slice(&corrected_data[..frame_len])))
    }
}

impl Default for Fx25Decoder {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tag_lookup_exact() {
        let tag = match_tag(0xB74DB7DF8A532F3E).unwrap();
        assert_eq!(tag.tag_num, 0x01);
        assert_eq!(tag.n_radio, 255);
        assert_eq!(tag.check_bytes, 16);
    }

    #[test]
    fn tag_lookup_with_errors() {
        // Flip 3 bits in tag 0x01.
        let corrupted = 0xB74DB7DF8A532F3E ^ 0x07;
        let tag = match_tag(corrupted).unwrap();
        assert_eq!(tag.tag_num, 0x01);
    }

    #[test]
    fn tag_lookup_too_many_errors() {
        // Flip 10 bits — should not match.
        let corrupted = 0xB74DB7DF8A532F3E ^ 0x3FF;
        assert!(match_tag(corrupted).is_none());
    }

    #[test]
    fn all_tags_are_unique() {
        for (i, a) in TAGS.iter().enumerate() {
            for (j, b) in TAGS.iter().enumerate() {
                if i != j {
                    let distance = (a.value ^ b.value).count_ones();
                    assert!(
                        distance > MAX_TAG_HAMMING_DISTANCE * 2,
                        "Tags {} and {} are too close: Hamming distance {distance}",
                        a.tag_num,
                        b.tag_num
                    );
                }
            }
        }
    }

    #[test]
    fn round_trip_clean() {
        // Encode: create a fake AX.25 frame, RS encode, wrap with tag.
        let frame = vec![0xAA_u8; 30]; // 30-byte "frame"
        let tag = &TAGS[3]; // Tag 0x04: RS(48,32), 16 check bytes

        // Pad frame to k_radio bytes.
        let mut data = frame.clone();
        data.resize(tag.k_radio, 0);

        // RS encode.
        let encoder = reed_solomon::Encoder::new(tag.check_bytes);

        // For shortened code: pad to full k, encode, strip padding from parity.
        let n_full = 255;
        let k_full = n_full - tag.check_bytes;
        let mut full_data = vec![0u8; k_full - tag.k_radio];
        full_data.extend_from_slice(&data);

        let encoded = encoder.encode(&full_data);
        let parity: Vec<u8> = encoded.ecc().to_vec();

        // Build the on-air block: data + parity.
        let mut block = data.clone();
        block.extend_from_slice(&parity);
        assert_eq!(block.len(), tag.n_radio);

        // Build bit stream: tag bits + block bits, both LSB-first.
        let mut bits = Vec::new();
        // Tag bits LSB-first.
        for i in 0..64 {
            bits.push((tag.value >> i) & 1 != 0);
        }
        // Block bits LSB-first per byte.
        for &byte in &block {
            for i in 0..8 {
                bits.push((byte >> i) & 1 != 0);
            }
        }

        // Decode.
        let mut decoder = Fx25Decoder::new();
        let mut result = None;
        for bit in bits {
            if let Ok(Some(frame)) = decoder.push_bit(bit) {
                result = Some(frame);
                break;
            }
        }

        let decoded = result.expect("Should decode a frame");
        assert_eq!(&decoded[..30], &frame[..], "Frame content mismatch");
    }
}

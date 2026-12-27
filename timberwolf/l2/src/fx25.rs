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
//! The receiver watches the bit stream for a correlation tag with a 64-bit
//! shift register. A tag is recognized within a Hamming distance tolerance,
//! and it gives the size of the block that follows. The receiver then
//! collects that many bytes and RS-decodes them. The corrected data
//! contains the original AX.25 frame.

use bytes::Bytes;
use urf_protocol::fx25::LARGEST_BLOCK_DATA;

/// A correlation tag, and the RS code that it stands for.
///
/// `n_radio` and `k_radio` are the block and data sizes as transmitted. The
/// code is a shortened RS(255, 255 - check_bytes).
#[derive(Debug, Clone, Copy)]
pub struct TagDef {
    /// Tag number (0x01 - 0x0B).
    pub tag_num: u8,
    /// 64-bit correlation tag value (transmitted LSB first).
    pub value: u64,
    /// Total block size on the radio (data + check bytes).
    pub n_radio: usize,
    /// Number of data bytes (the AX.25 frame and its padding).
    pub k_radio: usize,
    /// Number of RS check bytes (n_radio - k_radio).
    pub check_bytes: usize,
    /// Maximum number of byte errors that can be corrected (check_bytes /
    /// 2).
    pub correctable: usize,
}

/// All defined FX.25 correlation tags.
pub const TAGS: &[TagDef] = &[
    TagDef {
        tag_num: 0x01,
        value: 0xB74DB7DF8A532F3E,
        n_radio: 255,
        k_radio: LARGEST_BLOCK_DATA,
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

/// Maximum Hamming distance at which a correlation tag is recognized. The
/// tags are Gold codes with good autocorrelation, so a few bit errors in
/// the tag itself can be tolerated.
const MAX_TAG_HAMMING_DISTANCE: u32 = 5;

/// Looks up a tag by its 64-bit value, tolerating bit errors.
pub fn match_tag(value: u64) -> Option<&'static TagDef> {
    TAGS.iter().find(|t| (t.value ^ value).count_ones() <= MAX_TAG_HAMMING_DISTANCE)
}

/// A decoded FX.25 frame.
#[derive(Debug, Clone)]
pub struct Fx25Frame {
    /// The decoded AX.25 frame bytes.
    pub data: Bytes,
    /// Number of RS symbol errors corrected.
    pub rs_corrections: usize,
    pub block_octets: usize,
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
    /// The block being collected, or `None` while looking for a tag.
    collecting: Option<CollectState>,
}

struct CollectState {
    tag: &'static TagDef,
    /// Byte buffer for the RS codeblock.
    block: Vec<u8>,
    /// Current byte being assembled.
    current_byte: u8,
    /// Number of bits in `current_byte` (0..8).
    bit_pos: u8,
}

impl Fx25Decoder {
    pub fn new() -> Self {
        Self { shift_reg: 0, collecting: None }
    }

    pub fn collected_bits(&self) -> Option<usize> {
        self.collecting.as_ref().map(|state| state.block.len() * 8 + usize::from(state.bit_pos))
    }

    pub fn push_bit(&mut self, bit: bool) -> Result<Option<Fx25Frame>, Fx25Error> {
        if let Some(ref mut state) = self.collecting {
            // Bits arrive LSB first, so shift right and insert each one at
            // the MSB.
            state.current_byte = (state.current_byte >> 1) | (u8::from(bit) << 7);
            state.bit_pos += 1;

            if state.bit_pos == 8 {
                state.block.push(state.current_byte);
                state.current_byte = 0;
                state.bit_pos = 0;

                if state.block.len() == state.tag.n_radio {
                    let tag = state.tag;
                    let block = std::mem::take(&mut state.block);
                    self.collecting = None;
                    return Self::decode_block(tag, &block);
                }
            }
            return Ok(None);
        }

        // Look for a correlation tag. Bits arrive LSB first, so shift right
        // and insert each one at bit 63.
        self.shift_reg = (self.shift_reg >> 1) | (u64::from(bit) << 63);

        if let Some(tag) = match_tag(self.shift_reg) {
            self.collecting = Some(CollectState {
                tag,
                block: Vec::with_capacity(tag.n_radio),
                current_byte: 0,
                bit_pos: 0,
            });
        }

        Ok(None)
    }

    /// RS-decodes a complete block and extracts the AX.25 frame.
    fn decode_block(tag: &TagDef, block: &[u8]) -> Result<Option<Fx25Frame>, Fx25Error> {
        let check_symbols = tag.check_bytes;
        let k_full = 255 - check_symbols;

        let data = &block[..tag.k_radio];
        let parity = &block[tag.k_radio..];

        let mut codeword = [0u8; 255];
        codeword[..tag.k_radio].copy_from_slice(data);
        // The fill in [k_radio..k_full] is already zero.
        codeword[k_full..].copy_from_slice(parity);

        let rs = crate::rs::RsCodec::fx25(check_symbols);
        let corrections =
            rs.decode(&mut codeword, tag.k_radio..k_full).map_err(|_| Fx25Error::RsDecodeFailed)?;

        let mut hdlc = crate::hdlc::HdlcDecoder::new();
        let mut payload = [0; 4096];
        for byte in &codeword[..tag.k_radio] {
            for bit in 0..8 {
                match hdlc.push_bit(byte & (1 << bit) != 0, &mut payload) {
                    Ok(Some(data)) => {
                        return Ok(Some(Fx25Frame {
                            data,
                            rs_corrections: corrections,
                            block_octets: tag.n_radio,
                        }));
                    }
                    Ok(None) => {}
                    Err(_) => return Err(Fx25Error::NoFrameFound),
                }
            }
        }
        Err(Fx25Error::NoFrameFound)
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
        let corrupted = 0xB74DB7DF8A532F3E ^ 0x07;
        let tag = match_tag(corrupted).unwrap();
        assert_eq!(tag.tag_num, 0x01);
    }

    #[test]
    fn tag_lookup_too_many_errors() {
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
    fn a_default_decoder_is_hunting_for_a_tag() {
        let mut decoder = Fx25Decoder::default();
        assert!(matches!(decoder.push_bit(false), Ok(None)));
    }

    #[test]
    fn a_decoder_counts_the_bits_of_the_block_it_is_collecting() {
        let mut decoder = Fx25Decoder::new();
        for bit in crate::bits::lsb_first(&TAGS[3].value.to_le_bytes()) {
            assert_eq!(decoder.collected_bits(), None);
            decoder.push_bit(bit).unwrap();
        }
        for collected in 0..48 * 8 {
            assert_eq!(decoder.collected_bits(), Some(collected));
            let _ = decoder.push_bit(false);
        }
        assert_eq!(decoder.collected_bits(), None);
    }

    #[test]
    fn a_corrected_block_whose_frame_aborts_has_no_frame() {
        let tag = match_tag(0xB74DB7DF8A532F3E).unwrap();
        let mut block = vec![0u8; tag.k_radio];
        block[0] = 0x7E;
        block[1] = 0xFF;
        block.extend(crate::rs::RsCodec::fx25(tag.check_bytes).encode(&block));
        assert!(matches!(Fx25Decoder::decode_block(tag, &block), Err(Fx25Error::NoFrameFound)));
        let silent = [0u8; 255];
        assert!(matches!(Fx25Decoder::decode_block(tag, &silent), Err(Fx25Error::NoFrameFound)));
    }

    #[test]
    fn a_corrected_block_gives_the_frame_it_holds() {
        let hdlc = [
            126, 97, 69, 2, 2, 2, 2, 7, 57, 6, 97, 65, 25, 25, 134, 192, 15, 18, 166, 54, 54, 246,
            76, 6, 126,
        ];
        let wire = crate::fx25_encode::fx25_encode(&hdlc).unwrap();
        let tag = match_tag(u64::from_le_bytes(wire[..8].try_into().unwrap())).unwrap();
        let frame = Fx25Decoder::decode_block(tag, &wire[8..]).unwrap().unwrap();
        assert_eq!(
            (&frame.data[..], frame.rs_corrections),
            (&b"\x86\xa2\x40\x40\x40\x40\xe0\x9c\x60\x86\x82\x98\x98\x61\x03\xf0Hello"[..], 0)
        );
    }
}

#![allow(clippy::needless_range_loop)]
//! IL2P (Improved Layer 2 Protocol) decoder.
//!
//! IL2P wraps AX.25 frames in a scrambled, Reed-Solomon coded envelope:
//!
//! ```text
//! [Sync Word (3 bytes)] [Header (15 bytes)] [Payload blocks with RS parity]
//! ```
//!
//! The 24-bit sync word (0xF15E48) triggers reception. The header (13 data
//! + 2 RS parity bytes) identifies the payload format and byte count. The
//!   payload is segmented into near-equal blocks, each independently scrambled
//!   and RS-protected with 16 parity symbols.
//!
//! Detection: a 24-bit shift register watches the bit stream for the sync
//! word within 1-bit Hamming distance. The header RS code uses fcr=0,
//! prim=1, nroots=2; payload blocks use fcr=0, prim=1, nroots=16.

use bytes::Bytes;

use crate::rs::RsCodec;

/// IL2P sync word: 0xF15E48, transmitted MSB first (24 bits).
pub(crate) const SYNC_WORD: u32 = 0xF15E48;

/// Maximum Hamming distance for sync word detection.
const MAX_SYNC_HAMMING_DISTANCE: u32 = 1;

/// RS parity symbols per header block.
pub(crate) const HEADER_NROOTS: usize = 2;

/// RS parity symbols per payload block.
pub(crate) const PAYLOAD_NROOTS: usize = 16;

/// Header data bytes (before RS parity).
pub(crate) const HEADER_DATA_BYTES: usize = 13;

/// Total header bytes on the wire (data + parity).
pub(crate) const HEADER_WIRE_BYTES: usize = HEADER_DATA_BYTES + HEADER_NROOTS;

/// Maximum payload byte count from the 10-bit field.
pub(crate) const MAX_PAYLOAD_BYTES: usize = 1023;

/// Maximum data bytes per payload RS block.
const MAX_BLOCK_DATA: usize = 239;

/// Errors from IL2P decoding.
#[derive(Debug, Clone, thiserror::Error)]
pub enum Il2pError {
    #[error("header RS decode failed")]
    HeaderRsFailed,
    #[error("payload RS decode failed on block {block}")]
    PayloadRsFailed { block: usize },
    #[error("invalid header: unsupported type {hdr_type}")]
    UnsupportedHeaderType { hdr_type: u8 },
    #[error("payload byte count {0} exceeds maximum {MAX_PAYLOAD_BYTES}")]
    PayloadTooLarge(usize),
}

/// A decoded IL2P frame.
#[derive(Debug, Clone)]
pub struct Il2pFrame {
    /// The decoded payload bytes (AX.25 frame content).
    pub data: Bytes,
    /// Total RS symbol corrections across header and payload blocks.
    pub rs_corrections: usize,
}

impl crate::DecodedFrame for Il2pFrame {
    fn data(&self) -> &[u8] {
        &self.data
    }
    fn rs_corrections(&self) -> usize {
        self.rs_corrections
    }
}

/// IL2P TX scrambler: LFSR x^9 + x^4 + 1, Galois configuration.
///
/// Ported from Direwolf's `scramble_bit`. The TX scrambler has a 5-bit
/// pipeline delay: the first 5 output bits must be discarded, and 5
/// flush bits are appended after the data.
pub(crate) fn scramble_block(input: &[u8], output: &mut [u8]) {
    assert_eq!(input.len(), output.len());
    let mut state: i32 = 0x00F; // INIT_TX_LSFR

    output.fill(0);

    let mut skipping = true;
    let mut ob = 0usize; // output byte index
    let mut om = 0x80u8; // output bit mask

    for (ib, &byte) in input.iter().enumerate() {
        let mut im = 0x80u8;
        while im != 0 {
            let in_bit = if byte & im != 0 { 1 } else { 0 };
            // Scramble bit (from Direwolf).
            let out_bit = ((state >> 4) ^ state) & 1;
            state = ((((in_bit ^ state) & 1) << 9) | (state ^ ((state & 1) << 4))) >> 1;

            // Skip first 5 output bits (pipeline delay).
            if ib == 0 && im == 0x04 {
                skipping = false;
            }
            if !skipping {
                if out_bit != 0 {
                    output[ob] |= om;
                }
                om >>= 1;
                if om == 0 {
                    om = 0x80;
                    ob += 1;
                }
            }
            im >>= 1;
        }
    }

    // Flush 5 extra bits.
    for _ in 0..5 {
        let out_bit = ((state >> 4) ^ state) & 1;
        state = ((state & 1) << 9 | (state ^ ((state & 1) << 4))) >> 1;
        if out_bit != 0 {
            output[ob] |= om;
        }
        om >>= 1;
        if om == 0 {
            om = 0x80;
            ob += 1;
        }
    }
}

/// IL2P RX descrambler: inverse of the TX scrambler.
///
/// No pipeline delay — output is immediate.
pub(crate) fn descramble_block(input: &[u8], output: &mut [u8]) {
    assert_eq!(input.len(), output.len());
    let mut state: i32 = 0x1F0; // INIT_RX_LSFR

    output.fill(0);

    for (b, &byte) in input.iter().enumerate() {
        let mut m = 0x80u8;
        while m != 0 {
            let in_bit = if byte & m != 0 { 1 } else { 0 };
            // Descramble bit (from Direwolf).
            let out_bit = (in_bit ^ state) & 1;
            state = ((state >> 1) | ((in_bit & 1) << 8)) ^ ((in_bit & 1) << 3);

            if out_bit != 0 {
                output[b] |= m;
            }
            m >>= 1;
        }
    }
}

/// Payload block layout: how bytes are distributed across RS blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BlockLayout {
    /// Number of large blocks (each has `small_block_size + 1` data bytes).
    pub(crate) large_block_count: usize,
    /// Number of small blocks (each has `small_block_size` data bytes).
    pub(crate) small_block_count: usize,
    /// Data bytes in each small block.
    pub(crate) small_block_size: usize,
}

impl BlockLayout {
    /// Compute the block layout for a given payload byte count.
    ///
    /// Returns `None` if `payload_bytes` is zero.
    pub(crate) fn compute(payload_bytes: usize) -> Option<Self> {
        if payload_bytes == 0 {
            return None;
        }

        let block_count = payload_bytes.div_ceil(MAX_BLOCK_DATA);
        let small_block_size = payload_bytes / block_count;
        let large_block_count = payload_bytes - block_count * small_block_size;
        let small_block_count = block_count - large_block_count;

        Some(Self {
            large_block_count,
            small_block_count,
            small_block_size,
        })
    }

    /// Large block data size.
    pub(crate) fn large_block_size(&self) -> usize {
        self.small_block_size + 1
    }

    /// Total wire bytes for all payload blocks (data + parity).
    pub(crate) fn total_wire_bytes(&self) -> usize {
        let large_wire = self.large_block_count * (self.large_block_size() + PAYLOAD_NROOTS);
        let small_wire = self.small_block_count * (self.small_block_size + PAYLOAD_NROOTS);
        large_wire + small_wire
    }
}

/// Decoded header information.
#[derive(Debug, Clone, Copy)]
pub(crate) struct HeaderInfo {
    /// Payload byte count (0-1023).
    pub(crate) payload_byte_count: usize,
}

/// Decode a 13-byte (descrambled) header into structured info.
///
/// Extract the payload byte count from an IL2P header.
///
/// The 10-bit payload byte count is in bit 7 of bytes 2 through 11,
/// the same position for both Type 0 (transparent) and Type 1 (translated).
/// We don't interpret the rest of the header — addressing and control
/// are the upper layer's concern.
fn decode_header(header: &[u8; HEADER_DATA_BYTES]) -> Result<HeaderInfo, Il2pError> {
    // Extract 10-bit payload byte count from bit 7 of bytes 2..11.
    // Direwolf: get_field(hdr, 7, 11, 10) — bit_num=7, lsb_index=11, width=10.
    // This reads MSB from byte 2 to LSB at byte 11.
    // The header type bit (byte 1, bit 6) is ignored — we treat the
    // payload as opaque regardless of Type 0 or Type 1.
    let mut count = 0usize;
    for i in 2..12 {
        count = (count << 1) | ((header[i] >> 7) as usize & 1);
    }

    if count > MAX_PAYLOAD_BYTES {
        return Err(Il2pError::PayloadTooLarge(count));
    }

    Ok(HeaderInfo {
        payload_byte_count: count,
    })
}

/// IL2P decoder state machine.
///
/// Watches the bit stream for the 24-bit sync word, then collects the
/// RS-protected header and payload blocks. Descrambles and RS-decodes
/// each block to recover the original frame.
pub struct Il2pDecoder {
    /// 24-bit shift register for sync word detection.
    shift_reg: u32,
    /// Current decoder state.
    state: DecoderState,
    /// True if the sync word was detected with inverted polarity.
    inverted: bool,
}

enum DecoderState {
    /// Watching for sync word.
    Hunting,
    /// Collecting header bytes (15 = 13 data + 2 parity).
    CollectHeader {
        buf: Vec<u8>,
        current_byte: u8,
        bit_pos: u8,
    },
    /// Collecting payload blocks.
    CollectPayload {
        header_info: HeaderInfo,
        layout: BlockLayout,
        /// All payload wire bytes (data + parity for all blocks).
        buf: Vec<u8>,
        /// Total expected wire bytes.
        total_wire_bytes: usize,
        current_byte: u8,
        bit_pos: u8,
        /// RS corrections from the header decode.
        header_rs_corrections: usize,
    },
}

impl Il2pDecoder {
    pub fn new() -> Self {
        Self {
            shift_reg: 0,
            state: DecoderState::Hunting,
            inverted: false,
        }
    }

    /// Feed one bit (MSB first). Returns a decoded frame when a complete
    /// IL2P packet is received and all RS blocks decode successfully.
    pub fn push_bit(&mut self, raw_bit: bool) -> Result<Option<Il2pFrame>, Il2pError> {
        // Apply polarity inversion after sync word detection.
        let bit = if self.inverted && !matches!(self.state, DecoderState::Hunting) {
            !raw_bit
        } else {
            raw_bit
        };

        match &mut self.state {
            DecoderState::Hunting => {
                // Shift left, insert new bit at LSB (MSB-first bit order).
                self.shift_reg = ((self.shift_reg << 1) | u32::from(raw_bit)) & 0xFF_FFFF;

                // Check both normal and inverted polarity (some FM radios
                // invert the audio signal).
                let normal_match =
                    (self.shift_reg ^ SYNC_WORD).count_ones() <= MAX_SYNC_HAMMING_DISTANCE;
                let inverted_match = ((!self.shift_reg & 0xFF_FFFF) ^ SYNC_WORD).count_ones()
                    <= MAX_SYNC_HAMMING_DISTANCE;

                if normal_match || inverted_match {
                    self.inverted = inverted_match && !normal_match;
                    self.state = DecoderState::CollectHeader {
                        buf: Vec::with_capacity(HEADER_WIRE_BYTES),
                        current_byte: 0,
                        bit_pos: 0,
                    };
                }

                Ok(None)
            }

            DecoderState::CollectHeader {
                buf,
                current_byte,
                bit_pos,
            } => {
                // Bits arrive MSB first: shift left and insert at LSB.
                *current_byte = (*current_byte << 1) | u8::from(bit);
                *bit_pos += 1;

                if *bit_pos == 8 {
                    buf.push(*current_byte);
                    *current_byte = 0;
                    *bit_pos = 0;

                    if buf.len() == HEADER_WIRE_BYTES {
                        let buf = std::mem::take(buf);
                        return self.process_header(&buf);
                    }
                }

                Ok(None)
            }

            DecoderState::CollectPayload {
                header_info,
                layout,
                buf,
                total_wire_bytes,
                current_byte,
                bit_pos,
                header_rs_corrections,
            } => {
                *current_byte = (*current_byte << 1) | u8::from(bit);
                *bit_pos += 1;

                if *bit_pos == 8 {
                    buf.push(*current_byte);
                    *current_byte = 0;
                    *bit_pos = 0;

                    if buf.len() == *total_wire_bytes {
                        let buf = std::mem::take(buf);
                        let info = *header_info;
                        let lay = *layout;
                        let hdr_corr = *header_rs_corrections;
                        self.state = DecoderState::Hunting;
                        return self.process_payload(&info, &lay, &buf, hdr_corr);
                    }
                }

                Ok(None)
            }
        }
    }

    /// RS-decode the header, extract payload info, and transition state.
    fn process_header(&mut self, wire: &[u8]) -> Result<Option<Il2pFrame>, Il2pError> {
        // Descramble only the 13 data bytes. The 2 parity bytes are
        // transmitted unscrambled (RS parity was computed over plaintext
        // header data, not scrambled data — unlike the payload blocks
        // where RS is computed over scrambled data).
        let mut descrambled = [0u8; HEADER_WIRE_BYTES];
        descramble_block(
            &wire[..HEADER_DATA_BYTES],
            &mut descrambled[..HEADER_DATA_BYTES],
        );
        descrambled[HEADER_DATA_BYTES..].copy_from_slice(&wire[HEADER_DATA_BYTES..]);

        // RS decode: RS(255,253) shortened to (15,13).
        // Build 255-byte codeword: [zero_fill (240 bytes)] [data (13)] [parity (2)].
        let rs = RsCodec::new(HEADER_NROOTS, 0, 1);
        let mut codeword = [0u8; 255];
        let k = 255 - HEADER_NROOTS; // 253
        let pad = k - HEADER_DATA_BYTES; // 240
        codeword[pad..k].copy_from_slice(&descrambled[..HEADER_DATA_BYTES]);
        codeword[k..].copy_from_slice(&descrambled[HEADER_DATA_BYTES..]);

        let header_corrections = rs
            .decode(&mut codeword)
            .map_err(|_| Il2pError::HeaderRsFailed)?;

        let mut header_data = [0u8; HEADER_DATA_BYTES];
        header_data.copy_from_slice(&codeword[pad..k]);

        let info = decode_header(&header_data)?;

        if info.payload_byte_count == 0 {
            // Header-only frame (no payload).
            self.state = DecoderState::Hunting;
            return Ok(Some(Il2pFrame {
                data: Bytes::new(),
                rs_corrections: header_corrections,
            }));
        }

        let layout = BlockLayout::compute(info.payload_byte_count)
            .expect("non-zero payload must produce a layout");
        let total_wire = layout.total_wire_bytes();

        self.state = DecoderState::CollectPayload {
            header_info: info,
            layout,
            buf: Vec::with_capacity(total_wire),
            total_wire_bytes: total_wire,
            current_byte: 0,
            bit_pos: 0,
            header_rs_corrections: header_corrections,
        };

        Ok(None)
    }

    /// Descramble and RS-decode all payload blocks, reassemble the frame.
    fn process_payload(
        &mut self,
        info: &HeaderInfo,
        layout: &BlockLayout,
        wire: &[u8],
        header_rs_corrections: usize,
    ) -> Result<Option<Il2pFrame>, Il2pError> {
        let rs = RsCodec::new(PAYLOAD_NROOTS, 0, 1);
        let k_full = 255 - PAYLOAD_NROOTS; // 239

        let mut payload = Vec::with_capacity(info.payload_byte_count);
        let mut total_corrections: usize = header_rs_corrections;
        let mut offset = 0;

        // Process large blocks first, then small blocks.
        let block_sizes = (0..layout.large_block_count)
            .map(|_| layout.large_block_size())
            .chain((0..layout.small_block_count).map(|_| layout.small_block_size));

        for (block_idx, data_size) in block_sizes.enumerate() {
            let wire_size = data_size + PAYLOAD_NROOTS;
            let block_wire = &wire[offset..offset + wire_size];
            offset += wire_size;

            // RS decode FIRST (parity was computed over scrambled data).
            // Build 255-byte codeword: [zero_fill] [scrambled_data] [parity].
            let pad = k_full - data_size;
            let mut codeword = [0u8; 255];
            codeword[pad..k_full].copy_from_slice(&block_wire[..data_size]);
            codeword[k_full..].copy_from_slice(&block_wire[data_size..]);

            let block_corrections = rs
                .decode(&mut codeword)
                .map_err(|_| Il2pError::PayloadRsFailed { block: block_idx })?;
            total_corrections += block_corrections;

            // THEN descramble the corrected data.
            let mut descrambled = vec![0u8; data_size];
            descramble_block(&codeword[pad..k_full], &mut descrambled);
            payload.extend_from_slice(&descrambled);
        }

        Ok(Some(Il2pFrame {
            data: Bytes::from(payload),
            rs_corrections: total_corrections,
        }))
    }
}

impl Default for Il2pDecoder {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // -- Sync word detection --

    #[test]
    fn sync_word_exact_detection() {
        let mut decoder = Il2pDecoder::new();

        // Feed 24 bits of the sync word, MSB first.
        // SYNC_WORD = 0xF15E48 = 0b1111_0001_0101_1110_0100_1000
        let bits = (0..24)
            .rev()
            .map(|i| (SYNC_WORD >> i) & 1 == 1)
            .collect::<Vec<_>>();

        for (idx, &bit) in bits.iter().enumerate() {
            let result = decoder.push_bit(bit).unwrap();
            assert!(result.is_none(), "unexpected frame at bit {idx}");
        }

        // After feeding 24 bits, the decoder should have transitioned
        // to CollectHeader state.
        assert!(
            matches!(decoder.state, DecoderState::CollectHeader { .. }),
            "expected CollectHeader state after sync word"
        );
    }

    #[test]
    fn sync_word_one_bit_error() {
        // Flip each bit position and verify detection still works.
        for flip_pos in 0..24 {
            let mut decoder = Il2pDecoder::new();
            let corrupted = SYNC_WORD ^ (1 << flip_pos);

            let bits = (0..24)
                .rev()
                .map(|i| (corrupted >> i) & 1 == 1)
                .collect::<Vec<_>>();

            for &bit in &bits {
                let _ = decoder.push_bit(bit);
            }

            assert!(
                matches!(decoder.state, DecoderState::CollectHeader { .. }),
                "failed to detect sync word with bit {flip_pos} flipped"
            );
        }
    }

    #[test]
    fn sync_word_two_bit_error_rejected() {
        // Two-bit errors should NOT be detected (distance > 1).
        let mut decoder = Il2pDecoder::new();
        let corrupted = SYNC_WORD ^ 0x03; // flip bits 0 and 1

        let bits = (0..24)
            .rev()
            .map(|i| (corrupted >> i) & 1 == 1)
            .collect::<Vec<_>>();

        for &bit in &bits {
            let _ = decoder.push_bit(bit);
        }

        assert!(
            matches!(decoder.state, DecoderState::Hunting),
            "should reject sync word with 2-bit error"
        );
    }

    // -- Scrambler --

    #[test]
    fn scrambler_round_trip() {
        let original = [0x00, 0xFF, 0x55, 0xAA, 0x12, 0x34, 0x56, 0x78];
        let mut scrambled = [0u8; 8];
        scramble_block(&original, &mut scrambled);

        assert_ne!(
            &scrambled[..],
            &original[..],
            "scrambler should modify data"
        );

        let mut recovered = [0u8; 8];
        descramble_block(&scrambled, &mut recovered);

        assert_eq!(
            &recovered[..],
            &original[..],
            "RX descramble should recover original data"
        );
    }

    #[test]
    fn scrambler_independent_blocks() {
        let data = [0x42; 10];

        let mut out1 = [0u8; 10];
        descramble_block(&data, &mut out1);

        let mut out2 = [0u8; 10];
        descramble_block(&data, &mut out2);

        assert_eq!(out1, out2, "same initial state + same data = same output");
    }

    // -- Block layout computation --

    #[test]
    fn block_layout_zero_payload() {
        assert!(BlockLayout::compute(0).is_none());
    }

    #[test]
    fn block_layout_single_block() {
        // 100 bytes fits in one block.
        let layout = BlockLayout::compute(100).unwrap();
        assert_eq!(layout.large_block_count, 0);
        assert_eq!(layout.small_block_count, 1);
        assert_eq!(layout.small_block_size, 100);
        assert_eq!(layout.total_wire_bytes(), 100 + PAYLOAD_NROOTS);
    }

    #[test]
    fn block_layout_exact_one_block() {
        // 239 bytes = exactly one full block.
        let layout = BlockLayout::compute(239).unwrap();
        assert_eq!(layout.large_block_count, 0);
        assert_eq!(layout.small_block_count, 1);
        assert_eq!(layout.small_block_size, 239);
    }

    #[test]
    fn block_layout_two_blocks_even() {
        // 478 = 2 * 239: two equal blocks.
        let layout = BlockLayout::compute(478).unwrap();
        assert_eq!(layout.large_block_count, 0);
        assert_eq!(layout.small_block_count, 2);
        assert_eq!(layout.small_block_size, 239);
        assert_eq!(layout.total_wire_bytes(), 2 * (239 + PAYLOAD_NROOTS));
    }

    #[test]
    fn block_layout_two_blocks_uneven() {
        // 240 bytes = 2 blocks: one large (120+1=121), one small (120-1=119)... no.
        // block_count = ceil(240/239) = 2
        // small_block_size = 240 / 2 = 120
        // large_block_count = 240 - 2*120 = 0
        // Actually that's even. Let's try 241.
        // block_count = ceil(241/239) = 2
        // small = 241/2 = 120
        // large_count = 241 - 2*120 = 1
        // small_count = 2 - 1 = 1
        // So: 1 large block of 121, 1 small block of 120.
        let layout = BlockLayout::compute(241).unwrap();
        assert_eq!(layout.large_block_count, 1);
        assert_eq!(layout.small_block_count, 1);
        assert_eq!(layout.small_block_size, 120);
        assert_eq!(layout.large_block_size(), 121);
        assert_eq!(
            layout.total_wire_bytes(),
            (121 + PAYLOAD_NROOTS) + (120 + PAYLOAD_NROOTS)
        );
    }

    #[test]
    fn block_layout_max_payload() {
        // 1023 bytes: ceil(1023/239) = 5 blocks.
        // small = 1023/5 = 204
        // large_count = 1023 - 5*204 = 1023 - 1020 = 3
        // small_count = 5 - 3 = 2
        let layout = BlockLayout::compute(1023).unwrap();
        assert_eq!(layout.large_block_count, 3);
        assert_eq!(layout.small_block_count, 2);
        assert_eq!(layout.small_block_size, 204);
        assert_eq!(layout.large_block_size(), 205);
        // Verify total data.
        let total_data = layout.large_block_count * layout.large_block_size()
            + layout.small_block_count * layout.small_block_size;
        assert_eq!(total_data, 1023);
    }

    #[test]
    fn block_layout_three_blocks() {
        // 500 bytes: ceil(500/239) = 3 blocks.
        // small = 500/3 = 166
        // large_count = 500 - 3*166 = 500 - 498 = 2
        // small_count = 3 - 2 = 1
        let layout = BlockLayout::compute(500).unwrap();
        assert_eq!(layout.large_block_count, 2);
        assert_eq!(layout.small_block_count, 1);
        assert_eq!(layout.small_block_size, 166);
        assert_eq!(layout.large_block_size(), 167);
        let total_data = layout.large_block_count * layout.large_block_size()
            + layout.small_block_count * layout.small_block_size;
        assert_eq!(total_data, 500);
    }
}

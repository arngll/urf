//! HDLC decoder: bit-stream to framed byte sequences.
//!
//! Consumes individual bits (MSB-first per byte, matching the over-the-air
//! encoding used by the JS reference encoder). Detects flag sequences,
//! removes bit stuffing, validates FCS, and emits complete frames.

use bytes::Bytes;

use crate::fcs::{check_hdlc_fcs, reverse_bits};

/// Minimum valid AX.25 frame length in bytes (addresses + control + FCS).
const MIN_FRAME_LEN: usize = 15;

#[cfg(kani)]
mod proofs;

/// Errors produced by the HDLC decoder and encoder.
#[derive(Debug, Clone, thiserror::Error)]
pub enum HdlcError {
    /// Seven or more consecutive ones detected (abort sequence).
    #[error("HDLC abort: 7+ consecutive ones")]
    Abort,

    /// Assembled frame exceeds the caller-provided buffer.
    #[error("frame exceeds buffer capacity ({capacity} bytes)")]
    Overflow { capacity: usize },

    /// Encoder output buffer is too small.
    #[error("encode buffer too small: need {needed}, have {available}")]
    EncodeBufTooSmall { needed: usize, available: usize },
}

/// Bit stuffing: a zero sent after every five ones in a row, so that no
/// frame shows the six ones of a flag.
#[derive(Debug, Default)]
pub(crate) struct Stuffer {
    /// Ones sent in a row since the last zero, sent or stuffed.
    ones: u8,
}

impl Stuffer {
    /// Count `bit` as sent, and say whether a stuffed zero follows it.
    pub(crate) fn zero_after(&mut self, bit: bool) -> bool {
        self.ones = if bit { self.ones + 1 } else { 0 };
        let stuff = self.ones == 5;
        if stuff {
            self.ones = 0;
        }
        stuff
    }
}

/// Internal decoder state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Waiting for the opening flag (0x7E).
    Idle,
    /// Receiving frame data between flags.
    Receiving,
}

/// Bit-level HDLC decoder.
///
/// Feed bits one at a time via [`push_bit`](HdlcDecoder::push_bit). When a
/// complete, FCS-valid frame is assembled, the method returns `Ok(Some(bytes))`.
///
/// The decoder expects bits in MSB-first order per byte, matching the JS
/// reference encoder used to generate the test vectors.
pub struct HdlcDecoder {
    /// Eight-bit shift register for flag/abort detection.
    shift_reg: u8,
    /// Count of consecutive one-bits (for bit-stuffing and flag detection).
    ones_count: u8,
    /// Current decoder state.
    state: State,
    /// Write position in the caller's buffer.
    pos: usize,
    /// Byte being assembled from incoming bits.
    current_byte: u8,
    /// Number of bits collected in `current_byte` (0..8).
    bit_pos: u8,
}

impl HdlcDecoder {
    /// Create a new decoder in the idle state.
    pub fn new() -> Self {
        Self {
            shift_reg: 0,
            ones_count: 0,
            state: State::Idle,
            pos: 0,
            current_byte: 0,
            bit_pos: 0,
        }
    }

    /// Feed one bit into the decoder.
    ///
    /// # Arguments
    /// * `bit` — the data bit (MSB-first order per byte).
    /// * `buf` — caller-owned assembly buffer. A complete frame is copied out
    ///   as `Bytes` before resetting, so the buffer can be reused.
    ///
    /// # Returns
    /// * `Ok(Some(bytes))` — a complete, FCS-valid frame (without FCS bytes).
    /// * `Ok(None)` — no complete frame yet; keep feeding bits.
    /// * `Err(HdlcError)` — abort detected or buffer overflow.
    pub fn push_bit(&mut self, bit: bool, buf: &mut [u8]) -> Result<Option<Bytes>, HdlcError> {
        let bit_val = u8::from(bit);
        self.shift_reg = (self.shift_reg << 1) | bit_val;

        match self.state {
            State::Idle => {
                if self.shift_reg == 0x7E {
                    // Opening flag found — begin receiving.
                    self.begin_receiving();
                }
                Ok(None)
            }
            State::Receiving => {
                // Check for flag (six ones bracketed by zeros).
                if self.shift_reg == 0x7E {
                    return self.handle_flag(buf);
                }

                // Count consecutive ones for stuffing / abort detection.
                if bit {
                    self.ones_count += 1;
                    if self.ones_count >= 7 {
                        self.reset();
                        return Err(HdlcError::Abort);
                    }
                    // Accumulate the data bit.
                    self.accumulate_bit(1, buf)?;
                } else if self.ones_count == 5 {
                    // Stuffed zero after five ones — discard it.
                    self.ones_count = 0;
                } else {
                    self.ones_count = 0;
                    self.accumulate_bit(0, buf)?;
                }

                Ok(None)
            }
        }
    }

    // -- internal helpers --

    /// Transition to receiving state with clean counters.
    fn begin_receiving(&mut self) {
        self.state = State::Receiving;
        self.ones_count = 0;
        self.pos = 0;
        self.current_byte = 0;
        self.bit_pos = 0;
    }

    /// Shift one data bit (MSB-first) into the current byte under assembly.
    fn accumulate_bit(&mut self, bit_val: u8, buf: &mut [u8]) -> Result<(), HdlcError> {
        self.current_byte = (self.current_byte << 1) | bit_val;
        self.bit_pos += 1;

        if self.bit_pos == 8 {
            if self.pos >= buf.len() {
                let capacity = buf.len();
                self.reset();
                return Err(HdlcError::Overflow { capacity });
            }
            buf[self.pos] = self.current_byte;
            self.pos += 1;
            self.current_byte = 0;
            self.bit_pos = 0;
        }

        Ok(())
    }

    /// Handle detection of a flag byte (0x7E) while receiving.
    ///
    /// If enough data has been assembled and the FCS is valid, return the
    /// frame. Otherwise silently discard (runt or bad FCS) and prepare for
    /// the next frame — the flag we just saw could be the opening flag of
    /// the next frame.
    fn handle_flag(&mut self, buf: &mut [u8]) -> Result<Option<Bytes>, HdlcError> {
        let assembled_len = self.pos;

        // Prepare for the next frame (this flag is also a potential opener).
        self.begin_receiving();

        if assembled_len < MIN_FRAME_LEN {
            // Runt frame or back-to-back flags — silently discard.
            return Ok(None);
        }

        // The assembled bytes are in MSB-first bit order (bit-reversed from
        // the original AX.25 bytes). Reverse each byte to recover the
        // original frame + FCS.
        for byte in &mut buf[..assembled_len] {
            *byte = reverse_bits(*byte);
        }

        // Validate FCS (last two bytes are FCS in little-endian order).
        if !check_hdlc_fcs(&buf[..assembled_len]) {
            return Ok(None);
        }

        // Strip the two FCS bytes.
        let frame_len = assembled_len - 2;
        let frame = Bytes::copy_from_slice(&buf[..frame_len]);
        Ok(Some(frame))
    }

    /// Feed one soft bit. Like `push_bit` but also records confidence
    /// values. When a frame is assembled but fails FCS, attempts chase
    /// correction using the recorded soft magnitudes.
    ///
    /// Returns the same as `push_bit` — chase-corrected frames are
    /// returned as `Ok(Some(frame))`.
    pub fn push_bit_soft(
        &mut self,
        bit: bool,
        confidence: f32,
        buf: &mut [u8],
        soft_buf: &mut Vec<f32>,
    ) -> Result<Option<Bytes>, HdlcError> {
        let bit_val = u8::from(bit);
        self.shift_reg = (self.shift_reg << 1) | bit_val;

        match self.state {
            State::Idle => {
                if self.shift_reg == 0x7E {
                    self.begin_receiving();
                    soft_buf.clear();
                }
                Ok(None)
            }
            State::Receiving => {
                if self.shift_reg == 0x7E {
                    return self.handle_flag_soft(buf, soft_buf);
                }

                if bit {
                    self.ones_count += 1;
                    if self.ones_count >= 7 {
                        self.reset();
                        soft_buf.clear();
                        return Err(HdlcError::Abort);
                    }
                    // Record confidence for this data bit.
                    soft_buf.push(confidence);
                    self.accumulate_bit(1, buf)?;
                } else if self.ones_count == 5 {
                    // Stuffed zero — discard, don't record.
                    self.ones_count = 0;
                } else {
                    self.ones_count = 0;
                    soft_buf.push(confidence);
                    self.accumulate_bit(0, buf)?;
                }

                Ok(None)
            }
        }
    }

    /// Handle flag with soft-decision chase correction.
    fn handle_flag_soft(
        &mut self,
        buf: &mut [u8],
        soft_buf: &mut Vec<f32>,
    ) -> Result<Option<Bytes>, HdlcError> {
        let assembled_len = self.pos;
        self.begin_receiving();

        if assembled_len < MIN_FRAME_LEN {
            soft_buf.clear();
            return Ok(None);
        }

        // Bit-reverse assembled bytes.
        for byte in &mut buf[..assembled_len] {
            *byte = reverse_bits(*byte);
        }

        // Try normal FCS first.
        if check_hdlc_fcs(&buf[..assembled_len]) {
            let frame_len = assembled_len - 2;
            let frame = Bytes::copy_from_slice(&buf[..frame_len]);
            soft_buf.clear();
            return Ok(Some(frame));
        }

        // FCS failed — try chase correction.
        use crate::chase::chase_correct;
        msb_first(soft_buf);
        let result = chase_correct(&mut buf[..assembled_len], soft_buf);
        soft_buf.clear();
        Ok(result)
    }

    /// Reset to idle state.
    fn reset(&mut self) {
        self.state = State::Idle;
        self.shift_reg = 0;
        self.ones_count = 0;
        self.pos = 0;
        self.current_byte = 0;
        self.bit_pos = 0;
    }
}

fn msb_first(soft: &mut [f32]) {
    for byte in soft.chunks_mut(8) {
        byte.reverse();
    }
}

impl Default for HdlcDecoder {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_zero_is_stuffed_after_five_ones_in_a_row_and_no_sooner() {
        let mut stuffer = Stuffer::default();
        let sent = [
            true, true, true, true, false, true, true, true, true, true, true,
        ];
        let stuffed: Vec<bool> = sent.iter().map(|&bit| stuffer.zero_after(bit)).collect();
        assert_eq!(
            stuffed,
            [
                false, false, false, false, false, false, false, false, false, true, false
            ]
        );
    }

    /// Decode an HDLC byte stream by feeding each byte MSB-first.
    fn decode_hdlc_bytes(hdlc_bytes: &[u8]) -> Result<Option<Bytes>, HdlcError> {
        let mut decoder = HdlcDecoder::new();
        let mut buf = [0u8; 4096];

        for &byte in hdlc_bytes {
            for bit_idx in (0..8).rev() {
                let bit = (byte >> bit_idx) & 1 != 0;
                if let Some(frame) = decoder.push_bit(bit, &mut buf)? {
                    return Ok(Some(frame));
                }
            }
        }
        Ok(None)
    }

    /// Load test vectors from the JSON file.
    fn load_test_vectors() -> Vec<serde_json::Value> {
        let json_str = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../testdata/hdlc-vectors.json"
        ))
        .expect("failed to read test vectors");
        serde_json::from_str(&json_str).expect("failed to parse test vectors")
    }

    #[test]
    fn decode_all_test_vectors() {
        let vectors = load_test_vectors();
        for (i, v) in vectors.iter().enumerate() {
            let description = v["description"].as_str().unwrap();
            let ax25_bytes: Vec<u8> = v["ax25_bytes"]
                .as_array()
                .unwrap()
                .iter()
                .map(|x| x.as_u64().unwrap() as u8)
                .collect();
            let hdlc_bytes: Vec<u8> = v["hdlc_bytes"]
                .as_array()
                .unwrap()
                .iter()
                .map(|x| x.as_u64().unwrap() as u8)
                .collect();

            assert_eq!(
                decode_hdlc_bytes(&hdlc_bytes).ok().flatten().as_deref(),
                Some(ax25_bytes.as_slice()),
                "vector {i} ({description}): frame mismatch"
            );
        }
    }

    #[test]
    fn each_bit_steps_the_decoder_through_a_frame_of_one_stuffed_byte() {
        let bits = [
            0, 1, 1, 1, 1, 1, 1, 0, 1, 1, 1, 1, 1, 0, 0, 1, 1, 1, 1, 1, 1, 0,
        ];
        let mut decoder = HdlcDecoder::new();
        let mut buf = [0u8; 4];

        let steps: Vec<Step> = bits
            .iter()
            .map(|&bit| decoder.step(bit == 1, &mut buf).unwrap())
            .collect();

        let mut expected = vec![Step::Hunting; 7];
        expected.push(Step::Opened);
        expected.extend([Step::Data; 5]);
        expected.push(Step::Stuffed);
        expected.extend([Step::Data; 7]);
        expected.push(Step::Closed(1));
        assert_eq!(steps, expected);
        assert_eq!(buf[0], 0b1111_1011);
    }

    #[test]
    fn abort_sequence_returns_error() {
        let mut decoder = HdlcDecoder::new();
        let mut buf = [0u8; 256];

        // Feed a flag to start receiving.
        let flag: u8 = 0x7E;
        for bit_idx in (0..8).rev() {
            let bit = (flag >> bit_idx) & 1 != 0;
            let _ = decoder.push_bit(bit, &mut buf);
        }

        // Feed some data bits.
        for _ in 0..8 {
            let _ = decoder.push_bit(false, &mut buf);
        }

        // Feed 8 consecutive ones (abort).
        let mut got_abort = false;
        for _ in 0..8 {
            if let Err(HdlcError::Abort) = decoder.push_bit(true, &mut buf) {
                got_abort = true;
                break;
            }
        }
        assert!(got_abort, "expected abort error after 7+ ones");
    }

    #[test]
    fn buffer_overflow_returns_error() {
        // Use a buffer too small for any real frame.
        let mut decoder = HdlcDecoder::new();
        let mut buf = [0u8; 2];

        // Feed a flag.
        let flag: u8 = 0x7E;
        for bit_idx in (0..8).rev() {
            let bit = (flag >> bit_idx) & 1 != 0;
            let _ = decoder.push_bit(bit, &mut buf);
        }

        // Feed enough data bytes to overflow the 2-byte buffer.
        let mut got_overflow = false;
        for _ in 0..24 {
            // Feed zeros (no bit stuffing).
            if let Err(HdlcError::Overflow { .. }) = decoder.push_bit(false, &mut buf) {
                got_overflow = true;
                break;
            }
        }
        assert!(got_overflow, "expected overflow error");
    }

    #[test]
    fn an_abort_is_reported_once_and_the_ones_after_it_are_idle_line() {
        let mut decoder = HdlcDecoder::new();
        let mut buf = [0u8; 256];
        let line = [0x7E, 0x00, 0xFF, 0xFF];
        let outcomes: String = line
            .iter()
            .flat_map(|&byte| (0..8).rev().map(move |bit| (byte >> bit) & 1 != 0))
            .map(|bit| match decoder.push_bit(bit, &mut buf) {
                Ok(None) => '.',
                Ok(Some(_)) => 'F',
                Err(HdlcError::Abort) => 'A',
                Err(_) => 'E',
            })
            .collect();
        assert_eq!(outcomes, format!("{}A{}", ".".repeat(22), ".".repeat(9)));
    }

    #[test]
    fn ones_before_the_opening_flag_are_not_an_abort() {
        let mut decoder = HdlcDecoder::new();
        let mut buf = [0u8; 256];
        let mut soft = HdlcDecoder::new();
        let mut soft_buf = Vec::new();
        let results: Vec<(bool, bool)> = (0..16)
            .map(|_| {
                (
                    matches!(decoder.push_bit(true, &mut buf), Ok(None)),
                    matches!(
                        soft.push_bit_soft(true, 1.0, &mut buf, &mut soft_buf),
                        Ok(None)
                    ),
                )
            })
            .collect();
        assert_eq!(results, vec![(true, true); 16]);
    }

    #[test]
    fn back_to_back_flags_yield_nothing() {
        let mut decoder = HdlcDecoder::new();
        let mut buf = [0u8; 256];

        // Feed several flags in a row.
        for _ in 0..5 {
            let flag: u8 = 0x7E;
            for bit_idx in (0..8).rev() {
                let bit = (flag >> bit_idx) & 1 != 0;
                let result = decoder.push_bit(bit, &mut buf).unwrap();
                assert!(result.is_none(), "unexpected frame from back-to-back flags");
            }
        }
    }

    #[test]
    fn runt_frame_discarded() {
        let mut decoder = HdlcDecoder::new();
        let mut buf = [0u8; 256];

        // Feed opening flag.
        let flag: u8 = 0x7E;
        for bit_idx in (0..8).rev() {
            let bit = (flag >> bit_idx) & 1 != 0;
            let _ = decoder.push_bit(bit, &mut buf);
        }

        // Feed a few data bytes (less than MIN_FRAME_LEN).
        for _ in 0..5 * 8 {
            let _ = decoder.push_bit(false, &mut buf);
        }

        // Feed closing flag.
        for bit_idx in (0..8).rev() {
            let bit = (flag >> bit_idx) & 1 != 0;
            let result = decoder.push_bit(bit, &mut buf).unwrap();
            assert!(result.is_none(), "runt frame should be discarded");
        }
    }

    #[test]
    fn flags_alone_are_no_frame() {
        assert!(matches!(decode_hdlc_bytes(&[0x7E, 0x7E, 0x7E]), Ok(None)));
    }

    fn decode_soft(frame: &[u8], flipped: Option<usize>) -> Option<Bytes> {
        let mut encoded = [0u8; 256];
        let len = crate::hdlc_encode::hdlc_encode(frame, &mut encoded).unwrap();
        let mut decoder = HdlcDecoder::default();
        let mut buf = [0u8; 256];
        let mut soft = Vec::new();
        encoded[..len]
            .iter()
            .flat_map(|&byte| (0..8).rev().map(move |i| (byte >> i) & 1 != 0))
            .enumerate()
            .find_map(|(n, bit)| {
                let weak = Some(n) == flipped;
                decoder
                    .push_bit_soft(
                        bit != weak,
                        if weak { 0.01 } else { 1.0 },
                        &mut buf,
                        &mut soft,
                    )
                    .unwrap()
            })
    }

    #[test]
    fn a_soft_decoded_frame_is_taken_as_it_checks_or_as_chase_corrects_it() {
        let frame = [0x41; 16];
        assert_eq!(decode_soft(&frame, None).as_deref(), Some(&frame[..]));
        assert_eq!(decode_soft(&frame, Some(9)).as_deref(), Some(&frame[..]));
        assert_eq!(decode_soft(&frame[..12], None), None);
    }
}

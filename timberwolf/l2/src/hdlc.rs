//! HDLC decoder: bit-stream to framed byte sequences.
//!
//! Consumes individual bits (MSB-first per byte, matching the over-the-air
//! encoding used by the JS reference encoder). Detects flag sequences,
//! removes bit stuffing, validates FCS, and emits complete frames.

use std::num::NonZeroU32;

use bytes::Bytes;

use crate::fcs::{check_hdlc_fcs, reverse_bits};

/// Minimum valid AX.25 frame length in bytes (addresses + control + FCS).
const MIN_FRAME_LEN: usize = 15;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Opening {
    pub flags: NonZeroU32,
    pub age: u32,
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
    flags: u32,
    age: u32,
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
            flags: 0,
            age: 0,
        }
    }

    pub fn opening(&self) -> Option<Opening> {
        let flags = NonZeroU32::new(self.flags).filter(|_| self.state == State::Receiving)?;
        Some(Opening { flags, age: self.age })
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
        match self.step(bit, buf)? {
            Step::Closed(assembled_len) => Ok(handle_flag(buf, assembled_len)),
            Step::Hunting | Step::Opened | Step::Data | Step::Stuffed => Ok(None),
        }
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
        match self.step(bit, buf).inspect_err(|_| soft_buf.clear())? {
            Step::Opened => soft_buf.clear(),
            // Record confidence for this data bit.
            Step::Data => soft_buf.push(confidence),
            Step::Closed(assembled_len) => {
                return Ok(handle_flag_soft(buf, assembled_len, soft_buf));
            }
            Step::Hunting | Step::Stuffed => {}
        }
        Ok(None)
    }

    // -- internal helpers --

    fn step(&mut self, bit: bool, buf: &mut [u8]) -> Result<Step, HdlcError> {
        self.shift_reg = (self.shift_reg << 1) | u8::from(bit);
        self.age = self.age.saturating_add(1);

        match self.state {
            State::Idle => {
                if self.shift_reg == 0x7E {
                    // Opening flag found — begin receiving.
                    self.begin_receiving(1);
                    return Ok(Step::Opened);
                }
                Ok(Step::Hunting)
            }
            State::Receiving => {
                // Check for flag (six ones bracketed by zeros).
                if self.shift_reg == 0x7E {
                    let assembled_len = self.pos;
                    // Prepare for the next frame (this flag is also a potential opener).
                    self.begin_receiving(self.flags_in_a_row_after(assembled_len));
                    return Ok(Step::Closed(assembled_len));
                }
                self.unstuffed(bit, buf)
            }
        }
    }

    fn unstuffed(&mut self, bit: bool, buf: &mut [u8]) -> Result<Step, HdlcError> {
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
            return Ok(Step::Stuffed);
        } else {
            self.ones_count = 0;
            self.accumulate_bit(0, buf)?;
        }
        Ok(Step::Data)
    }

    fn flags_in_a_row_after(&self, assembled_len: usize) -> u32 {
        if assembled_len == 0 { self.flags.saturating_add(1) } else { 1 }
    }

    /// Transition to receiving state with clean counters.
    fn begin_receiving(&mut self, flags: u32) {
        self.state = State::Receiving;
        self.flags = flags;
        self.age = 0;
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

    /// Reset to idle state.
    fn reset(&mut self) {
        self.state = State::Idle;
        self.flags = 0;
        self.shift_reg = 0;
        self.ones_count = 0;
        self.pos = 0;
        self.current_byte = 0;
        self.bit_pos = 0;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Hunting,
    Opened,
    Data,
    Stuffed,
    Closed(usize),
}

/// Handle detection of a flag byte (0x7E) while receiving.
///
/// If enough data has been assembled and the FCS is valid, return the
/// frame. Otherwise silently discard (runt or bad FCS) and prepare for
/// the next frame — the flag we just saw could be the opening flag of
/// the next frame.
fn handle_flag(buf: &mut [u8], assembled_len: usize) -> Option<Bytes> {
    assembled(buf, assembled_len).and_then(fcs_checked)
}

fn assembled(buf: &mut [u8], assembled_len: usize) -> Option<&mut [u8]> {
    if assembled_len < MIN_FRAME_LEN {
        // Runt frame or back-to-back flags — silently discard.
        return None;
    }

    // The assembled bytes are in MSB-first bit order (bit-reversed from
    // the original AX.25 bytes). Reverse each byte to recover the
    // original frame + FCS.
    let frame = &mut buf[..assembled_len];
    for byte in frame.iter_mut() {
        *byte = reverse_bits(*byte);
    }
    Some(frame)
}

fn fcs_checked(frame: &mut [u8]) -> Option<Bytes> {
    // Validate FCS (last two bytes are FCS in little-endian order).
    if !check_hdlc_fcs(frame) {
        return None;
    }

    // Strip the two FCS bytes.
    let frame_len = frame.len() - 2;
    Some(Bytes::copy_from_slice(&frame[..frame_len]))
}

/// Handle flag with soft-decision chase correction.
fn handle_flag_soft(
    buf: &mut [u8],
    assembled_len: usize,
    soft_buf: &mut Vec<f32>,
) -> Option<Bytes> {
    let frame = assembled(buf, assembled_len).and_then(|frame| {
        // Try normal FCS first.
        fcs_checked(frame).or_else(|| {
            // FCS failed — try chase correction.
            msb_first(soft_buf);
            crate::chase::chase_correct(frame, soft_buf)
        })
    });
    soft_buf.clear();
    frame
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
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn a_zero_is_stuffed_after_five_ones_in_a_row_and_no_sooner() {
        let mut stuffer = Stuffer::default();
        let sent = [true, true, true, true, false, true, true, true, true, true, true];
        let stuffed: Vec<bool> = sent.iter().map(|&bit| stuffer.zero_after(bit)).collect();
        assert_eq!(
            stuffed,
            [false, false, false, false, false, false, false, false, false, true, false]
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
        let bits = [0, 1, 1, 1, 1, 1, 1, 0, 1, 1, 1, 1, 1, 0, 0, 1, 1, 1, 1, 1, 1, 0];
        let mut decoder = HdlcDecoder::new();
        let mut buf = [0u8; 4];

        let steps: Vec<Step> =
            bits.iter().map(|&bit| decoder.step(bit == 1, &mut buf).unwrap()).collect();

        let mut expected = vec![Step::Hunting; 7];
        expected.push(Step::Opened);
        expected.extend([Step::Data; 5]);
        expected.push(Step::Stuffed);
        expected.extend([Step::Data; 7]);
        expected.push(Step::Closed(1));
        assert_eq!(steps, expected);
        assert_eq!(buf[0], 0b1111_1011);
    }

    /// The flag, sent most significant bit first.
    const FLAG: [bool; 8] = [false, true, true, true, true, true, true, false];

    fn in_step(decoder: &HdlcDecoder, stuffer: &Stuffer) -> bool {
        decoder.state == State::Receiving
            && stuffer.ones < 5
            && decoder.ones_count == stuffer.ones
            && decoder.shift_reg.trailing_ones() == u32::from(stuffer.ones)
    }

    /// Every decoder that has heard a stuffer counting `ones` in a row,
    /// with any partly assembled byte and room for one more whole byte in
    /// a buffer of two.
    fn decoders_in_step_with(ones: u8) -> impl Iterator<Item = HdlcDecoder> {
        (0..=u8::MAX)
            .filter(move |shift_reg| shift_reg.trailing_ones() == u32::from(ones))
            .flat_map(|shift_reg| (0..2).map(move |pos| (shift_reg, pos)))
            .flat_map(|(shift_reg, pos)| (0..8).map(move |bit_pos| (shift_reg, pos, bit_pos)))
            .flat_map(move |(shift_reg, pos, bit_pos)| {
                (0..=u8::MAX).map(move |current_byte| HdlcDecoder {
                    shift_reg,
                    ones_count: ones,
                    state: State::Receiving,
                    pos,
                    current_byte,
                    bit_pos,
                    flags: 1,
                    age: 0,
                })
            })
    }

    #[test]
    fn the_opening_flag_puts_the_decoder_in_step_with_a_new_stuffer() {
        let mut decoder = HdlcDecoder::new();
        let mut buf = [0u8; 2];
        let steps: Vec<Step> =
            FLAG.iter().map(|&bit| decoder.step(bit, &mut buf).unwrap()).collect();
        let mut expected = vec![Step::Hunting; 7];
        expected.push(Step::Opened);
        assert_eq!(steps, expected);
        assert!(in_step(&decoder, &Stuffer::default()));
        assert_eq!((decoder.pos, decoder.bit_pos), (0, 0));
    }

    const BEFORE: [u8; 2] = [0xA5, 0x3C];

    fn assert_a_bit_after_ones_keeps_step(ones: u8, start: &HdlcDecoder, bit: bool) {
        let mut stuffer = Stuffer { ones };
        let mut decoder = HdlcDecoder { ..*start };
        let mut buf = BEFORE;
        let mut steps = vec![decoder.step(bit, &mut buf).unwrap()];
        if stuffer.zero_after(bit) {
            steps.push(decoder.step(false, &mut buf).unwrap());
        }

        let state = (ones, start.shift_reg, start.pos, start.bit_pos, start.current_byte, bit);
        let expected_steps =
            if ones == 4 && bit { vec![Step::Data, Step::Stuffed] } else { vec![Step::Data] };
        assert_eq!(steps, expected_steps, "{state:?}");
        assert!(in_step(&decoder, &stuffer), "{state:?}");
        let assembled = start.current_byte << 1 | u8::from(bit);
        let mut after = BEFORE;
        let expected = if start.bit_pos < 7 {
            (start.pos, start.bit_pos + 1, assembled)
        } else {
            after[start.pos] = assembled;
            (start.pos + 1, 0, 0)
        };
        assert_eq!((decoder.pos, decoder.bit_pos, decoder.current_byte), expected, "{state:?}");
        assert_eq!(buf, after, "{state:?}");
    }

    #[test]
    fn a_stuffed_bit_reaches_the_decoder_as_itself_and_keeps_it_in_step() {
        for ones in 0..5 {
            for start in decoders_in_step_with(ones) {
                for bit in [false, true] {
                    assert_a_bit_after_ones_keeps_step(ones, &start, bit);
                }
            }
        }
    }

    #[test]
    fn the_closing_flag_ends_the_frame_with_the_bytes_assembled() {
        for ones in 0..5 {
            for start in decoders_in_step_with(ones).filter(|decoder| decoder.bit_pos == 0) {
                let mut decoder = HdlcDecoder { ..start };
                let mut buf = [0u8; 2];
                let steps: Vec<Step> =
                    FLAG.iter().map(|&bit| decoder.step(bit, &mut buf).unwrap()).collect();
                let mut expected = vec![Step::Data; 7];
                expected.push(Step::Closed(start.pos));
                let state = (ones, start.shift_reg, start.pos, start.current_byte);
                assert_eq!(steps, expected, "{state:?}");
                assert!(in_step(&decoder, &Stuffer::default()), "{state:?}");
                assert_eq!((decoder.pos, decoder.bit_pos), (0, 0), "{state:?}");
            }
        }
    }

    fn msb_first_bits(bytes: &[u8]) -> impl Iterator<Item = bool> + '_ {
        bytes.iter().flat_map(|&byte| (0..8).rev().map(move |bit| byte >> bit & 1 == 1))
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn a_stuffed_frame_between_flags_reaches_the_decoder_as_sent(
            bytes in prop::collection::vec(any::<u8>(), 0..=64),
        ) {
            let mut stuffer = Stuffer::default();
            let mut sent = FLAG.to_vec();
            let mut expected = vec![Step::Hunting; 7];
            expected.push(Step::Opened);
            for bit in msb_first_bits(&bytes) {
                sent.push(bit);
                expected.push(Step::Data);
                if stuffer.zero_after(bit) {
                    sent.push(false);
                    expected.push(Step::Stuffed);
                }
            }
            sent.extend(FLAG);
            expected.extend([Step::Data; 7]);
            expected.push(Step::Closed(bytes.len()));

            let mut decoder = HdlcDecoder::new();
            let mut buf = vec![0u8; bytes.len()];
            let steps: Vec<Step> = sent
                .iter()
                .map(|&bit| decoder.step(bit, &mut buf).unwrap())
                .collect();
            prop_assert_eq!(steps, expected);
            prop_assert_eq!(buf, bytes);
        }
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
                    matches!(soft.push_bit_soft(true, 1.0, &mut buf, &mut soft_buf), Ok(None)),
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

    fn openings(bits: impl IntoIterator<Item = bool>) -> Vec<Option<(u32, u32)>> {
        let mut decoder = HdlcDecoder::new();
        let mut buf = [0u8; 256];
        bits.into_iter()
            .map(|bit| {
                let _ = decoder.push_bit(bit, &mut buf);
                decoder.opening().map(|opening| (opening.flags.get(), opening.age))
            })
            .collect()
    }

    #[test]
    fn a_span_is_opened_by_the_flags_in_a_row_before_it_and_aged_by_the_bits_heard_since() {
        let heard = openings(FLAG.iter().chain(&FLAG).chain(&FLAG).copied().chain([true, false]));
        let mut expected = vec![None; 7];
        expected.push(Some((1, 0)));
        expected.extend((1..8).map(|age| Some((1, age))));
        expected.push(Some((2, 0)));
        expected.extend((1..8).map(|age| Some((2, age))));
        expected.extend([Some((3, 0)), Some((3, 1)), Some((3, 2))]);
        assert_eq!(heard, expected);
    }

    #[test]
    fn a_flag_after_a_whole_byte_opens_a_span_of_one_flag() {
        let bits = FLAG.iter().chain(&FLAG).copied().chain([false; 8]).chain(FLAG);
        assert_eq!(openings(bits).last(), Some(&Some((1, 0))));
    }

    #[test]
    fn no_span_is_open_while_hunting_or_after_an_abort() {
        let heard = openings([true; 3].into_iter().chain(FLAG).chain([true; 7]));
        assert_eq!(heard[..3], [None; 3]);
        assert_eq!(heard.last(), Some(&None));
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
                    .push_bit_soft(bit != weak, if weak { 0.01 } else { 1.0 }, &mut buf, &mut soft)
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

//! HDLC decoder, from a bit stream to frames.
//!
//! The decoder takes one bit at a time. It detects flags, removes bit
//! stuffing, checks the FCS and returns complete frames.

use std::num::NonZeroU32;

use bytes::Bytes;

use crate::chase::chase_correct;
use crate::fcs::check_hdlc_fcs;

/// The fewest assembled bytes, including the FCS, that are checked as a
/// frame. Anything shorter is discarded.
const MIN_FRAME_LEN: usize = 15;

pub(crate) const FLAG: u8 = 0b0111_1110;

const LAST_SIX_BITS: u8 = 0b0011_1111;
const SIX_ONES: u8 = 0b0011_1111;
const FIVE_ONES_AND_A_ZERO: u8 = 0b0011_1110;

const LAST_SEVEN_BITS: u8 = 0b0111_1111;
const SEVEN_ONES: u8 = 0b0111_1111;

const IDLE_LINE: u8 = 0b1111_1111;
const ONES_FORGOTTEN: u8 = 0b0000_0000;

const FLAG_BITS_TAKEN_AS_DATA: usize = 6;

/// Errors produced by the HDLC decoder and encoder.
#[derive(Debug, Clone, thiserror::Error)]
pub enum HdlcError {
    /// Seven or more consecutive ones, which is the abort sequence.
    #[error("HDLC abort: 7+ consecutive ones")]
    Abort,

    /// The assembled frame does not fit in the caller's buffer.
    #[error("frame exceeds buffer capacity ({capacity} bytes)")]
    Overflow { capacity: usize },

    /// The encoder's output buffer is too small.
    #[error("encode buffer too small: need {needed}, have {available}")]
    EncodeBufTooSmall { needed: usize, available: usize },
}

/// Bit stuffing for transmission. A zero is inserted after every five
/// consecutive ones, so that the six ones of a flag never appear inside a
/// frame.
#[derive(Debug, Default)]
pub(crate) struct Stuffer {
    /// The number of consecutive ones sent since the last zero, whether
    /// that zero was data or stuffed.
    ones: u8,
}

impl Stuffer {
    /// Counts `bit` as sent, and returns whether a stuffed zero must follow
    /// it.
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

struct Frame {
    opening: Opening,
    data_bits: usize,
    octet: u8,
}

impl Frame {
    fn opened_by(flags: NonZeroU32) -> Self {
        Self { opening: Opening { flags, age: 0 }, data_bits: 0, octet: 0 }
    }

    fn push_data(&mut self, bit: bool, buf: &mut [u8]) -> Result<(), HdlcError> {
        self.octet = self.octet >> 1 | u8::from(bit) << 7;
        self.data_bits += 1;
        if self.data_bits.is_multiple_of(8) {
            let capacity = buf.len();
            let next =
                buf.get_mut(self.data_bits / 8 - 1).ok_or(HdlcError::Overflow { capacity })?;
            *next = self.octet;
        }
        Ok(())
    }

    fn is_empty(&self) -> bool {
        self.data_bits == FLAG_BITS_TAKEN_AS_DATA
    }

    fn checkable_len(&self) -> Option<usize> {
        let len = self.data_bits / 8;
        let octet_aligned = self.data_bits % 8 == FLAG_BITS_TAKEN_AS_DATA;
        if octet_aligned && len >= MIN_FRAME_LEN { Some(len) } else { None }
    }
}

enum Received {
    Flag { frame_len: Option<usize> },
    Data,
    NotData,
}

/// Bit-level HDLC decoder.
///
/// Feed bits one at a time via [`push_bit`](HdlcDecoder::push_bit), in the
/// order in which they were transmitted. It returns `Ok(Some(bytes))` when
/// a complete frame with a valid FCS has been assembled.
pub struct HdlcDecoder {
    last_bits: u8,
    frame: Option<Frame>,
}

impl HdlcDecoder {
    /// Create a new decoder in the idle state.
    pub fn new() -> Self {
        Self { last_bits: IDLE_LINE, frame: None }
    }

    pub fn opening(&self) -> Option<Opening> {
        self.frame.as_ref().map(|frame| frame.opening)
    }

    /// Feed one bit into the decoder.
    ///
    /// # Arguments
    /// * `bit` — the next bit, in the order of transmission.
    /// * `buf` — caller-owned assembly buffer. A complete frame is copied out
    ///   as `Bytes` before resetting, so the buffer can be reused.
    ///
    /// # Returns
    /// * `Ok(Some(bytes))` — a complete, FCS-valid frame (without FCS bytes).
    /// * `Ok(None)` — no complete frame yet; keep feeding bits.
    /// * `Err(HdlcError)` — abort detected or buffer overflow.
    pub fn push_bit(&mut self, bit: bool, buf: &mut [u8]) -> Result<Option<Bytes>, HdlcError> {
        let Received::Flag { frame_len: Some(len) } = self.receive(bit, buf)? else {
            return Ok(None);
        };
        Ok(checked(&buf[..len]))
    }

    /// Feed one soft bit.
    ///
    /// This works like `push_bit`, but also records each data bit's
    /// confidence in `soft_buf`. If a complete frame fails its FCS, chase
    /// correction is attempted with the recorded confidences, and a
    /// corrected frame is returned as `Ok(Some(frame))`.
    pub fn push_bit_soft(
        &mut self,
        bit: bool,
        confidence: f32,
        buf: &mut [u8],
        soft_buf: &mut Vec<f32>,
    ) -> Result<Option<Bytes>, HdlcError> {
        match self.receive(bit, buf)? {
            Received::Flag { frame_len } => {
                let decoded =
                    frame_len.and_then(|len| checked_or_corrected(&mut buf[..len], soft_buf));
                soft_buf.clear();
                Ok(decoded)
            }
            Received::Data => {
                soft_buf.push(confidence);
                Ok(None)
            }
            Received::NotData => Ok(None),
        }
    }

    fn receive(&mut self, bit: bool, buf: &mut [u8]) -> Result<Received, HdlcError> {
        self.last_bits = self.last_bits << 1 | u8::from(bit);
        if self.last_bits == FLAG {
            let ended = self.open_frame();
            return Ok(Received::Flag { frame_len: ended.and_then(|frame| frame.checkable_len()) });
        }
        let Some(frame) = &mut self.frame else {
            return Ok(Received::NotData);
        };
        frame.opening.age = frame.opening.age.saturating_add(1);
        if self.last_bits & LAST_SEVEN_BITS == SEVEN_ONES {
            self.last_bits = ONES_FORGOTTEN;
            self.frame = None;
            return Err(HdlcError::Abort);
        }
        if matches!(self.last_bits & LAST_SIX_BITS, SIX_ONES | FIVE_ONES_AND_A_ZERO) {
            return Ok(Received::NotData);
        }
        if let Err(overflow) = frame.push_data(bit, buf) {
            self.frame = None;
            return Err(overflow);
        }
        Ok(Received::Data)
    }

    fn open_frame(&mut self) -> Option<Frame> {
        let flags = match &self.frame {
            Some(frame) if frame.is_empty() => frame.opening.flags.saturating_add(1),
            _ => NonZeroU32::MIN,
        };
        self.frame.replace(Frame::opened_by(flags))
    }
}

fn checked(frame_with_fcs: &[u8]) -> Option<Bytes> {
    let (frame, _fcs) = frame_with_fcs.split_last_chunk::<2>()?;
    if check_hdlc_fcs(frame_with_fcs) { Some(Bytes::copy_from_slice(frame)) } else { None }
}

fn checked_or_corrected(frame_with_fcs: &mut [u8], confidences: &mut [f32]) -> Option<Bytes> {
    checked(frame_with_fcs).or_else(|| {
        for octet in confidences.as_chunks_mut::<8>().0 {
            octet.reverse();
        }
        chase_correct(frame_with_fcs, confidences)
    })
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

    /// The flag, in the order its bits are sent.
    const FLAG: [bool; 8] = [false, true, true, true, true, true, true, false];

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
            // Zeros need no bit stuffing.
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
        let outcomes: String = crate::bits::msb_first(&line)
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
        crate::bits::msb_first(&encoded[..len]).enumerate().find_map(|(n, bit)| {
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

    fn stuffed(octets: &[u8]) -> Vec<bool> {
        let fcs = crate::fcs::X25.checksum(octets).to_le_bytes();
        let mut stuffer = Stuffer::default();
        let mut bits = Vec::new();
        for bit in crate::bits::lsb_first(octets).chain(crate::bits::lsb_first(&fcs)) {
            bits.push(bit);
            if stuffer.zero_after(bit) {
                bits.push(false);
            }
        }
        bits
    }

    fn framed(octets: &[u8]) -> Vec<bool> {
        [&FLAG[..], &stuffed(octets), &FLAG].concat()
    }

    fn receive_hard(bits: &[bool]) -> Vec<Vec<u8>> {
        let mut decoder = HdlcDecoder::new();
        let mut buf = [0; 512];
        bits.iter()
            .filter_map(|&bit| decoder.push_bit(bit, &mut buf).unwrap())
            .map(|frame| frame.to_vec())
            .collect()
    }

    fn receive_soft(bits: &[bool], weak: Option<usize>) -> Vec<Vec<u8>> {
        let mut decoder = HdlcDecoder::new();
        let mut buf = [0; 512];
        let mut soft_buf = Vec::new();
        bits.iter()
            .enumerate()
            .filter_map(|(index, &bit)| {
                let confidence = if Some(index) == weak { 0.01 } else { 1.0 };
                decoder.push_bit_soft(bit, confidence, &mut buf, &mut soft_buf).unwrap()
            })
            .map(|frame| frame.to_vec())
            .collect()
    }

    fn a_run_of_ones_ending_at_every_bit_of_an_octet_is_data(ones: usize) {
        const OCTET: usize = 5;
        for last in 0..8 {
            let mut octets = [0; 16];
            let end = OCTET * 8 + last;
            for bit in end + 1 - ones..=end {
                octets[bit / 8] |= 1 << (bit % 8);
            }
            assert_eq!(receive_hard(&framed(&octets)), [octets], "ending at bit {last}");
            assert_eq!(receive_soft(&framed(&octets), None), [octets], "ending at bit {last}");
        }
    }

    #[test]
    fn zeros_alone_are_data() {
        a_run_of_ones_ending_at_every_bit_of_an_octet_is_data(0);
    }

    #[test]
    fn a_single_one_is_data_at_every_bit_of_an_octet() {
        a_run_of_ones_ending_at_every_bit_of_an_octet_is_data(1);
    }

    #[test]
    fn two_ones_are_data_at_every_bit_of_an_octet() {
        a_run_of_ones_ending_at_every_bit_of_an_octet_is_data(2);
    }

    #[test]
    fn three_ones_are_data_at_every_bit_of_an_octet() {
        a_run_of_ones_ending_at_every_bit_of_an_octet_is_data(3);
    }

    #[test]
    fn four_ones_are_data_at_every_bit_of_an_octet() {
        a_run_of_ones_ending_at_every_bit_of_an_octet_is_data(4);
    }

    #[test]
    fn five_ones_are_data_at_every_bit_of_an_octet_and_the_zero_stuffed_after_them_is_not() {
        a_run_of_ones_ending_at_every_bit_of_an_octet_is_data(5);
    }

    fn frame_whose_fcs_ends_in(ones: u32) -> [u8; 16] {
        (0..=u16::MAX)
            .map(|last| {
                let mut octets = [0x41; 16];
                octets[14..].copy_from_slice(&last.to_be_bytes());
                octets
            })
            .find(|octets| crate::fcs::X25.checksum(octets).leading_ones() == ones)
            .unwrap()
    }

    fn the_flag_after_a_run_of_ones_ends_the_frame(ones: u32) {
        let octets = frame_whose_fcs_ends_in(ones);
        assert_eq!(receive_hard(&framed(&octets)), [octets]);
        assert_eq!(receive_soft(&framed(&octets), None), [octets]);
    }

    #[test]
    fn the_flag_after_a_zero_ends_the_frame() {
        the_flag_after_a_run_of_ones_ends_the_frame(0);
    }

    #[test]
    fn the_flag_after_a_single_one_ends_the_frame() {
        the_flag_after_a_run_of_ones_ends_the_frame(1);
    }

    #[test]
    fn the_flag_after_two_ones_ends_the_frame() {
        the_flag_after_a_run_of_ones_ends_the_frame(2);
    }

    #[test]
    fn the_flag_after_three_ones_ends_the_frame() {
        the_flag_after_a_run_of_ones_ends_the_frame(3);
    }

    #[test]
    fn the_flag_after_four_ones_ends_the_frame() {
        the_flag_after_a_run_of_ones_ends_the_frame(4);
    }

    #[test]
    fn the_flag_after_five_ones_and_their_stuffed_zero_ends_the_frame() {
        the_flag_after_a_run_of_ones_ends_the_frame(5);
    }

    #[test]
    fn two_frames_may_share_the_flag_between_them() {
        let (first, second) = ([0x41; 16], [0x82; 20]);
        let bits = [&framed(&first)[..], &stuffed(&second), &FLAG].concat();
        assert_eq!(receive_hard(&bits), [&first[..], &second]);
        assert_eq!(receive_soft(&bits, None), [&first[..], &second]);
    }

    #[test]
    fn a_frame_that_is_not_a_whole_number_of_octets_is_discarded() {
        let bits = [&FLAG[..], &stuffed(&[0x41; 16]), &[false], &FLAG].concat();
        assert_eq!(receive_hard(&bits), Vec::<Vec<u8>>::new());
        assert_eq!(receive_soft(&bits, None), Vec::<Vec<u8>>::new());
    }

    #[test]
    fn the_flag_that_ends_a_discarded_frame_opens_the_next() {
        let next = [0x82; 20];
        let discarded = [&FLAG[..], &stuffed(&[0x41; 16]), &[false]].concat();
        let bits = [discarded, framed(&next)].concat();
        assert_eq!(receive_hard(&bits), [next]);
        assert_eq!(receive_soft(&bits, None), [next]);
    }

    #[test]
    fn six_ones_and_a_zero_with_no_zero_before_them_are_no_flag() {
        assert_eq!(openings(FLAG[1..].iter().copied()), [None; 7]);
        assert_eq!(receive_hard(&framed(&[0x41; 16])[1..]), Vec::<Vec<u8>>::new());
    }

    #[test]
    fn a_frame_may_fill_the_buffer_with_its_fcs_but_not_exceed_it() {
        let octets = [0x41; 16];
        let mut decoder = HdlcDecoder::new();
        let mut buf = [0; 18];
        let frames: Vec<Bytes> = framed(&octets)
            .into_iter()
            .filter_map(|bit| decoder.push_bit(bit, &mut buf).unwrap())
            .collect();
        assert_eq!(frames, [&octets[..]]);

        let mut decoder = HdlcDecoder::new();
        let refused: Vec<(usize, String)> = framed(&octets)
            .into_iter()
            .enumerate()
            .filter_map(|(index, bit)| {
                let error = decoder.push_bit(bit, &mut buf[..17]).err()?;
                Some((index, error.to_string()))
            })
            .collect();
        let last_data_bit = FLAG.len() + stuffed(&octets).len() - 1;
        assert_eq!(
            refused,
            [(last_data_bit, "frame exceeds buffer capacity (17 bytes)".to_string())]
        );
    }

    #[test]
    fn the_least_certain_bit_is_corrected_wherever_it_is_in_the_frame() {
        let octets = [0x41; 16];
        for wrong in FLAG.len()..FLAG.len() + octets.len() * 8 {
            let mut bits = framed(&octets);
            bits[wrong] = !bits[wrong];
            assert_eq!(receive_soft(&bits, Some(wrong)), [octets], "bit {wrong}");
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn any_octets_of_a_frames_length_are_received_as_sent(
            octets in prop::collection::vec(any::<u8>(), MIN_FRAME_LEN - 2..=400),
        ) {
            let bits = framed(&octets);
            prop_assert_eq!(receive_hard(&bits), std::slice::from_ref(&octets));
            prop_assert_eq!(receive_soft(&bits, None), std::slice::from_ref(&octets));
        }
    }
}

//! Chase decoder: soft-decision error correction for HDLC frames.
//!
//! When an HDLC frame fails FCS, flips the least-confident bits in the
//! assembled frame bytes and retries FCS. This recovers frames with
//! 1-3 bit errors at low-confidence positions.
//!
//! Works at the byte level (after HDLC destuffing), not the bit level.

use bytes::Bytes;

use crate::fcs::check_hdlc_fcs;

/// Maximum number of bit positions to try flipping.
const MAX_CHASE_BITS: usize = 3;

/// How far a bit's soft magnitude says it can be trusted.  A magnitude
/// that is not finite came from a sample that was not audio, so it is
/// trusted least of all.
pub(crate) fn reliability(magnitude: f32) -> f32 {
    if magnitude.is_finite() {
        magnitude
    } else {
        0.0
    }
}

/// Attempt to correct a frame that failed FCS validation.
///
/// `frame_with_fcs` is the assembled bytes (after HDLC destuffing and
/// bit-reversal) including the 2-byte FCS. `soft_magnitudes` are the
/// confidence values for each bit in order (MSB-first per assembled byte,
/// matching the HDLC decoder's assembly order), length should be
/// `frame_with_fcs.len() * 8`.
///
/// Returns `Some(frame_bytes)` (without FCS) if correction succeeds.
pub fn chase_correct(frame_with_fcs: &mut [u8], soft_magnitudes: &[f32]) -> Option<Bytes> {
    let total_bits = frame_with_fcs.len() * 8;
    if soft_magnitudes.len() < total_bits || frame_with_fcs.len() < 3 {
        return None;
    }

    // Already valid?
    if check_hdlc_fcs(frame_with_fcs) {
        let frame_len = frame_with_fcs.len() - 2;
        return Some(Bytes::copy_from_slice(&frame_with_fcs[..frame_len]));
    }

    // Find the K least-confident bit positions.
    let mut indexed: Vec<(usize, f32)> = soft_magnitudes[..total_bits]
        .iter()
        .enumerate()
        .map(|(i, &c)| (i, reliability(c)))
        .collect();
    indexed.sort_by(|a, b| a.1.total_cmp(&b.1));

    let k = MAX_CHASE_BITS.min(indexed.len());
    let weak_positions: Vec<usize> = indexed[..k].iter().map(|&(i, _)| i).collect();

    // Try all 2^k - 1 non-trivial combinations.
    for mask in 1..(1u32 << k) {
        // Flip bits.
        for (j, &pos) in weak_positions.iter().enumerate() {
            if mask & (1 << j) != 0 {
                let byte_idx = pos / 8;
                let bit_idx = 7 - (pos % 8); // MSB-first within byte
                frame_with_fcs[byte_idx] ^= 1 << bit_idx;
            }
        }

        // Check FCS.
        if check_hdlc_fcs(frame_with_fcs) {
            let frame_len = frame_with_fcs.len() - 2;
            return Some(Bytes::copy_from_slice(&frame_with_fcs[..frame_len]));
        }

        // Undo flips for next iteration.
        for (j, &pos) in weak_positions.iter().enumerate() {
            if mask & (1 << j) != 0 {
                let byte_idx = pos / 8;
                let bit_idx = 7 - (pos % 8);
                frame_with_fcs[byte_idx] ^= 1 << bit_idx;
            }
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fcs::crc16_hdlc;

    /// Build a frame with valid FCS appended.
    fn make_frame_with_fcs(payload: &[u8]) -> Vec<u8> {
        let mut frame = payload.to_vec();
        let crc = crc16_hdlc(payload);
        frame.push(crc as u8);
        frame.push((crc >> 8) as u8);
        frame
    }

    #[test]
    fn already_valid_passes_through() {
        let mut frame = make_frame_with_fcs(&[0xAA; 20]);
        let soft = vec![1.0f32; frame.len() * 8];
        let result = chase_correct(&mut frame, &soft);
        assert!(result.is_some());
        assert_eq!(result.unwrap().as_ref(), &[0xAA; 20]);
    }

    #[test]
    fn corrects_single_bit_error() {
        let original = vec![0xAA; 20];
        let mut frame = make_frame_with_fcs(&original);
        let total_bits = frame.len() * 8;

        // Flip bit 42 in the frame data.
        let flip_pos = 42;
        let byte_idx = flip_pos / 8;
        let bit_idx = 7 - (flip_pos % 8);
        frame[byte_idx] ^= 1 << bit_idx;

        // Soft magnitudes: the flipped bit has low confidence.
        let mut soft = vec![1.0f32; total_bits];
        soft[flip_pos] = 0.01;

        let result = chase_correct(&mut frame, &soft);
        assert!(result.is_some(), "Should correct single-bit error");
        assert_eq!(result.unwrap().as_ref(), &original[..]);
    }

    #[test]
    fn corrects_two_bit_errors() {
        let original = vec![0x55; 25];
        let mut frame = make_frame_with_fcs(&original);
        let total_bits = frame.len() * 8;

        // Flip two bits.
        let flip1 = 10;
        let flip2 = 80;
        frame[flip1 / 8] ^= 1 << (7 - flip1 % 8);
        frame[flip2 / 8] ^= 1 << (7 - flip2 % 8);

        let mut soft = vec![1.0f32; total_bits];
        soft[flip1] = 0.02;
        soft[flip2] = 0.03;

        let result = chase_correct(&mut frame, &soft);
        assert!(result.is_some(), "Should correct two-bit error");
        assert_eq!(result.unwrap().as_ref(), &original[..]);
    }

    #[test]
    fn corrects_three_bit_errors() {
        let original = vec![0x55; 25];
        let mut frame = make_frame_with_fcs(&original);
        frame[1] ^= 0x20;
        frame[10] ^= 0x01;
        frame[26] ^= 0x80;

        let mut soft = vec![1.0f32; frame.len() * 8];
        soft[10] = 0.02;
        soft[87] = 0.03;
        soft[208] = 0.04;

        let result = chase_correct(&mut frame, &soft);
        assert_eq!(result.as_deref(), Some(&original[..]));
    }

    #[test]
    fn a_wrong_bit_with_a_nan_magnitude_is_the_first_flipped() {
        let original = vec![0xAA; 20];
        let mut frame = make_frame_with_fcs(&original);
        let total_bits = frame.len() * 8;

        let flip_pos = 42;
        frame[flip_pos / 8] ^= 1 << (7 - flip_pos % 8);

        let mut soft = vec![1.0f32; total_bits];
        soft[flip_pos] = f32::NAN;

        let result = chase_correct(&mut frame, &soft);
        assert_eq!(result.as_deref(), Some(&original[..]));
    }

    #[test]
    fn fails_on_high_confidence_errors() {
        let original = vec![0xAA; 20];
        let mut frame = make_frame_with_fcs(&original);
        let total_bits = frame.len() * 8;

        // Flip a bit but mark it HIGH confidence.
        let flip_pos = 42;
        frame[flip_pos / 8] ^= 1 << (7 - flip_pos % 8);

        // All high confidence — chase won't try the right position.
        let soft = vec![1.0f32; total_bits];

        let corrupted = frame.clone();
        let result = chase_correct(&mut frame, &soft);
        // The point is: if the error is NOT in the weakest K bits, it fails.
        // With all equal confidence, it picks the first K indices, which
        // may not include position 42.
        assert_eq!(result, None);
        assert_eq!(frame, corrupted);
    }

    #[test]
    fn too_few_bytes_or_magnitudes_are_not_corrected() {
        assert_eq!(chase_correct(&mut [0x00, 0x00], &[1.0; 16]), None);
        assert_eq!(
            chase_correct(&mut make_frame_with_fcs(&[0xAA; 20]), &[1.0; 8]),
            None
        );
    }
}

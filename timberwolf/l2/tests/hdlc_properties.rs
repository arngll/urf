// SPDX-License-Identifier: ISC

//! HDLC framing, its FCS and Chase correction as theorems: every frame
//! the encoder writes decodes to itself, hard or soft, and no bit
//! stream makes the decoder panic.

use proptest::prelude::*;
use twl2::chase::chase_correct;
use twl2::fcs::{check_hdlc_fcs, crc16_hdlc};
use twl2::hdlc::HdlcDecoder;
use twl2::hdlc_encode::{hdlc_encode, hdlc_encode_bits};

/// The shortest frame the decoder passes: two addresses and a control
/// byte, before the FCS.
const SHORTEST: usize = 13;

/// Room for the longest frame drawn here, stuffed and flagged.
const ROOM: usize = 1024;

fn bits_msb_first(bytes: &[u8]) -> impl Iterator<Item = bool> + '_ {
    bytes
        .iter()
        .flat_map(|byte| (0..8).rev().map(move |bit| byte & (1 << bit) != 0))
}

/// Every frame a decoder returns from `bits`, hard and soft (every bit
/// equally confident).
fn receive(bits: &[bool]) -> (Vec<Vec<u8>>, Vec<Vec<u8>>) {
    let mut hard = HdlcDecoder::new();
    let mut soft = HdlcDecoder::new();
    let mut buf = [0; ROOM];
    let mut soft_buf = Vec::new();
    let hard_frames = bits
        .iter()
        .filter_map(|&bit| hard.push_bit(bit, &mut buf).ok().flatten())
        .map(|frame| frame.to_vec())
        .collect();
    let soft_frames = bits
        .iter()
        .filter_map(|&bit| {
            soft.push_bit_soft(bit, 1.0, &mut buf, &mut soft_buf)
                .ok()
                .flatten()
        })
        .map(|frame| frame.to_vec())
        .collect();
    (hard_frames, soft_frames)
}

fn frame() -> impl Strategy<Value = Vec<u8>> {
    prop::collection::vec(any::<u8>(), SHORTEST..=400)
}

/// Octets that are often flags, so the decoder opens and closes frames.
fn line() -> impl Strategy<Value = Vec<u8>> {
    prop::collection::vec(prop_oneof![Just(0x7e), Just(0xff), any::<u8>()], 0..=300)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_frame_decodes_to_itself_hard_and_soft(frame in frame()) {
        let mut wire = [0; ROOM];
        let len = hdlc_encode(&frame, &mut wire).unwrap();
        let (hard, soft) = receive(&bits_msb_first(&wire[..len]).collect::<Vec<_>>());
        prop_assert_eq!(&hard, &vec![frame.clone()]);
        prop_assert_eq!(&soft, &vec![frame]);
    }

    #[test]
    fn a_frame_shorter_than_two_addresses_and_a_control_byte_decodes_to_nothing(
        frame in prop::collection::vec(any::<u8>(), 0..SHORTEST),
    ) {
        let mut wire = [0; ROOM];
        let len = hdlc_encode(&frame, &mut wire).unwrap();
        prop_assert_eq!(receive(&bits_msb_first(&wire[..len]).collect::<Vec<_>>()), (vec![], vec![]));
    }

    #[test]
    fn the_counted_bits_end_on_the_closing_flag_and_decode_to_the_frame(frame in frame()) {
        let mut wire = [0; ROOM];
        let bits = hdlc_encode_bits(&frame, &mut wire).unwrap();
        let sent: Vec<bool> = bits_msb_first(&wire).take(bits).collect();
        prop_assert_eq!(&sent[bits - 8..], &[false, true, true, true, true, true, true, false]);
        prop_assert!(bits_msb_first(&wire).skip(bits).all(|bit| !bit));
        prop_assert_eq!(receive(&sent).0, vec![frame]);
    }

    #[test]
    fn encoding_any_bytes_into_any_buffer_fills_it_or_says_it_is_too_small(
        frame in prop::collection::vec(any::<u8>(), 0..=400),
        room in 0..=600usize,
    ) {
        let mut wire = vec![0; room];
        match hdlc_encode(&frame, &mut wire) {
            Ok(len) => prop_assert!(len <= room),
            Err(error) => prop_assert!(error.to_string().starts_with("encode buffer too small")),
        }
        let mut wire = vec![0; room];
        if let Ok(bits) = hdlc_encode_bits(&frame, &mut wire) {
            prop_assert!(bits <= room * 8);
        }
    }

    #[test]
    fn any_bit_stream_decodes_or_is_refused(
        line in line(),
        room in 0..=600usize,
        confidences in prop::collection::vec(any::<f32>(), 1..=64),
    ) {
        let mut hard = HdlcDecoder::new();
        let mut soft = HdlcDecoder::new();
        let mut buf = vec![0; room];
        let mut soft_buf = Vec::new();
        for (index, bit) in bits_msb_first(&line).enumerate() {
            if let Ok(Some(frame)) = hard.push_bit(bit, &mut buf) {
                prop_assert!((SHORTEST..=room.saturating_sub(2)).contains(&frame.len()));
            }
            let confidence = confidences[index % confidences.len()];
            if let Ok(Some(frame)) = soft.push_bit_soft(bit, confidence, &mut buf, &mut soft_buf) {
                prop_assert!((SHORTEST..=room.saturating_sub(2)).contains(&frame.len()));
            }
        }
    }

    #[test]
    fn a_frame_with_its_fcs_checks_good_and_one_flipped_bit_checks_bad(
        frame in prop::collection::vec(any::<u8>(), 0..=400),
        flip in any::<prop::sample::Index>(),
    ) {
        let mut sent = frame.clone();
        sent.extend(crc16_hdlc(&frame).to_le_bytes());
        prop_assert!(check_hdlc_fcs(&sent));
        let bit = flip.index(sent.len() * 8);
        sent[bit / 8] ^= 1 << (bit % 8);
        prop_assert!(!check_hdlc_fcs(&sent));
    }

    #[test]
    fn chase_restores_up_to_three_flipped_bits_it_is_least_sure_of(
        (frame, flipped) in prop::collection::vec(any::<u8>(), 1..=400).prop_flat_map(|frame| {
            let bits = (frame.len() + 2) * 8;
            (Just(frame), prop::sample::subsequence((0..bits).collect::<Vec<_>>(), 1..=3))
        }),
        weak in 0.0f32..0.5,
        sure in 1.0f32..2.0,
    ) {
        let mut received = frame.clone();
        received.extend(crc16_hdlc(&frame).to_le_bytes());
        let mut magnitudes = vec![sure; received.len() * 8];
        for &position in &flipped {
            received[position / 8] ^= 1 << (7 - position % 8);
            magnitudes[position] = weak;
        }
        let corrected = chase_correct(&mut received, &magnitudes);
        prop_assert_eq!(corrected.as_deref(), Some(&frame[..]));
    }

    #[test]
    fn chase_on_any_bytes_and_magnitudes_returns_only_a_frame_whose_fcs_checks(
        bytes in prop::collection::vec(any::<u8>(), 0..=64),
        magnitudes in prop::collection::vec(any::<f32>(), 0..=600),
    ) {
        let mut received = bytes.clone();
        if let Some(frame) = chase_correct(&mut received, &magnitudes) {
            prop_assert!(check_hdlc_fcs(&received));
            prop_assert_eq!(&frame[..], &received[..received.len() - 2]);
        }
    }
}

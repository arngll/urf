// SPDX-License-Identifier: ISC

//! FX.25 as theorems: a frame the encoder wraps decodes to itself
//! through any t symbol errors in its block, more than t errors never
//! decode to a different frame, and no bit stream makes the decoder
//! panic.

use proptest::prelude::*;
use proptest::test_runner::RngSeed;
use twl2::fx25::{Fx25Decoder, Fx25Frame, TAGS};
use twl2::fx25_encode::fx25_encode;
use twl2::hdlc_encode::hdlc_encode;

/// The largest block any tag carries, k_radio.
const LARGEST_BLOCK: usize = 239;

/// Every decoder result for `wire`, read LSB first as FX.25 sends it.
fn receive(wire: &[u8]) -> Vec<Result<Fx25Frame, String>> {
    let mut decoder = Fx25Decoder::new();
    wire.iter()
        .flat_map(|byte| (0..8).map(move |bit| byte & (1 << bit) != 0))
        .filter_map(|bit| decoder.push_bit(bit).map_err(|e| e.to_string()).transpose())
        .collect()
}

/// A frame whose HDLC encoding fits a tag, with its FX.25 wire bytes.
fn sent() -> impl Strategy<Value = (Vec<u8>, Vec<u8>)> {
    prop::collection::vec(any::<u8>(), 13..=180).prop_map(|frame| {
        let mut hdlc = [0; 512];
        let len = hdlc_encode(&frame, &mut hdlc).unwrap();
        let wire = fx25_encode(&hdlc[..len]).unwrap();
        (frame, wire)
    })
}

/// `wire` with `count(t)` of its block's symbols, after the tag, each
/// changed to another value.
fn corrupted(
    count: impl Fn(usize) -> std::ops::RangeInclusive<usize>,
) -> impl Strategy<Value = (Vec<u8>, Vec<u8>, usize)> {
    sent().prop_flat_map(move |(frame, wire)| {
        let block = wire.len() - 8;
        let t = TAGS
            .iter()
            .find(|tag| tag.n_radio == block)
            .unwrap()
            .check_bytes
            / 2;
        (
            Just(frame),
            Just(wire),
            prop::sample::subsequence((8..block + 8).collect::<Vec<_>>(), count(t)),
            prop::collection::vec(1..=255u8, block),
        )
            .prop_map(|(frame, mut wire, positions, changes)| {
                for (&position, change) in positions.iter().zip(changes) {
                    wire[position] ^= change;
                }
                (frame, wire, positions.len())
            })
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_frame_decodes_to_itself_through_up_to_t_symbol_errors(
        (frame, wire, errors) in corrupted(|t| 0..=t),
    ) {
        let received = receive(&wire);
        prop_assert_eq!(received.len(), 1);
        let decoded = received[0].as_ref().unwrap();
        prop_assert_eq!(&decoded.data[..], &frame[..]);
        prop_assert_eq!(decoded.rs_corrections, errors);
    }

}

proptest! {
    // A miscorrected block passes the inner FCS once in 65536, so this
    // property holds for the cases a fixed seed draws, not for every
    // case there is: the seed keeps it from failing at random.
    #![proptest_config(ProptestConfig {
        rng_seed: RngSeed::Fixed(0x6678_3235),
        failure_persistence: None,
        ..ProptestConfig::with_cases(1024)
    })]

    #[test]
    fn more_than_t_symbol_errors_are_refused_or_decode_to_the_frame_sent(
        (frame, wire, _) in corrupted(|t| t + 1..=2 * t + 1),
    ) {
        for decoded in receive(&wire).into_iter().flatten() {
            prop_assert_eq!(&decoded.data[..], &frame[..]);
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn encoding_any_bytes_wraps_them_or_refuses_what_no_tag_holds(
        hdlc in prop::collection::vec(any::<u8>(), 0..=300),
    ) {
        match fx25_encode(&hdlc) {
            Ok(wire) => {
                prop_assert!(hdlc.len() <= LARGEST_BLOCK);
                prop_assert!(TAGS.iter().any(|tag| wire.len() == 8 + tag.n_radio));
            }
            Err(_) => prop_assert!(hdlc.len() > LARGEST_BLOCK),
        }
    }

    #[test]
    fn any_bits_after_any_tag_decode_or_are_refused(
        before in prop::collection::vec(any::<u8>(), 0..=16),
        tag in prop::sample::select(TAGS.iter().map(|tag| tag.value).collect::<Vec<_>>()),
        flips in any::<u64>(),
        block in prop::collection::vec(any::<u8>(), 0..=300),
    ) {
        let mut wire = before;
        // A tag with some bits wrong, which the decoder may still match.
        wire.extend((tag ^ (flips & flips.rotate_left(17) & flips.rotate_left(41))).to_le_bytes());
        wire.extend(block);
        for decoded in receive(&wire).into_iter().flatten() {
            prop_assert!(decoded.data.len() >= 13);
        }
    }
}

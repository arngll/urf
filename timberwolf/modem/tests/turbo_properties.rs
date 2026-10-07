// SPDX-License-Identifier: ISC

//! The turbo code as theorems: the iterative decoder returns what the
//! encoder took from a clean channel, and refuses or decodes any soft
//! streams without panicking.

use proptest::collection::SizeRange;
use proptest::prelude::*;
use twmodem::fec::turbo::{bits_to_llr, turbo_decode, turbo_encode};

/// Soft values, the infinities and NaN among them, as proptest's f32
/// draws them.
fn stream(len: impl Into<SizeRange>) -> impl Strategy<Value = Vec<f32>> {
    prop::collection::vec(any::<f32>(), len)
}

/// Three soft streams, as often of one length as of any lengths.
fn streams() -> impl Strategy<Value = (Vec<f32>, Vec<f32>, Vec<f32>)> {
    prop_oneof![
        (0..=128usize).prop_flat_map(|len| (stream(len), stream(len), stream(len))),
        (stream(0..=128), stream(0..=128), stream(0..=128)),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_clean_channel_decodes_to_the_data(
        data in prop::collection::vec(any::<bool>(), 0..=256),
        iterations in 1..=8usize,
    ) {
        let sent = turbo_encode(&data);
        prop_assert_eq!(&sent.systematic, &data);
        let decoded = turbo_decode(
            &bits_to_llr(&sent.systematic),
            &bits_to_llr(&sent.parity1),
            &bits_to_llr(&sent.parity2),
            iterations,
        );
        prop_assert_eq!(decoded, Ok(data));
    }

    #[test]
    fn any_soft_streams_decode_to_one_bit_each_or_are_refused_for_their_lengths(
        (systematic, parity1, parity2) in streams(),
        iterations in 0..=8usize,
    ) {
        match turbo_decode(&systematic, &parity1, &parity2, iterations) {
            Ok(bits) => prop_assert_eq!(bits.len(), systematic.len()),
            Err(mismatch) => prop_assert!(
                parity1.len() != systematic.len() || parity2.len() != systematic.len(),
                "{mismatch}"
            ),
        }
    }
}

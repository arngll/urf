// SPDX-License-Identifier: ISC

//! Properties of the turbo code.  The iterative decoder recovers the
//! encoded data from a clean channel, and it either refuses or decodes any
//! soft streams without panicking.

use proptest::collection::SizeRange;
use proptest::prelude::*;
use twmodem::fec::turbo::{bits_to_llr, turbo_decode, turbo_encode};

/// Generates soft values.  Proptest's f32 includes the infinities and NaN.
fn stream(len: impl Into<SizeRange>) -> impl Strategy<Value = Vec<f32>> {
    prop::collection::vec(any::<f32>(), len)
}

/// Generates three soft streams, which have the same length about half of
/// the time.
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

// SPDX-License-Identifier: ISC

//! The K=7 rate-1/2 convolutional code as theorems: the Viterbi decoder
//! returns what the encoder took from a clean channel at any confidence,
//! corrects any one flipped channel bit, and takes any soft values,
//! however wrong, without panicking.

use proptest::prelude::*;
use twmodem::psk::viterbi::{ConvEncoder, ViterbiDecoder};

/// The zeros that drive the encoder back to state 0: K - 1.
const TAIL: usize = 6;

/// A channel bit's LLR at `confidence`: positive for 0, negative for 1.
fn llr(bit: bool, confidence: f32) -> f32 {
    if bit { -confidence } else { confidence }
}

/// `bits` encoded and flushed, as LLR pairs at `confidence`.
fn channel(bits: &[bool], confidence: f32) -> Vec<(f32, f32)> {
    let mut encoder = ConvEncoder::new();
    let mut pairs = encoder.encode(bits);
    pairs.extend(encoder.flush());
    pairs
        .into_iter()
        .map(|(a, b)| (llr(a, confidence), llr(b, confidence)))
        .collect()
}

fn bits() -> impl Strategy<Value = Vec<bool>> {
    prop::collection::vec(any::<bool>(), 0..=512)
}

fn flushed(bits: &[bool]) -> Vec<bool> {
    bits.iter().copied().chain([false; TAIL]).collect()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn a_clean_channel_decodes_to_the_bits_and_the_tail(
        bits in bits(),
        confidence in 0.01f32..100.0,
    ) {
        let decoded = ViterbiDecoder::new().decode(&channel(&bits, confidence));
        prop_assert_eq!(decoded, flushed(&bits));
    }

    #[test]
    fn one_flipped_channel_bit_is_corrected(
        (bits, flip) in prop::collection::vec(any::<bool>(), 1..=512)
            .prop_flat_map(|bits| { let len = bits.len(); (Just(bits), 0..2 * (len + TAIL)) }),
    ) {
        let mut pairs = channel(&bits, 1.0);
        let pair = &mut pairs[flip / 2];
        if flip % 2 == 0 { pair.0 = -pair.0 } else { pair.1 = -pair.1 }
        prop_assert_eq!(ViterbiDecoder::new().decode(&pairs), flushed(&bits));
    }

    #[test]
    fn any_soft_values_decode_to_one_bit_a_pair(
        // Proptest's f32 includes the infinities and NaN.
        pairs in prop::collection::vec(any::<(f32, f32)>(), 0..=256),
    ) {
        let mut decoder = ViterbiDecoder::new();
        prop_assert_eq!(decoder.decode(&pairs).len(), pairs.len());
        // A decoder is reused across batches.
        prop_assert_eq!(decoder.decode(&pairs).len(), pairs.len());
    }
}

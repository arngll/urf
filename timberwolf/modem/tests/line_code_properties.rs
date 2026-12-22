// SPDX-License-Identifier: ISC

//! Properties of the line codes.  NRZI and the G3RUH scrambler are each
//! undone by their decoder for any bits.  The descrambler's state depends
//! on the bits it receives and not on its own output, so it synchronizes
//! with a stream that it joins late within the 17 bits of its register.

use proptest::prelude::*;
use twmodem::g3ruh::descrambler::{G3ruhDescrambler, G3ruhScrambler};
use twmodem::nrzi::{NrziDecoder, NrziEncoder};

/// The length of the G3RUH register, for x^17 + x^12 + 1.
const REGISTER: usize = 17;

fn bits() -> impl Strategy<Value = Vec<bool>> {
    prop::collection::vec(any::<bool>(), 0..=2048)
}

fn scrambled(bits: &[bool]) -> Vec<bool> {
    let mut scrambler = G3ruhScrambler::new();
    bits.iter().map(|&bit| scrambler.scramble_bit(bit)).collect()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn nrzi_decodes_what_it_encodes(bits in bits()) {
        let mut encoder = NrziEncoder::new();
        let mut decoder = NrziDecoder::new();
        let decoded: Vec<bool> = bits.iter().map(|&bit| decoder.decode(encoder.encode(bit))).collect();
        prop_assert_eq!(decoded, bits);
    }

    #[test]
    fn nrzi_reads_a_one_for_every_symbol_that_repeats_the_last(symbols in bits()) {
        let mut decoder = NrziDecoder::new();
        let decoded: Vec<bool> = symbols.iter().map(|&symbol| decoder.decode(symbol)).collect();
        let repeats: Vec<bool> = std::iter::once(true)
            .chain(symbols.iter().copied())
            .zip(symbols.iter())
            .map(|(last, &symbol)| last == symbol)
            .collect();
        prop_assert_eq!(decoded, repeats);
    }

    #[test]
    fn g3ruh_descrambles_what_it_scrambles(bits in bits()) {
        let mut descrambler = G3ruhDescrambler::new();
        let descrambled: Vec<bool> = scrambled(&bits)
            .into_iter()
            .map(|bit| descrambler.descramble_bit(bit))
            .collect();
        prop_assert_eq!(descrambled, bits);
    }

    #[test]
    fn a_descrambler_joining_late_on_any_bits_locks_within_its_register(
        bits in bits(),
        noise in prop::collection::vec(any::<bool>(), 0..=64),
        joined in any::<prop::sample::Index>(),
    ) {
        let sent = scrambled(&bits);
        let joined = joined.index(sent.len() + 1);
        let mut descrambler = G3ruhDescrambler::new();
        for &bit in &noise {
            descrambler.descramble_bit(bit);
        }
        let descrambled: Vec<bool> = sent[joined..]
            .iter()
            .map(|&bit| descrambler.descramble_bit(bit))
            .collect();
        let locked = REGISTER.min(descrambled.len());
        prop_assert_eq!(&descrambled[locked..], &bits[joined + locked..]);
    }
}

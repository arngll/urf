//! NRZI (Non-Return-to-Zero Inverted) encoder and decoder.
//!
//! AX.25 AFSK 1200 uses NRZI encoding where:
//! - Mark (no frequency transition) = same as previous symbol = data bit 1
//! - Space (frequency transition) = different from previous symbol = data bit 0

/// Decodes NRZI symbols into data bits.
///
/// A mark symbol (true / no transition) produces data bit 1.
/// A space symbol (false / transition) produces data bit 0.
pub struct NrziDecoder {
    last_symbol: bool,
}

impl NrziDecoder {
    pub fn new() -> Self {
        Self { last_symbol: true }
    }

    /// Convert an NRZI symbol to a data bit.
    ///
    /// `symbol == last_symbol` means no transition → mark → 1.
    /// `symbol != last_symbol` means transition → space → 0.
    pub fn decode(&mut self, symbol: bool) -> bool {
        let bit = symbol == self.last_symbol;
        self.last_symbol = symbol;
        bit
    }
}

impl Default for NrziDecoder {
    fn default() -> Self {
        Self::new()
    }
}

/// Encodes data bits into NRZI symbols.
///
/// Data bit 1 → no transition (same symbol as previous).
/// Data bit 0 → transition (flip symbol).
pub struct NrziEncoder {
    last_symbol: bool,
}

impl NrziEncoder {
    pub fn new() -> Self {
        Self { last_symbol: true }
    }

    /// Convert a data bit to an NRZI symbol.
    pub fn encode(&mut self, bit: bool) -> bool {
        if bit {
            // No transition — emit same symbol.
            self.last_symbol
        } else {
            // Transition — flip symbol.
            self.last_symbol = !self.last_symbol;
            self.last_symbol
        }
    }
}

impl Default for NrziEncoder {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn round_trip_encode_decode() {
        let bits = vec![true, false, true, true, false, false, true, false];
        let mut encoder = NrziEncoder::new();
        let mut decoder = NrziDecoder::new();

        let symbols: Vec<bool> = bits.iter().map(|&b| encoder.encode(b)).collect();
        let recovered: Vec<bool> = symbols.iter().map(|&s| decoder.decode(s)).collect();

        assert_eq!(bits, recovered);
    }

    #[test]
    fn known_sequence_all_ones() {
        // All 1s → no transitions → symbol stays the same.
        let mut encoder = NrziEncoder::new();
        let symbols: Vec<bool> = [true; 5].iter().map(|&b| encoder.encode(b)).collect();
        // Starting symbol is true; all ones means no flip.
        assert_eq!(symbols, vec![true, true, true, true, true]);
    }

    #[test]
    fn known_sequence_all_zeros() {
        // All 0s → every bit flips the symbol.
        let mut encoder = NrziEncoder::new();
        let symbols: Vec<bool> = [false; 6].iter().map(|&b| encoder.encode(b)).collect();
        // Start true, flip: false, true, false, true, false, true
        assert_eq!(symbols, vec![false, true, false, true, false, true]);
    }

    #[test]
    fn decode_known_symbols() {
        // Symbols: [true, true, false, false, true]
        // Transitions (same as prev?): T=1, T=1, F=0, T=1, F=0
        // But decoder starts with last_symbol = true.
        // sym=true:  true==true  → 1
        // sym=true:  true==true  → 1
        // sym=false: false==true → false → 0
        // sym=false: false==false→ true  → 1
        // sym=true:  true==false → false → 0
        let mut decoder = NrziDecoder::new();
        let symbols = [true, true, false, false, true];
        let bits: Vec<bool> = symbols.iter().map(|&s| decoder.decode(s)).collect();
        assert_eq!(bits, vec![true, true, false, true, false]);
    }

    #[test]
    fn round_trip_alternating() {
        let bits = vec![false, true, false, true, false, true];
        let mut encoder = NrziEncoder::new();
        let mut decoder = NrziDecoder::new();

        let symbols: Vec<bool> = bits.iter().map(|&b| encoder.encode(b)).collect();
        let recovered: Vec<bool> = symbols.iter().map(|&s| decoder.decode(s)).collect();

        assert_eq!(bits, recovered);
    }

    #[test]
    fn round_trip_long_random_pattern() {
        // Deterministic pseudo-random pattern.
        let bits: Vec<bool> = (0..256).map(|i| (i * 7 + 3) % 11 > 5).collect();
        let mut encoder = NrziEncoder::new();
        let mut decoder = NrziDecoder::new();

        let symbols: Vec<bool> = bits.iter().map(|&b| encoder.encode(b)).collect();
        let recovered: Vec<bool> = symbols.iter().map(|&s| decoder.decode(s)).collect();

        assert_eq!(bits, recovered);
    }

    const STARTS: [bool; 2] = [false, true];

    fn decoded(start: bool, heard: bool, bits: &[bool]) -> Vec<bool> {
        let mut encoder = NrziEncoder { last_symbol: start };
        let mut decoder = NrziDecoder { last_symbol: heard };
        bits.iter()
            .map(|&bit| decoder.decode(encoder.encode(bit)))
            .collect()
    }

    #[test]
    fn a_bit_decodes_to_itself_exactly_when_the_decoder_is_in_step_and_leaves_it_in_step() {
        for (start, heard, bit) in STARTS
            .into_iter()
            .flat_map(|start| STARTS.map(|heard| (start, heard)))
            .flat_map(|(start, heard)| STARTS.map(|bit| (start, heard, bit)))
        {
            let mut encoder = NrziEncoder { last_symbol: start };
            let mut decoder = NrziDecoder { last_symbol: heard };
            let recovered = decoder.decode(encoder.encode(bit));
            assert_eq!(recovered, bit == (start == heard), "{start} {heard} {bit}");
            assert_eq!(
                encoder.last_symbol, decoder.last_symbol,
                "{start} {heard} {bit}"
            );
        }
    }

    #[test]
    fn a_symbol_is_the_last_flipped_by_a_zero_and_kept_by_a_one() {
        for (last, bit) in STARTS
            .into_iter()
            .flat_map(|last| STARTS.map(|bit| (last, bit)))
        {
            let mut encoder = NrziEncoder { last_symbol: last };
            let symbol = encoder.encode(bit);
            assert_eq!(symbol, last ^ !bit, "{last} {bit}");
            assert_eq!(encoder.last_symbol, symbol, "{last} {bit}");
        }
    }

    #[test]
    fn a_decoder_out_of_step_errs_on_the_first_bit() {
        assert_eq!(
            decoded(true, false, &[true, false, true, true, false]),
            [false, false, true, true, false]
        );
    }

    #[test]
    fn an_encoder_starting_at_a_space_flips_for_every_zero() {
        let mut encoder = NrziEncoder { last_symbol: false };
        let symbols: Vec<bool> = [true, false, false, true, false]
            .into_iter()
            .map(|bit| encoder.encode(bit))
            .collect();
        assert_eq!(symbols, [false, true, false, false, true]);
    }

    fn bits() -> impl Strategy<Value = Vec<bool>> {
        prop::collection::vec(any::<bool>(), 1..=2048)
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn decoding_an_encoding_gives_back_every_bit(start: bool, bits in bits()) {
            prop_assert_eq!(decoded(start, start, &bits), bits);
        }

        #[test]
        fn a_decoder_out_of_step_errs_on_the_first_bit_alone(start: bool, heard: bool, bits in bits()) {
            let recovered = decoded(start, heard, &bits);
            prop_assert_eq!(recovered[0], bits[0] == (start == heard));
            prop_assert_eq!(&recovered[1..], &bits[1..]);
        }

        #[test]
        fn a_symbol_flips_once_for_every_zero_sent(start: bool, bits in bits()) {
            let mut encoder = NrziEncoder { last_symbol: start };
            let mut flipped = start;
            for bit in bits {
                flipped ^= !bit;
                prop_assert_eq!(encoder.encode(bit), flipped);
            }
        }
    }
}

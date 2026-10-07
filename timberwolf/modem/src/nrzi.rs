//! NRZI (Non-Return-to-Zero Inverted) encoder and decoder.
//!
//! AX.25 AFSK 1200 uses NRZI encoding where:
//! - Mark (no frequency transition) = same as previous symbol = data bit 1
//! - Space (frequency transition) = different from previous symbol = data bit 0

#[cfg(kani)]
mod proofs;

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
}

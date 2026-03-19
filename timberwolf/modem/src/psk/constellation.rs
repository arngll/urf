//! Constellation mapper and demapper.
//!
//! Maps between symbol indices and complex constellation points.
//! The demapper produces soft decisions (log-likelihood ratios) for
//! use by a Viterbi decoder or other soft-input FEC.

use crate::iq::{Iq, iq};

/// Supported constellation types.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Constellation {
    /// 1 bit per symbol.
    Bpsk,
    /// 2 bits per symbol.
    Qpsk,
}

impl Constellation {
    /// Bits per symbol for this constellation.
    pub fn bits_per_symbol(self) -> u8 {
        match self {
            Constellation::Bpsk => 1,
            Constellation::Qpsk => 2,
        }
    }

    /// Number of points in the constellation.
    pub fn order(self) -> usize {
        1 << self.bits_per_symbol()
    }

    /// Map a symbol index to a constellation point (unit energy).
    ///
    /// QPSK uses Gray coding: 00→(+1,+1), 01→(-1,+1), 11→(-1,-1), 10→(+1,-1).
    /// Each point is normalized to 1/√2 so that average energy = 1.
    pub fn map(self, symbol: u8) -> Iq {
        let s = std::f32::consts::FRAC_1_SQRT_2;
        match self {
            Constellation::Bpsk => {
                if symbol & 1 == 0 {
                    iq(1.0, 0.0)
                } else {
                    iq(-1.0, 0.0)
                }
            }
            Constellation::Qpsk => {
                // Gray-coded: bit 1 = I sign, bit 0 = Q sign.
                let i = if symbol & 0b10 == 0 { s } else { -s };
                let q = if symbol & 0b01 == 0 { s } else { -s };
                iq(i, q)
            }
        }
    }
}

/// A soft-decision symbol from the demapper.
#[derive(Debug, Clone, Copy)]
pub struct SoftSymbol {
    /// Hard decision: symbol index.
    pub bits: u8,
    /// Number of valid bits.
    pub num_bits: u8,
    /// Per-bit soft confidence (approximate LLR).
    /// Positive = more likely 0, negative = more likely 1.
    pub llr: [f32; 3],
}

/// Demap a received I/Q sample to a soft symbol decision.
///
/// The received sample should be after carrier and timing recovery
/// (i.e., at a symbol decision point with carrier phase removed).
pub fn demap(constellation: Constellation, received: Iq) -> SoftSymbol {
    match constellation {
        Constellation::Bpsk => {
            let bit = if received.re >= 0.0 { 0 } else { 1 };
            SoftSymbol {
                bits: bit,
                num_bits: 1,
                llr: [received.re, 0.0, 0.0],
            }
        }
        Constellation::Qpsk => {
            // Gray coding: bit 1 from I, bit 0 from Q.
            let bit1 = if received.re >= 0.0 { 0u8 } else { 1 };
            let bit0 = if received.im >= 0.0 { 0u8 } else { 1 };
            let bits = (bit1 << 1) | bit0;

            // LLR: distance from decision boundary.
            // Positive = confident in 0, negative = confident in 1.
            SoftSymbol {
                bits,
                num_bits: 2,
                llr: [received.re, received.im, 0.0],
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qpsk_gray_coding() {
        let s = std::f32::consts::FRAC_1_SQRT_2;
        // 00 → (+, +)
        let p = Constellation::Qpsk.map(0b00);
        assert!((p.re - s).abs() < 1e-6);
        assert!((p.im - s).abs() < 1e-6);
        // 01 → (+, -)
        let p = Constellation::Qpsk.map(0b01);
        assert!((p.re - s).abs() < 1e-6);
        assert!((p.im - (-s)).abs() < 1e-6);
        // 10 → (-, +)
        let p = Constellation::Qpsk.map(0b10);
        assert!((p.re - (-s)).abs() < 1e-6);
        assert!((p.im - s).abs() < 1e-6);
        // 11 → (-, -)
        let p = Constellation::Qpsk.map(0b11);
        assert!((p.re - (-s)).abs() < 1e-6);
        assert!((p.im - (-s)).abs() < 1e-6);
    }

    #[test]
    fn qpsk_unit_energy() {
        for sym in 0..4u8 {
            let p = Constellation::Qpsk.map(sym);
            let energy = p.norm_sqr();
            assert!(
                (energy - 1.0).abs() < 1e-6,
                "symbol {} energy = {}",
                sym,
                energy
            );
        }
    }

    #[test]
    fn demap_clean_qpsk() {
        let s = std::f32::consts::FRAC_1_SQRT_2;
        for sym in 0..4u8 {
            let point = Constellation::Qpsk.map(sym);
            let result = demap(Constellation::Qpsk, point);
            assert_eq!(result.bits, sym, "symbol {} demapped wrong", sym);
            assert_eq!(result.num_bits, 2);
        }
    }

    #[test]
    fn demap_noisy_qpsk() {
        // Symbol 00 at (+s, +s) with noise pushing toward origin.
        let s = std::f32::consts::FRAC_1_SQRT_2;
        let noisy = iq(s - 0.2, s - 0.1);
        let result = demap(Constellation::Qpsk, noisy);
        assert_eq!(result.bits, 0b00, "should still decode as 00");
        // LLR should be smaller (less confident) than clean.
        assert!(result.llr[0] > 0.0); // still positive (bit=0)
        assert!(result.llr[1] > 0.0);
    }

    #[test]
    fn bpsk_map_demap() {
        let p0 = Constellation::Bpsk.map(0);
        assert_eq!(p0, iq(1.0, 0.0));
        let p1 = Constellation::Bpsk.map(1);
        assert_eq!(p1, iq(-1.0, 0.0));

        assert_eq!(demap(Constellation::Bpsk, iq(0.5, 0.0)).bits, 0);
        assert_eq!(demap(Constellation::Bpsk, iq(-0.3, 0.0)).bits, 1);
    }
}

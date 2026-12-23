//! 802.15.4 Direct Sequence Spread Spectrum (DSSS).
//!
//! The 802.15.4 O-QPSK PHY at 2.4 GHz uses half-sine pulse shaping
//! and DSSS with 32-chip spreading sequences.  Each 4-bit data nibble
//! maps to one of 16 PN sequences.  At the receiver, the despreader
//! correlates against all 16 sequences and selects the best match.
//!
//! Chip rate: 2 Mchip/s (at 2.4 GHz), which is 62.5 ksymbol/s.
//! Data rate: 250 kbps at 2 Mchip/s.
//!
//! The spreading/despreading sits between the O-QPSK modem (which
//! produces/consumes chips) and the L2 layer (which produces/consumes
//! bytes).

pub mod receiver;

pub(crate) const SPREAD_QPSK_SYMBOLS: f32 = 16.0;

/// The 16 spreading sequences from IEEE 802.15.4, Table 22.
/// Each sequence is 32 chips, stored as a u32 (first chip in the MSB).
const CHIP_SEQUENCES: [u32; 16] = [
    0b11011001110000110101001000101110, // symbol 0
    0b11101101100111000011010100100010, // symbol 1
    0b00101110110110011100001101010010, // symbol 2
    0b00100010111011011001110000110101, // symbol 3
    0b01010010001011101101100111000011, // symbol 4
    0b00110101001000101110110110011100, // symbol 5
    0b11000011010100100010111011011001, // symbol 6
    0b10011100001101010010001011101101, // symbol 7
    0b10001100100101100000011101111011, // symbol 8
    0b10111000110010010110000001110111, // symbol 9
    0b01111011100011001001011000000111, // symbol 10
    0b01110111101110001100100101100000, // symbol 11
    0b00000111011110111000110010010110, // symbol 12
    0b01100000011101111011100011001001, // symbol 13
    0b10010110000001110111101110001100, // symbol 14
    0b11001001011000000111011110111000, // symbol 15
];

const FIRST_CHIP: u32 = 1 << 31;

/// Spread a 4-bit nibble into 32 chips.
///
/// Returns the chips as booleans (true = 1, false = 0), first chip first.
pub fn spread(nibble: u8) -> [bool; 32] {
    let seq = CHIP_SEQUENCES[(nibble & 0x0F) as usize];
    let mut chips = [false; 32];
    for (i, chip) in chips.iter_mut().enumerate() {
        *chip = seq & (FIRST_CHIP >> i) != 0;
    }
    chips
}

/// Spread a byte (two nibbles, low nibble first per 802.15.4 convention).
pub fn spread_byte(byte: u8) -> [bool; 64] {
    let mut chips = [false; 64];
    let low = spread(byte & 0x0F);
    let high = spread(byte >> 4);
    chips[..32].copy_from_slice(&low);
    chips[32..].copy_from_slice(&high);
    chips
}

/// Despread 32 chips into a nibble using hard-decision correlation.
///
/// Correlates against all 16 sequences and returns the best-match
/// nibble and the correlation score (0 to 32; 32 = perfect match).
pub fn despread_hard(chips: &[bool; 32]) -> (u8, u32) {
    let mut received = 0u32;
    for (i, &chip) in chips.iter().enumerate() {
        if chip {
            received |= FIRST_CHIP >> i;
        }
    }

    let mut best_nibble = 0u8;
    let mut best_score = 0u32;

    for (nibble, &seq) in CHIP_SEQUENCES.iter().enumerate() {
        // Correlation = number of matching bits = 32 - hamming_distance.
        let matching = 32 - (received ^ seq).count_ones();
        if matching > best_score {
            best_score = matching;
            best_nibble = nibble as u8;
        }
    }

    (best_nibble, best_score)
}

/// Despread 32 soft chips into a nibble.
///
/// `soft_chips` are soft-decision values: positive = chip is 1,
/// negative = chip is 0, magnitude = confidence.  Correlates against
/// all 16 sequences and returns the best-match nibble and score.
pub fn despread_soft(soft_chips: &[f32; 32]) -> (u8, f32) {
    let mut best_nibble = 0u8;
    let mut best_score = f32::NEG_INFINITY;

    for (nibble, &seq) in CHIP_SEQUENCES.iter().enumerate() {
        let mut score = 0.0f32;
        for (i, &soft) in soft_chips.iter().enumerate() {
            // Expected chip: +1 or -1.
            let expected = if seq & (FIRST_CHIP >> i) != 0 { 1.0 } else { -1.0 };
            score += soft * expected;
        }
        if score > best_score {
            best_score = score;
            best_nibble = nibble as u8;
        }
    }

    (best_nibble, best_score)
}

/// Despread a stream of 64 chips into a byte (two nibbles).
pub fn despread_byte_hard(chips: &[bool; 64]) -> (u8, u32) {
    let low_chips: [bool; 32] = chips[..32].try_into().unwrap();
    let high_chips: [bool; 32] = chips[32..].try_into().unwrap();

    let (low, score_low) = despread_hard(&low_chips);
    let (high, score_high) = despread_hard(&high_chips);

    ((high << 4) | low, score_low.min(score_high))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spread_despread_round_trip() {
        for nibble in 0..16u8 {
            let chips = spread(nibble);
            let (recovered, score) = despread_hard(&chips);
            assert_eq!(recovered, nibble, "nibble {} didn't round-trip", nibble);
            assert_eq!(score, 32, "perfect match should score 32");
        }
    }

    fn sent(nibble: u8) -> String {
        spread(nibble).map(|chip| if chip { '1' } else { '0' }).iter().collect()
    }

    #[test]
    fn the_chips_of_ieee_802_15_4s_table_are_sent_from_c0_to_c31() {
        assert_eq!(sent(0), "11011001110000110101001000101110");
        assert_eq!(sent(1), "11101101100111000011010100100010");
        assert_eq!(sent(8), "10001100100101100000011101111011");
    }

    #[test]
    fn spread_byte_round_trip() {
        for byte in [0x00, 0x55, 0xAA, 0xFF, 0x0F, 0xF0, 0x42] {
            let chips = spread_byte(byte);
            let (recovered, _) = despread_byte_hard(&chips);
            assert_eq!(recovered, byte, "byte 0x{:02X} didn't round-trip", byte);
        }
    }

    #[test]
    fn sequences_are_distinct() {
        for (i, a) in CHIP_SEQUENCES.iter().enumerate() {
            for (j, b) in CHIP_SEQUENCES.iter().enumerate().skip(i + 1) {
                let matching = 32 - (a ^ b).count_ones();
                // 802.15.4 sequences should have cross-correlation ≤ 24/32.
                assert!(
                    matching <= 24,
                    "sequences {} and {} too similar: {}/32 matching",
                    i,
                    j,
                    matching
                );
            }
        }
    }

    #[test]
    fn tolerates_chip_errors() {
        let nibble = 7u8;
        let mut chips = spread(nibble);

        // Flip 4 chips (12.5% error rate).
        chips[0] = !chips[0];
        chips[8] = !chips[8];
        chips[16] = !chips[16];
        chips[24] = !chips[24];

        let (recovered, score) = despread_hard(&chips);
        assert_eq!(recovered, nibble, "should recover despite 4 chip errors");
        assert_eq!(score, 28, "score should reflect 4 errors");
    }

    #[test]
    fn soft_despread_matches_hard() {
        for nibble in 0..16u8 {
            let chips = spread(nibble);
            // Convert to soft values (±1.0).
            let soft: [f32; 32] = std::array::from_fn(|i| if chips[i] { 1.0 } else { -1.0 });

            let (hard_result, _) = despread_hard(&chips);
            let (soft_result, _) = despread_soft(&soft);
            assert_eq!(
                hard_result, soft_result,
                "soft and hard should agree on clean signal for nibble {}",
                nibble
            );
        }
    }

    #[test]
    fn soft_despread_with_noise() {
        let nibble = 5u8;
        let chips = spread(nibble);

        // Soft values with noise.
        let soft: [f32; 32] = std::array::from_fn(|i| {
            let base = if chips[i] { 1.0 } else { -1.0 };
            let noise = ((i as f32 * 2.71).sin()) * 0.5;
            base + noise
        });

        let (recovered, score) = despread_soft(&soft);
        assert_eq!(recovered, nibble, "should recover with moderate noise");
        assert!(score > 0.0, "score should be positive");
    }

    #[test]
    fn each_sequence_is_32_chips() {
        for (i, &seq) in CHIP_SEQUENCES.iter().enumerate() {
            // Each sequence should have a balanced mix of ones and zeros.
            let ones = seq.count_ones();
            assert!(ones > 8 && ones < 24, "sequence {} has {} ones (expected ~16)", i, ones);
        }
    }
}

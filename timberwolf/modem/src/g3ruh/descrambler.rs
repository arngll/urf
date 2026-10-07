//! G3RUH scrambler and descrambler.
//!
//! Implements the self-synchronizing scrambler polynomial x^17 + x^12 + 1
//! used in G3RUH 9600 baud packet radio. The scrambler provides DC balance
//! and transition density without requiring NRZI encoding.
//!
//! The descrambler is self-synchronizing: after receiving 17 bits of any
//! data, the shift register aligns and correct descrambling begins.

/// Number of bits in the scrambler shift register.
const REGISTER_LEN: u32 = 17;

/// Mask for the 17-bit shift register.
const REGISTER_MASK: u32 = (1 << REGISTER_LEN) - 1;

/// Tap position for x^17 (bit index 16, zero-based from LSB).
const TAP_17: u32 = 16;

/// Tap position for x^12 (bit index 11, zero-based from LSB).
const TAP_12: u32 = 11;

#[cfg(kani)]
mod proofs;

/// G3RUH descrambler.
///
/// Self-synchronizing: the received bit (not the descrambled bit) is shifted
/// into the register, so the descrambler locks after at most 17 bits of
/// arbitrary input.
pub struct G3ruhDescrambler {
    /// 17-bit shift register stored in the low 17 bits.
    shift_reg: u32,
}

impl G3ruhDescrambler {
    /// Create a new descrambler with a zeroed shift register.
    pub fn new() -> Self {
        Self { shift_reg: 0 }
    }

    /// Descramble one bit.
    ///
    /// `descrambled = received XOR shift_reg[16] XOR shift_reg[11]`
    /// Then shift in the *received* bit (self-synchronizing property).
    pub fn descramble_bit(&mut self, bit: bool) -> bool {
        let tap17 = (self.shift_reg >> TAP_17) & 1;
        let tap12 = (self.shift_reg >> TAP_12) & 1;
        let received = u32::from(bit);

        let descrambled = received ^ tap17 ^ tap12;

        // Shift register left by 1 and insert the received bit at position 0.
        self.shift_reg = ((self.shift_reg << 1) | received) & REGISTER_MASK;

        descrambled != 0
    }
}

/// G3RUH scrambler (TX side).
///
/// The inverse of the descrambler. The scrambled output bit is fed back
/// into the shift register, producing a self-synchronizing pair.
pub struct G3ruhScrambler {
    /// 17-bit shift register stored in the low 17 bits.
    shift_reg: u32,
}

impl G3ruhScrambler {
    /// Create a new scrambler with a zeroed shift register.
    pub fn new() -> Self {
        Self { shift_reg: 0 }
    }

    /// Scramble one bit.
    ///
    /// `scrambled = data XOR shift_reg[16] XOR shift_reg[11]`
    /// Then shift in the *scrambled* bit.
    pub fn scramble_bit(&mut self, bit: bool) -> bool {
        let tap17 = (self.shift_reg >> TAP_17) & 1;
        let tap12 = (self.shift_reg >> TAP_12) & 1;
        let data = u32::from(bit);

        let scrambled = data ^ tap17 ^ tap12;

        // Shift register left by 1 and insert the scrambled bit at position 0.
        self.shift_reg = ((self.shift_reg << 1) | scrambled) & REGISTER_MASK;

        scrambled != 0
    }
}

impl Default for G3ruhDescrambler {
    fn default() -> Self {
        Self::new()
    }
}

impl Default for G3ruhScrambler {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_scramble_descramble() {
        let mut scrambler = G3ruhScrambler::new();
        let mut descrambler = G3ruhDescrambler::new();

        let data: Vec<bool> = vec![
            true, false, true, true, false, false, true, false, true, true, true, false, false,
            true, false, true, false, false, true, true, false, true, false, false,
        ];

        let scrambled: Vec<bool> = data.iter().map(|&b| scrambler.scramble_bit(b)).collect();
        let recovered: Vec<bool> = scrambled
            .iter()
            .map(|&b| descrambler.descramble_bit(b))
            .collect();

        assert_eq!(data, recovered);
    }

    #[test]
    fn round_trip_long_pattern() {
        let mut scrambler = G3ruhScrambler::new();
        let mut descrambler = G3ruhDescrambler::new();

        // Deterministic pseudo-random pattern.
        let data: Vec<bool> = (0..512).map(|i| (i * 7 + 3) % 11 > 5).collect();

        let scrambled: Vec<bool> = data.iter().map(|&b| scrambler.scramble_bit(b)).collect();
        let recovered: Vec<bool> = scrambled
            .iter()
            .map(|&b| descrambler.descramble_bit(b))
            .collect();

        assert_eq!(data, recovered);
    }

    #[test]
    fn scrambler_provides_transitions() {
        // All-zeros from a zero register is a fixed point. Seed with a
        // non-zero register (as a real transmitter would after preamble).
        let mut scrambler = G3ruhScrambler {
            shift_reg: 0b1_0101_0101_0101_0101,
        };

        let scrambled: Vec<bool> = (0..200).map(|_| scrambler.scramble_bit(false)).collect();

        // Count transitions.
        let transitions: usize = scrambled.windows(2).filter(|w| w[0] != w[1]).count();

        // The scrambler should produce a PN-like sequence with transition density.
        assert!(
            transitions > 40,
            "Expected transitions in scrambled all-zeros, got {transitions}"
        );
    }

    #[test]
    fn self_synchronization() {
        let mut scrambler = G3ruhScrambler::new();

        // Scramble a known sequence.
        let preamble: Vec<bool> = (0..50).map(|i| (i * 13 + 5) % 7 > 3).collect();
        let payload = [
            true, false, true, true, false, false, true, false, true, true, true, false, false,
            false, true, true,
        ];

        let mut scrambled = Vec::new();
        for &b in &preamble {
            scrambled.push(scrambler.scramble_bit(b));
        }
        for &b in &payload {
            scrambled.push(scrambler.scramble_bit(b));
        }

        // Create a descrambler that starts mid-stream (simulating loss of sync).
        // Feed it the scrambled bits starting from the beginning.
        let mut descrambler = G3ruhDescrambler::new();

        // The descrambler needs 17 bits to fill its shift register.
        // After that, it should produce correct output.
        let recovered: Vec<bool> = scrambled
            .iter()
            .map(|&b| descrambler.descramble_bit(b))
            .collect();

        // After the first 17 bits (shift register fill), the descrambler
        // should produce the correct data.
        let sync_offset = REGISTER_LEN as usize;
        let expected_after_sync = &preamble[sync_offset..];
        let recovered_after_sync = &recovered[sync_offset..preamble.len()];

        assert_eq!(
            expected_after_sync, recovered_after_sync,
            "Descrambler did not synchronize after {sync_offset} bits"
        );

        // The payload should also be correct.
        let recovered_payload = &recovered[preamble.len()..preamble.len() + payload.len()];
        assert_eq!(payload.as_slice(), recovered_payload);
    }

    #[test]
    fn self_synchronization_with_corrupted_start() {
        let mut scrambler = G3ruhScrambler::new();

        // Scramble a known payload.
        let payload: Vec<bool> = (0..100).map(|i| (i * 3 + 1) % 5 > 2).collect();
        let scrambled: Vec<bool> = payload.iter().map(|&b| scrambler.scramble_bit(b)).collect();

        // Descrambler starts with a non-zero (wrong) initial state.
        let mut descrambler = G3ruhDescrambler {
            shift_reg: 0b1_0101_0101_0101_0101,
        };

        let recovered: Vec<bool> = scrambled
            .iter()
            .map(|&b| descrambler.descramble_bit(b))
            .collect();

        // After 17 bits the register is fully flushed with received bits,
        // so output from bit 17 onward must match.
        let sync_offset = REGISTER_LEN as usize;
        assert_eq!(
            &payload[sync_offset..],
            &recovered[sync_offset..],
            "Descrambler did not recover after register flush"
        );
    }

    #[test]
    fn known_test_vector() {
        // Hand-computed test vector for the scrambler.
        // Initial register = 0, input bits = [1, 0, 0, 0, 0, 0, 0, 0].
        //
        // Bit 0: data=1, tap17=0, tap12=0 -> scrambled = 1^0^0 = 1, reg = 0b1
        // Bit 1: data=0, tap17=0, tap12=0 -> scrambled = 0^0^0 = 0, reg = 0b10
        // Bit 2: data=0, tap17=0, tap12=0 -> scrambled = 0^0^0 = 0, reg = 0b100
        // Bit 3: data=0, tap17=0, tap12=0 -> scrambled = 0^0^0 = 0, reg = 0b1000
        // ... (all taps still 0 until register fills to those positions)
        // Through bit 11: taps are still 0 because register hasn't reached them.
        // Bit 12: data=0, tap17=0, tap12=bit0=1 -> scrambled = 0^0^1 = 1
        // Bit 13: data=0, tap17=0, tap12=bit1=0 -> scrambled = 0^0^0 = 0

        let mut scrambler = G3ruhScrambler::new();
        let input = [
            true, false, false, false, false, false, false, false, false, false, false, false,
            false, false,
        ];
        let scrambled: Vec<bool> = input.iter().map(|&b| scrambler.scramble_bit(b)).collect();

        let expected = [
            true, false, false, false, false, false, false, false, false, false, false, false,
            true, false,
        ];
        assert_eq!(
            scrambled,
            expected.to_vec(),
            "Scrambler output does not match hand-computed vector"
        );

        // Now descramble and verify round-trip.
        let mut descrambler = G3ruhDescrambler::new();
        let recovered: Vec<bool> = scrambled
            .iter()
            .map(|&b| descrambler.descramble_bit(b))
            .collect();
        assert_eq!(input.to_vec(), recovered);
    }

    #[test]
    fn all_ones_round_trip() {
        let mut scrambler = G3ruhScrambler::new();
        let mut descrambler = G3ruhDescrambler::new();

        let data = vec![true; 200];
        let scrambled: Vec<bool> = data.iter().map(|&b| scrambler.scramble_bit(b)).collect();
        let recovered: Vec<bool> = scrambled
            .iter()
            .map(|&b| descrambler.descramble_bit(b))
            .collect();

        assert_eq!(data, recovered);
    }

    #[test]
    fn all_zeros_round_trip() {
        let mut scrambler = G3ruhScrambler::new();
        let mut descrambler = G3ruhDescrambler::new();

        let data = vec![false; 200];
        let scrambled: Vec<bool> = data.iter().map(|&b| scrambler.scramble_bit(b)).collect();
        let recovered: Vec<bool> = scrambled
            .iter()
            .map(|&b| descrambler.descramble_bit(b))
            .collect();

        assert_eq!(data, recovered);
    }
}

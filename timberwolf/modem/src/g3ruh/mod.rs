//! G3RUH 9600 baud modulator and demodulator.
//!
//! G3RUH 9600 is a direct FSK mode used for high-speed packet radio.
//! Unlike AFSK 1200, there are no mark/space tones — the signal is
//! baseband NRZ data shaped by a root raised cosine filter. A
//! self-synchronizing scrambler (polynomial x^17 + x^12 + 1) provides
//! DC balance and transition density, eliminating the need for NRZI.
//!
//! Demodulator pipeline:
//!   audio samples -> RRC matched filter -> zero-crossing DPLL -> descramble -> data bits.
//!
//! Modulator (TX) pipeline:
//!   data bits -> scramble -> NRZ baseband -> RRC pulse shaping -> audio samples.

mod clock_recovery;
mod descrambler;
mod rrc_filter;
pub mod tx;

use clock_recovery::G3ruhClockRecovery;
use descrambler::G3ruhDescrambler;
use rrc_filter::{DEFAULT_ALPHA, DEFAULT_NUM_TAPS, RrcFilter};

/// Baud rate for G3RUH 9600.
pub(crate) const BAUD_RATE_9600: f32 = 9600.0;

/// G3RUH 9600 baud demodulator.
///
/// Recovers data bits from audio samples containing G3RUH 9600 baseband
/// signal. Uses an RRC matched filter, zero-crossing DPLL, and G3RUH
/// descrambler.
///
/// Construct with [`G3ruh9600Demod::new`] for defaults.
pub struct G3ruh9600Demod {
    /// RRC matched filter for pulse shaping.
    rrc: RrcFilter,
    /// DPLL clock recovery tuned for 9600 baud.
    clock: G3ruhClockRecovery,
    /// G3RUH descrambler.
    descrambler: G3ruhDescrambler,
}

impl G3ruh9600Demod {
    /// Create a new G3RUH 9600 demodulator for the given sample rate.
    pub fn new(sample_rate: f32) -> Self {
        Self {
            rrc: RrcFilter::new(DEFAULT_ALPHA, BAUD_RATE_9600, sample_rate, DEFAULT_NUM_TAPS),
            clock: G3ruhClockRecovery::new(sample_rate),
            descrambler: G3ruhDescrambler::new(),
        }
    }

    /// Process a buffer of audio samples and return recovered data bits.
    ///
    /// Samples should be normalized to the range -1.0 to 1.0. Returns
    /// descrambled data bits. No NRZI decoding is applied — the G3RUH
    /// scrambler handles DC balance directly.
    pub fn process(&mut self, samples: &[f32]) -> Vec<bool> {
        let mut bits = Vec::new();

        for &sample in samples {
            // RRC matched filter.
            let filtered = self.rrc.process(sample);

            // Clock recovery: detect bit boundaries via zero-crossings.
            if let Some(raw_bit) = self.clock.push_sample(filtered) {
                // Descramble.
                let data_bit = self.descrambler.descramble_bit(raw_bit);
                bits.push(data_bit);
            }
        }

        bits
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tx::G3ruh9600Tx;

    const SAMPLE_RATE: f32 = 48000.0;

    #[test]
    fn demod_alternating_bits() {
        let mut tx = G3ruh9600Tx::new(SAMPLE_RATE);
        let mut demod = G3ruh9600Demod::new(SAMPLE_RATE);

        // Alternating bits — easy for clock recovery.
        let bits: Vec<bool> = (0..300).map(|i| i % 2 == 0).collect();

        let samples = tx.encode_bits(&bits);
        let recovered = demod.process(&samples);

        // Should recover a reasonable number of bits.
        assert!(
            recovered.len() >= 100,
            "Expected at least 100 recovered bits, got {}",
            recovered.len()
        );
    }

    #[test]
    fn round_trip_with_preamble() {
        let mut tx = G3ruh9600Tx::new(SAMPLE_RATE);
        let mut demod = G3ruh9600Demod::new(SAMPLE_RATE);

        // Preamble for clock lock + scrambler sync.
        let mut bits = Vec::new();
        for i in 0..100 {
            bits.push(i % 2 == 0);
        }

        let payload = [
            true, true, false, true, false, false, true, true, false, true, true, true, false,
            false, false, true,
        ];
        bits.extend_from_slice(&payload);

        // Postamble.
        for i in 0..60 {
            bits.push(i % 2 == 0);
        }

        let samples = tx.encode_bits(&bits);
        let recovered = demod.process(&samples);

        let found = recovered.windows(payload.len()).any(|w| w == payload);

        assert!(
            found,
            "Payload not found in recovered bits.\nRecovered: {recovered:?}"
        );
    }

    #[test]
    fn demod_all_ones() {
        let mut tx = G3ruh9600Tx::new(SAMPLE_RATE);
        let mut demod = G3ruh9600Demod::new(SAMPLE_RATE);

        // Preamble (alternating for clock lock).
        let mut bits = Vec::new();
        for i in 0..100 {
            bits.push(i % 2 == 0);
        }

        // Payload of all ones.
        let payload = vec![true; 30];
        bits.extend_from_slice(&payload);

        // Postamble.
        for i in 0..60 {
            bits.push(i % 2 == 0);
        }

        let samples = tx.encode_bits(&bits);
        let recovered = demod.process(&samples);

        // Look for a run of at least 20 consecutive ones.
        let target = vec![true; 20];
        let found = recovered
            .windows(target.len())
            .any(|w| w == target.as_slice());

        assert!(
            found,
            "Expected a run of at least 20 consecutive ones.\nRecovered: {recovered:?}"
        );
    }

    #[test]
    fn demod_all_zeros() {
        let mut tx = G3ruh9600Tx::new(SAMPLE_RATE);
        let mut demod = G3ruh9600Demod::new(SAMPLE_RATE);

        let mut bits = Vec::new();
        for i in 0..100 {
            bits.push(i % 2 == 0);
        }

        let payload = vec![false; 30];
        bits.extend_from_slice(&payload);

        for i in 0..60 {
            bits.push(i % 2 == 0);
        }

        let samples = tx.encode_bits(&bits);
        let recovered = demod.process(&samples);

        // Look for a run of at least 20 consecutive zeros.
        let target = vec![false; 20];
        let found = recovered
            .windows(target.len())
            .any(|w| w == target.as_slice());

        assert!(
            found,
            "Expected a run of at least 20 consecutive zeros.\nRecovered: {recovered:?}"
        );
    }

    #[test]
    fn round_trip_at_44100() {
        let sample_rate = 44100.0;
        let mut tx = G3ruh9600Tx::new(sample_rate);
        let mut demod = G3ruh9600Demod::new(sample_rate);

        let mut bits = Vec::new();
        for i in 0..100 {
            bits.push(i % 2 == 0);
        }

        let payload = [true, true, false, true, false, false, true, true];
        bits.extend_from_slice(&payload);

        for i in 0..60 {
            bits.push(i % 2 == 0);
        }

        let samples = tx.encode_bits(&bits);
        let recovered = demod.process(&samples);

        let found = recovered.windows(payload.len()).any(|w| w == payload);

        assert!(
            found,
            "Payload not found at 44100 Hz.\nRecovered: {recovered:?}"
        );
    }

    #[test]
    fn pseudo_random_payload_round_trip() {
        let mut tx = G3ruh9600Tx::new(SAMPLE_RATE);
        let mut demod = G3ruh9600Demod::new(SAMPLE_RATE);

        let mut bits = Vec::new();
        for i in 0..120 {
            bits.push(i % 2 == 0);
        }

        // Pseudo-random payload.
        let payload: Vec<bool> = (0..60).map(|i| (i * 7 + 3) % 11 > 5).collect();
        bits.extend_from_slice(&payload);

        for i in 0..80 {
            bits.push(i % 2 == 0);
        }

        let samples = tx.encode_bits(&bits);
        let recovered = demod.process(&samples);

        let found = recovered
            .windows(payload.len())
            .any(|w| w == payload.as_slice());

        assert!(
            found,
            "Pseudo-random payload not found.\nPayload: {payload:?}\nRecovered ({} bits): {recovered:?}",
            recovered.len()
        );
    }
}

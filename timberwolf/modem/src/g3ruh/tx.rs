//! G3RUH 9600 TX encoder.
//!
//! Converts data bits to baseband audio samples by scrambling with the G3RUH
//! polynomial, NRZI encoding, and then pulse-shaping with a root raised cosine
//! filter.
//!
//! TX pipeline: data bits -> scramble -> NRZI encode -> NRZ baseband -> RRC filter -> output.

use super::BAUD_RATE_9600;
use super::descrambler::G3ruhScrambler;
use super::rrc_filter::{DEFAULT_ALPHA, DEFAULT_NUM_TAPS, RrcFilter};
use crate::nrzi::NrziEncoder;

/// G3RUH 9600 baud transmit encoder.
pub struct G3ruh9600Tx {
    /// Samples per bit period.
    samples_per_bit: f32,
    /// Scrambler state, maintained across calls.
    scrambler: G3ruhScrambler,
    /// NRZI encoder (G3RUH uses NRZI in addition to scrambling).
    nrzi: NrziEncoder,
    /// RRC pulse-shaping filter.
    rrc: RrcFilter,
    /// Fractional sample accumulator for accurate timing.
    sample_accumulator: f32,
}

impl G3ruh9600Tx {
    /// Create a new TX encoder for the given sample rate.
    pub fn new(sample_rate: f32) -> Self {
        Self {
            samples_per_bit: sample_rate / BAUD_RATE_9600,
            scrambler: G3ruhScrambler::new(),
            nrzi: NrziEncoder::new(),
            rrc: RrcFilter::new(DEFAULT_ALPHA, BAUD_RATE_9600, sample_rate, DEFAULT_NUM_TAPS),
            sample_accumulator: 0.0,
        }
    }

    /// Encode data bits into audio samples.
    ///
    /// Each data bit is scrambled, NRZI-encoded, converted to NRZ baseband
    /// (+1.0/-1.0), upsampled to the audio sample rate, and shaped by the
    /// RRC filter. State is maintained across calls.
    pub fn encode_bits(&mut self, bits: &[bool]) -> Vec<f32> {
        let approx_samples = (bits.len() as f32 * self.samples_per_bit).ceil() as usize + 1;
        let mut output = Vec::with_capacity(approx_samples);

        for &bit in bits {
            let scrambled = self.scrambler.scramble_bit(bit);
            let symbol = self.nrzi.encode(scrambled);
            let level = if symbol { 1.0_f32 } else { -1.0 };

            self.sample_accumulator += self.samples_per_bit;
            let num_samples = self.sample_accumulator.floor() as usize;
            self.sample_accumulator -= num_samples as f32;

            for _ in 0..num_samples {
                output.push(self.rrc.process(level));
            }
        }

        output
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::g3ruh::G3ruh9600Demod;
    use crate::g3ruh::descrambler::G3ruhDescrambler;
    use crate::nrzi::NrziDecoder;

    const SAMPLE_RATE: f32 = 48000.0;

    /// Apply NRZI decode + G3RUH descramble to raw symbols from the demod.
    fn nrzi_descramble(symbols: &[bool]) -> Vec<bool> {
        let mut nrzi = NrziDecoder::new();
        let mut descrambler = G3ruhDescrambler::new();
        symbols
            .iter()
            .map(|&s| {
                let nrzi_bit = nrzi.decode(s);
                descrambler.descramble_bit(nrzi_bit)
            })
            .collect()
    }

    #[test]
    fn output_length_proportional_to_input() {
        let mut tx = G3ruh9600Tx::new(SAMPLE_RATE);
        let bits = vec![true; 100];
        let samples = tx.encode_bits(&bits);

        let expected = (100.0 * SAMPLE_RATE / BAUD_RATE_9600).round() as usize;
        let diff = (samples.len() as i32 - expected as i32).unsigned_abs();

        assert!(
            diff <= 2,
            "Expected ~{expected} samples for 100 bits, got {}",
            samples.len()
        );
    }

    #[test]
    fn output_is_finite() {
        let mut tx = G3ruh9600Tx::new(SAMPLE_RATE);
        let bits: Vec<bool> = (0..200).map(|i| (i * 7 + 3) % 11 > 5).collect();
        let samples = tx.encode_bits(&bits);

        for (i, &s) in samples.iter().enumerate() {
            assert!(s.is_finite(), "Sample {i} is not finite: {s}");
        }
    }

    #[test]
    fn state_maintained_across_calls() {
        let mut tx1 = G3ruh9600Tx::new(SAMPLE_RATE);
        let mut tx2 = G3ruh9600Tx::new(SAMPLE_RATE);

        let bits_a = vec![true, false, true, true, false];
        let bits_b = vec![false, true, false, false, true];

        // Encode in two calls.
        let samples_a = tx1.encode_bits(&bits_a);
        let samples_a2 = tx1.encode_bits(&bits_b);

        // Encode in one call.
        let mut all_bits = bits_a.clone();
        all_bits.extend_from_slice(&bits_b);
        let samples_combined = tx2.encode_bits(&all_bits);

        // The concatenation of two-call output should match single-call.
        let mut two_call: Vec<f32> = samples_a;
        two_call.extend_from_slice(&samples_a2);

        assert_eq!(
            two_call.len(),
            samples_combined.len(),
            "Length mismatch: {} vs {}",
            two_call.len(),
            samples_combined.len()
        );

        for (i, (a, b)) in two_call.iter().zip(samples_combined.iter()).enumerate() {
            assert!((a - b).abs() < 1e-6, "Sample {i} differs: {a} vs {b}");
        }
    }

    #[test]
    fn round_trip_encode_decode() {
        let mut tx = G3ruh9600Tx::new(SAMPLE_RATE);
        let mut demod = G3ruh9600Demod::new(SAMPLE_RATE);

        // Preamble of alternating bits for clock lock.
        let mut bits = Vec::new();
        for i in 0..100 {
            bits.push(i % 2 == 0);
        }

        // Payload: a recognizable pattern.
        let payload = [
            true, true, false, true, false, false, true, true, false, true, true, true, false,
            false, false, true, true, false, false, true, false, true, false, true,
        ];
        bits.extend_from_slice(&payload);

        // Postamble.
        for i in 0..60 {
            bits.push(i % 2 == 0);
        }

        let samples = tx.encode_bits(&bits);
        let recovered = nrzi_descramble(&demod.process(&samples));

        // The payload should appear in the recovered bits.
        assert!(
            recovered.len() >= payload.len(),
            "Recovered too few bits: {} (need at least {})",
            recovered.len(),
            payload.len()
        );

        let found = recovered.windows(payload.len()).any(|w| w == payload);

        assert!(
            found,
            "Payload not found in recovered bits.\nExpected: {payload:?}\nRecovered ({} bits): {recovered:?}",
            recovered.len()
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

        let payload = [
            true, false, true, true, false, false, true, false, true, true, true, false,
        ];
        bits.extend_from_slice(&payload);

        for i in 0..60 {
            bits.push(i % 2 == 0);
        }

        let samples = tx.encode_bits(&bits);
        let recovered = nrzi_descramble(&demod.process(&samples));

        let found = recovered.windows(payload.len()).any(|w| w == payload);

        assert!(
            found,
            "Payload not found at 44100 Hz.\nRecovered: {recovered:?}"
        );
    }

    #[test]
    fn round_trip_longer_payload() {
        let mut tx = G3ruh9600Tx::new(SAMPLE_RATE);
        let mut demod = G3ruh9600Demod::new(SAMPLE_RATE);

        // Preamble.
        let mut bits = Vec::new();
        for i in 0..120 {
            bits.push(i % 2 == 0);
        }

        // Longer payload with a distinctive pattern.
        let payload: Vec<bool> = (0..80).map(|i| (i * 7 + 3) % 11 > 5).collect();
        bits.extend_from_slice(&payload);

        // Postamble.
        for i in 0..80 {
            bits.push(i % 2 == 0);
        }

        let samples = tx.encode_bits(&bits);
        let recovered = nrzi_descramble(&demod.process(&samples));

        let found = recovered
            .windows(payload.len())
            .any(|w| w == payload.as_slice());

        assert!(
            found,
            "Longer payload not found in recovered bits.\nPayload: {payload:?}\nRecovered ({} bits): {recovered:?}",
            recovered.len()
        );
    }
}

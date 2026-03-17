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

pub mod clock_recovery;
pub mod descrambler;
pub mod rrc_filter;
pub mod tx;

use descrambler::G3ruhDescrambler;

use crate::nrzi::NrziDecoder;

/// Internal upsampling factor. 48kHz / 9600 = 5 samples/bit.
/// 3x gives 15 samples/bit — enough for reliable DPLL tracking.
const UPSAMPLE: usize = 3;

/// Baud rate for G3RUH 9600.
pub(crate) const BAUD_RATE_9600: f32 = 9600.0;

/// DPLL phase correction factor for the upsampled signal.
const DPLL_CORRECTION: f32 = 0.05;

/// G3RUH 9600 baud demodulator.
///
/// Recovers data bits from audio samples containing G3RUH 9600 baseband
/// signal. Upsamples 3x via linear interpolation for DPLL resolution,
/// then uses zero-crossing DPLL with mid-symbol sampling, NRZI decoding,
/// and G3RUH descrambling.
///
/// Construct with [`G3ruh9600Demod::new`] for defaults.
pub struct G3ruh9600Demod {
    /// Phase accumulator (0.0 to 1.0 = one bit period at upsampled rate).
    phase: f32,
    /// Phase increment per upsampled sample.
    phase_inc: f32,
    /// Previous upsampled sample for zero-crossing detection.
    last_sample: f32,
    /// Previous input sample for linear interpolation.
    prev_input: f32,
    /// NRZI decoder (G3RUH uses NRZI in addition to scrambling).
    nrzi: NrziDecoder,
    /// G3RUH descrambler.
    descrambler: G3ruhDescrambler,
}

impl G3ruh9600Demod {
    /// Create a new G3RUH 9600 demodulator for the given sample rate.
    pub fn new(sample_rate: f32) -> Self {
        let upsampled_rate = sample_rate * UPSAMPLE as f32;
        Self {
            phase: 0.0,
            phase_inc: BAUD_RATE_9600 / upsampled_rate,
            last_sample: 0.0,
            prev_input: 0.0,
            nrzi: NrziDecoder::new(),
            descrambler: G3ruhDescrambler::new(),
        }
    }

    /// Process a buffer of audio samples and return recovered data bits.
    ///
    /// Samples should be normalized to the range -1.0 to 1.0. Returns
    /// descrambled data bits after NRZI decoding.
    pub fn process(&mut self, samples: &[f32]) -> Vec<bool> {
        let mut bits = Vec::new();

        for &sample in samples {
            // Linear interpolation: generate UPSAMPLE points between
            // prev_input and sample.
            for u in 0..UPSAMPLE {
                let t = (u + 1) as f32 / UPSAMPLE as f32;
                let interp = self.prev_input + (sample - self.prev_input) * t;

                // Zero-crossing detection for DPLL phase adjustment.
                let crossed = (self.last_sample >= 0.0) != (interp >= 0.0);
                self.last_sample = interp;

                if crossed {
                    // Zero-crossings should occur at bit boundaries (phase ≈ 0.0).
                    // Nudge phase toward 0.0.
                    if self.phase < 0.5 {
                        self.phase += self.phase * DPLL_CORRECTION;
                    } else {
                        self.phase -= (1.0 - self.phase) * DPLL_CORRECTION;
                    }
                }

                self.phase += self.phase_inc;

                if self.phase >= 1.0 {
                    self.phase -= 1.0;
                    // Sample at the bit boundary (phase just wrapped).
                    // The mid-symbol is half a bit later, but since we're
                    // nudging crossings to phase=0.0, the wrapping point
                    // is actually ~0.5 of a bit after the last crossing,
                    // which IS mid-symbol.
                    let symbol = interp >= 0.0;
                    let nrzi_bit = self.nrzi.decode(symbol);
                    let data_bit = self.descrambler.descramble_bit(nrzi_bit);
                    bits.push(data_bit);
                }
            }
            self.prev_input = sample;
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

//! AFSK 1200 TX encoder.
//!
//! Converts data bits to audio samples by NRZI encoding and then
//! synthesizing continuous-phase sine waves at the mark (1200 Hz) and
//! space (2200 Hz) frequencies.

use std::f32::consts::PI;

use crate::nrzi::NrziEncoder;

use super::{BAUD_RATE, MARK_FREQ, SPACE_FREQ};

/// AFSK 1200 transmit encoder.
pub struct Afsk1200Tx {
    sample_rate: f32,
    /// Samples per bit period.
    samples_per_bit: f32,
    /// Current oscillator phase (radians), maintained across calls.
    phase: f32,
    /// NRZI encoder state, maintained across calls.
    nrzi: NrziEncoder,
}

impl Afsk1200Tx {
    /// Create a new TX encoder for the given sample rate.
    pub fn new(sample_rate: f32) -> Self {
        Self {
            sample_rate,
            samples_per_bit: sample_rate / BAUD_RATE,
            phase: 0.0,
            nrzi: NrziEncoder::new(),
        }
    }

    /// Encode data bits into audio samples.
    ///
    /// Each data bit is first NRZI-encoded, then synthesized as a
    /// continuous-phase sine wave at the mark or space frequency.
    /// Phase continuity is maintained across calls.
    pub fn encode_bits(&mut self, bits: &[bool]) -> Vec<f32> {
        let total_samples = (bits.len() as f32 * self.samples_per_bit).ceil() as usize;
        let mut output = Vec::with_capacity(total_samples);

        for &bit in bits {
            let symbol = self.nrzi.encode(bit);
            let freq = if symbol { MARK_FREQ } else { SPACE_FREQ };
            let phase_inc = 2.0 * PI * freq / self.sample_rate;

            let num_samples = self.samples_per_bit.round() as usize;
            for _ in 0..num_samples {
                output.push(self.phase.sin());
                self.phase += phase_inc;
                // Keep phase in [0, 2*PI) to avoid floating-point drift.
                if self.phase >= 2.0 * PI {
                    self.phase -= 2.0 * PI;
                }
            }
        }

        output
    }

    /// Encode pre-NRZI symbols directly into audio samples.
    ///
    /// Use this when the input is already NRZI-encoded (e.g., HDLC bit
    /// stream that should be transmitted as-is). `true` = mark (1200 Hz),
    /// `false` = space (2200 Hz). Phase continuity is maintained.
    pub fn encode_symbols(&mut self, symbols: &[bool]) -> Vec<f32> {
        let total_samples = (symbols.len() as f32 * self.samples_per_bit).ceil() as usize;
        let mut output = Vec::with_capacity(total_samples);

        for &symbol in symbols {
            let freq = if symbol { MARK_FREQ } else { SPACE_FREQ };
            let phase_inc = 2.0 * PI * freq / self.sample_rate;

            let num_samples = self.samples_per_bit.round() as usize;
            for _ in 0..num_samples {
                output.push(self.phase.sin());
                self.phase += phase_inc;
                if self.phase >= 2.0 * PI {
                    self.phase -= 2.0 * PI;
                }
            }
        }

        output
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::afsk::Afsk1200Demod;
    use crate::nrzi::NrziDecoder;

    const SAMPLE_RATE: f32 = 48000.0;

    #[test]
    fn a_second_of_symbols_is_a_second_of_samples_at_every_rate() {
        for rate in [11025.0, 22050.0, 44100.0, 48000.0] {
            let mut tx = Afsk1200Tx::new(rate);
            let whole = tx.encode_symbols(&[true; 1200]).len();
            let mut split = Afsk1200Tx::new(rate);
            let halves =
                split.encode_symbols(&[true; 600]).len() + split.encode_bits(&[false; 600]).len();
            assert_eq!((whole, halves), (rate as usize, rate as usize), "{rate} Hz");
        }
    }

    /// NRZI-decode raw symbols from the demod to recover data bits.
    fn nrzi_decode(symbols: &[bool]) -> Vec<bool> {
        let mut nrzi = NrziDecoder::new();
        symbols.iter().map(|&s| nrzi.decode(s)).collect()
    }

    #[test]
    fn round_trip_encode_decode() {
        // A meaningful test bit pattern.
        // Use preamble of alternating bits (flag-like) to let the demodulator lock,
        // then a payload, then more flags.
        let mut bits = Vec::new();

        // Preamble: 50 alternating bits for clock lock.
        for i in 0..50 {
            bits.push(i % 2 == 0);
        }

        // Payload: a recognizable pattern.
        let payload = [
            true, true, false, true, false, false, true, true, false, true, true, true, false,
            false, false, true, true, false, false, true, false, true, false, true,
        ];
        bits.extend_from_slice(&payload);

        // Postamble: more alternating bits.
        for i in 0..50 {
            bits.push(i % 2 == 0);
        }

        let mut tx = Afsk1200Tx::new(SAMPLE_RATE);
        let samples = tx.encode_bits(&bits);

        let mut demod = Afsk1200Demod::new(SAMPLE_RATE);
        let recovered = nrzi_decode(&demod.process(&samples));

        // The recovered bits should contain the payload somewhere inside.
        // Due to demodulator startup and filter group delay, there may be
        // leading/trailing artifacts. We check that the payload is present
        // as a contiguous subsequence.
        assert!(
            recovered.len() >= payload.len(),
            "Recovered {} bits, need at least {} for payload",
            recovered.len(),
            payload.len()
        );

        let found = recovered
            .windows(payload.len())
            .any(|window| window == payload);

        assert!(
            found,
            "Payload not found in recovered bits.\nExpected: {payload:?}\nRecovered ({} bits): {recovered:?}",
            recovered.len()
        );
    }

    #[test]
    fn phase_continuity_across_calls() {
        let mut tx = Afsk1200Tx::new(SAMPLE_RATE);

        let bits1 = vec![true, false, true];
        let bits2 = vec![false, true, false];

        let samples1 = tx.encode_bits(&bits1);
        let samples2 = tx.encode_bits(&bits2);

        // Check continuity: last sample of first call and first sample of second
        // should not have a large discontinuity.
        let last = *samples1.last().unwrap();
        let first = samples2[0];
        let diff = (last - first).abs();

        // At 48000 Hz sample rate, one sample step in phase is small.
        // The difference should be less than what one phase increment would produce.
        assert!(
            diff < 0.5,
            "Phase discontinuity between calls: diff = {diff}"
        );
    }
}

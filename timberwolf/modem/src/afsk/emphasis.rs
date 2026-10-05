//! Pre-emphasis filter for de-emphasized audio.
//!
//! AFSK 1200 audio from radio receivers often has 6 dB/octave
//! de-emphasis applied (highpass rolloff from ~300 Hz). This
//! attenuates the space tone (2200 Hz) relative to the mark tone
//! (1200 Hz), degrading discrimination.
//!
//! A first-order pre-emphasis filter compensates by boosting highs:
//!   H(z) = 1 - alpha * z^{-1}
//!
//! where alpha = exp(-2*pi*f_c / sample_rate) and f_c is the cutoff
//! frequency (typically ~300 Hz to match the de-emphasis curve).

use std::f32::consts::PI;

/// Cutoff frequency for 6 dB/octave pre-emphasis (Hz).
const PRE_EMPHASIS_CUTOFF: f32 = 300.0;

/// First-order pre-emphasis (high-pass) filter.
///
/// Compensates for 6 dB/octave de-emphasis by boosting frequencies
/// above the cutoff. The transfer function is `H(z) = 1 - alpha * z^{-1}`.
pub(crate) struct PreEmphasis {
    alpha: f32,
    prev: f32,
}

impl PreEmphasis {
    /// Create a pre-emphasis filter for the given sample rate.
    pub fn new(sample_rate: f32) -> Self {
        let alpha = (-2.0 * PI * PRE_EMPHASIS_CUTOFF / sample_rate).exp();
        Self { alpha, prev: 0.0 }
    }

    /// Filter one sample, returning the pre-emphasized output.
    #[inline]
    pub fn process(&mut self, sample: f32) -> f32 {
        let out = sample - self.alpha * self.prev;
        self.prev = sample;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_RATE: f32 = 48000.0;

    /// Pre-emphasis should boost high frequencies relative to low.
    #[test]
    fn boosts_high_frequencies() {
        let mut filter = PreEmphasis::new(SAMPLE_RATE);
        let n = 4800; // 100 ms of audio.

        // Measure RMS of mark tone (1200 Hz) through filter.
        let mark_rms = {
            let mut sum = 0.0_f32;
            let mut f = PreEmphasis::new(SAMPLE_RATE);
            for i in 0..n {
                let s = (2.0 * PI * 1200.0 * i as f32 / SAMPLE_RATE).sin();
                let out = f.process(s);
                sum += out * out;
            }
            (sum / n as f32).sqrt()
        };

        // Measure RMS of space tone (2200 Hz) through filter.
        let space_rms = {
            let mut sum = 0.0_f32;
            let mut f = PreEmphasis::new(SAMPLE_RATE);
            for i in 0..n {
                let s = (2.0 * PI * 2200.0 * i as f32 / SAMPLE_RATE).sin();
                let out = f.process(s);
                sum += out * out;
            }
            (sum / n as f32).sqrt()
        };

        // Space tone should be boosted more than mark tone.
        assert!(
            space_rms > mark_rms,
            "Space RMS ({space_rms}) should exceed mark RMS ({mark_rms})"
        );

        // The gain ratio should be roughly proportional to frequency ratio.
        let ratio = space_rms / mark_rms;
        assert!(
            ratio > 1.3 && ratio < 2.5,
            "Gain ratio {ratio} outside expected range [1.3, 2.5]"
        );

        // Verify filter was used (suppress unused warning).
        let _ = filter.process(0.0);
    }

    /// Filter should pass through DC as near-zero (highpass behavior).
    #[test]
    fn attenuates_dc() {
        let mut filter = PreEmphasis::new(SAMPLE_RATE);
        // Feed constant signal — after settling, output should be near zero.
        for _ in 0..1000 {
            filter.process(1.0);
        }
        let out = filter.process(1.0);
        assert!(out.abs() < 0.05, "DC output should be near zero, got {out}");
    }
}

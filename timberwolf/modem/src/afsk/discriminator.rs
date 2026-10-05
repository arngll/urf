//! Envelope-based frequency discriminator.
//!
//! Compares the envelopes of the mark and space bandpass filter outputs
//! to decide which tone is dominant. Returns a positive value for mark
//! and a negative value for space.

/// Single-pole IIR envelope detector (rectify + lowpass).
pub(crate) struct EnvelopeDetector {
    /// Attack coefficient (fast rise).
    attack: f32,
    /// Release coefficient (slower decay).
    release: f32,
    /// Current envelope value.
    envelope: f32,
}

impl EnvelopeDetector {
    /// Create a new envelope detector.
    ///
    /// - `attack_ms`: attack time constant in milliseconds (~0.5 ms)
    /// - `release_ms`: release time constant in milliseconds (~1.0 ms)
    /// - `sample_rate`: sample rate in Hz
    fn new(attack_ms: f32, release_ms: f32, sample_rate: f32) -> Self {
        // Convert time constant to single-pole IIR coefficient.
        // alpha = 1 - exp(-1 / (tau * sample_rate))
        let attack = 1.0 - (-1000.0 / (attack_ms * sample_rate)).exp();
        let release = 1.0 - (-1000.0 / (release_ms * sample_rate)).exp();
        Self {
            attack,
            release,
            envelope: 0.0,
        }
    }

    /// Process one sample, returning the envelope value.
    fn process(&mut self, sample: f32) -> f32 {
        let rectified = sample.abs();
        let coeff = if rectified > self.envelope {
            self.attack
        } else {
            self.release
        };
        self.envelope += coeff * (rectified - self.envelope);
        self.envelope
    }
}

/// Attack time constant in milliseconds for the envelope detector.
const ATTACK_MS: f32 = 0.5;

/// Release time constant in milliseconds for the envelope detector.
const RELEASE_MS: f32 = 1.0;

/// Frequency discriminator comparing mark and space envelopes.
pub(crate) struct Discriminator {
    mark_env: EnvelopeDetector,
    space_env: EnvelopeDetector,
}

impl Discriminator {
    /// Create a new discriminator for the given sample rate.
    pub fn new(sample_rate: f32) -> Self {
        Self {
            mark_env: EnvelopeDetector::new(ATTACK_MS, RELEASE_MS, sample_rate),
            space_env: EnvelopeDetector::new(ATTACK_MS, RELEASE_MS, sample_rate),
        }
    }

    /// Decide mark vs space from the bandpass filter outputs.
    ///
    /// Returns a positive value when mark dominates, negative when space dominates.
    pub fn decide(&mut self, mark_sample: f32, space_sample: f32) -> f32 {
        let mark_level = self.mark_env.process(mark_sample);
        let space_level = self.space_env.process(space_sample);
        mark_level - space_level
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    const SAMPLE_RATE: f32 = 48000.0;

    /// Generate a sine wave.
    fn sine_wave(freq_hz: f32, sample_rate: f32, num_samples: usize) -> Vec<f32> {
        (0..num_samples)
            .map(|i| (2.0 * PI * freq_hz * i as f32 / sample_rate).sin())
            .collect()
    }

    #[test]
    fn constant_mark_gives_positive() {
        let mut disc = Discriminator::new(SAMPLE_RATE);

        // Strong mark signal, weak space signal.
        let mark_samples = sine_wave(1200.0, SAMPLE_RATE, 2400);
        let space_samples = vec![0.0f32; 2400];

        let mut last_output = 0.0;
        for i in 0..2400 {
            last_output = disc.decide(mark_samples[i], space_samples[i]);
        }

        assert!(
            last_output > 0.0,
            "Expected positive output for mark, got {last_output}"
        );
    }

    #[test]
    fn constant_space_gives_negative() {
        let mut disc = Discriminator::new(SAMPLE_RATE);

        // Weak mark signal, strong space signal.
        let mark_samples = vec![0.0f32; 2400];
        let space_samples = sine_wave(2200.0, SAMPLE_RATE, 2400);

        let mut last_output = 0.0;
        for i in 0..2400 {
            last_output = disc.decide(mark_samples[i], space_samples[i]);
        }

        assert!(
            last_output < 0.0,
            "Expected negative output for space, got {last_output}"
        );
    }

    #[test]
    fn equal_signals_near_zero() {
        let mut disc = Discriminator::new(SAMPLE_RATE);

        // Equal amplitude mark and space.
        let mark_samples = sine_wave(1200.0, SAMPLE_RATE, 4800);
        let space_samples = sine_wave(2200.0, SAMPLE_RATE, 4800);

        let mut last_output = 0.0;
        for i in 0..4800 {
            last_output = disc.decide(mark_samples[i], space_samples[i]);
        }

        // Should be close to zero.
        assert!(
            last_output.abs() < 0.15,
            "Expected near-zero for equal signals, got {last_output}"
        );
    }
}

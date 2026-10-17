//! Envelope-based frequency discriminator.
//!
//! Compares the envelopes of the mark and space bandpass filter outputs
//! to decide which tone is dominant. Returns a positive value for mark
//! and a negative value for space.

use crate::filter::Envelope;

/// Attack time constant in milliseconds for the envelope detector.
const ATTACK_MS: f32 = 0.5;

/// Release time constant in milliseconds for the envelope detector.
const RELEASE_MS: f32 = 1.0;

/// Single-pole IIR envelope detector (rectify + lowpass).
fn envelope(sample_rate: f32) -> Envelope<f32> {
    // Convert time constant to single-pole IIR coefficient.
    // alpha = 1 - exp(-1 / (tau * sample_rate))
    let coefficient = |ms: f32| 1.0 - (-1000.0 / (ms * sample_rate)).exp();
    Envelope { attack: coefficient(ATTACK_MS), release: coefficient(RELEASE_MS), level: 0.0 }
}

/// Frequency discriminator comparing mark and space envelopes.
pub(crate) struct Discriminator {
    mark_env: Envelope<f32>,
    space_env: Envelope<f32>,
}

impl Discriminator {
    /// Create a new discriminator for the given sample rate.
    pub fn new(sample_rate: f32) -> Self {
        Self { mark_env: envelope(sample_rate), space_env: envelope(sample_rate) }
    }

    /// Decide mark vs space from the bandpass filter outputs.
    ///
    /// Returns a positive value when mark dominates, negative when space dominates.
    pub fn decide(&mut self, mark_sample: f32, space_sample: f32) -> f32 {
        let mark_level = self.mark_env.push(mark_sample);
        let space_level = self.space_env.push(space_sample);
        mark_level - space_level
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strategy;

    const SAMPLE_RATE: f32 = 48000.0;

    #[test]
    fn the_envelopes_follow_at_the_baud_rate() {
        let detector = Discriminator::new(9600.0);
        for envelope in [detector.mark_env, detector.space_env] {
            assert!((envelope.attack - 0.544_06).abs() < 1e-5, "{}", envelope.attack);
            assert_eq!(envelope.release, envelope.attack);
        }
    }

    #[test]
    fn constant_mark_gives_positive() {
        let mut disc = Discriminator::new(SAMPLE_RATE);

        // Strong mark signal, weak space signal.
        let mark_samples = strategy::sine(1200.0, SAMPLE_RATE, 2400);
        let space_samples = vec![0.0f32; 2400];

        let mut last_output = 0.0;
        for i in 0..2400 {
            last_output = disc.decide(mark_samples[i], space_samples[i]);
        }

        assert!(last_output > 0.0, "Expected positive output for mark, got {last_output}");
    }

    #[test]
    fn constant_space_gives_negative() {
        let mut disc = Discriminator::new(SAMPLE_RATE);

        // Weak mark signal, strong space signal.
        let mark_samples = vec![0.0f32; 2400];
        let space_samples = strategy::sine(2200.0, SAMPLE_RATE, 2400);

        let mut last_output = 0.0;
        for i in 0..2400 {
            last_output = disc.decide(mark_samples[i], space_samples[i]);
        }

        assert!(last_output < 0.0, "Expected negative output for space, got {last_output}");
    }

    #[test]
    fn equal_signals_near_zero() {
        let mut disc = Discriminator::new(SAMPLE_RATE);

        // Equal amplitude mark and space.
        let mark_samples = strategy::sine(1200.0, SAMPLE_RATE, 4800);
        let space_samples = strategy::sine(2200.0, SAMPLE_RATE, 4800);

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

#[cfg(test)]
mod properties {
    use proptest::prelude::*;

    use super::*;
    use crate::strategy;

    const RELATIVE_TOLERANCE: f64 = 1e-4;

    fn sample_rate() -> impl Strategy<Value = f32> {
        prop::sample::select(vec![9600.0f32, 22050.0, 44100.0, 48000.0])
    }

    proptest! {
        #![proptest_config(strategy::config())]

        #[test]
        fn the_envelope_stays_between_zero_and_the_largest_magnitude_so_far(
            sample_rate in sample_rate(),
            x in prop::collection::vec(-10.0f32..=10.0, 1..=2048),
        ) {
            let mut detector = envelope(sample_rate);
            let mut high = 0.0f32;
            for sample in x {
                high = high.max(sample.abs());
                let envelope = detector.push(sample);
                prop_assert!((0.0..=high).contains(&envelope), "envelope {envelope} over {high}");
            }
        }

        #[test]
        fn a_constant_magnitude_is_approached_at_the_attack_rate(
            sample_rate in sample_rate(),
            magnitude in 1e-3f32..=10.0,
            signs in prop::collection::vec(any::<bool>(), 1..=2048),
        ) {
            let mut detector = envelope(sample_rate);
            let keep = 1.0 - f64::from(detector.attack);
            for (n, positive) in signs.into_iter().enumerate() {
                let envelope = detector.push(if positive { magnitude } else { -magnitude });
                let expected = f64::from(magnitude) * (1.0 - keep.powi(n as i32 + 1));
                prop_assert!((f64::from(envelope) - expected).abs() <= RELATIVE_TOLERANCE * expected,
                    "sample {n}: {envelope} against {expected}");
            }
        }

        #[test]
        fn a_mark_never_weaker_than_the_space_never_decides_space(
            sample_rate in sample_rate(),
            pairs in prop::collection::vec((-1.0f32..=1.0, 0.0f32..=1.0), 1..=2048),
        ) {
            let mut discriminator = Discriminator::new(sample_rate);
            for (n, (mark, fraction)) in pairs.into_iter().enumerate() {
                let decision = discriminator.decide(mark, mark * fraction);
                prop_assert!(decision >= 0.0, "sample {n}: {decision}");
            }
        }
    }
}

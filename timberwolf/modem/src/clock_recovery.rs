//! Digital phase-locked loop (DPLL) for bit clock recovery.
//!
//! Recovers the bit clock from the discriminator output by tracking
//! zero-crossings and nudging the phase accumulator.

use crate::transitions::Transitions;

/// DPLL bit clock recovery.
pub(crate) struct ClockRecovery {
    /// Phase accumulator (0.0 to 1.0 represents one bit period).
    phase: f32,
    /// Phase increment per sample.
    phase_inc: f32,
    /// Previous discriminator sample (for zero-crossing detection).
    last_sample: f32,
    /// The fraction of the phase error that is corrected at each
    /// zero-crossing.  Higher values track faster but are noisier.
    phase_correction: f32,
    interpolate: bool,
    transitions: Transitions,
}

impl ClockRecovery {
    /// Create with a custom phase correction factor.
    pub fn new(sample_rate: f32, baud_rate: f32, correction: f32) -> Self {
        Self {
            phase: 0.0,
            phase_inc: baud_rate / sample_rate,
            last_sample: 0.0,
            phase_correction: correction,
            interpolate: false,
            transitions: Transitions::new(baud_rate / sample_rate),
        }
    }

    pub fn interpolating(sample_rate: f32, baud_rate: f32, correction: f32) -> Self {
        Self { interpolate: true, ..Self::new(sample_rate, baud_rate, correction) }
    }

    pub(crate) fn starting_at(self, phase: f32) -> Self {
        Self { phase, ..self }
    }

    /// Feed one discriminator output sample.
    ///
    /// Returns `Some(decision)` when the clock fires, which is once per bit
    /// period.  The decision is the discriminator output at the clock edge,
    /// positive for mark and negative for space.
    pub fn push_sample(&mut self, sample: f32) -> Option<f32> {
        // Detect zero-crossing: sign change between this and last sample.
        let previous = self.last_sample;
        let crossed = (previous >= 0.0) != (sample >= 0.0);
        self.last_sample = sample;
        self.transitions.push(crossed.then_some(previous / (previous - sample)));

        if crossed {
            // The loop samples when the phase wraps, so transitions should
            // fall in the middle of the bit, at phase 0.5.  As in Dire
            // Wolf's DPLL, move the phase toward 0.5 by a fraction of its
            // distance from it.  A transition at the sampling instant is
            // the furthest away and moves the phase the most.
            self.phase += (0.5 - self.crossing(previous, sample)) * self.phase_correction;
        }

        let start = self.phase;
        self.phase += self.phase_inc;

        if self.phase >= 1.0 {
            self.phase -= 1.0;
            // Sample the bit at the clock edge: positive = mark.
            Some(self.decision(start, previous, sample))
        } else {
            None
        }
    }

    pub(crate) fn detects_data(&self) -> bool {
        self.transitions.show_data()
    }

    pub(crate) fn forget_transitions(&mut self) {
        self.transitions.forget();
    }

    fn crossing(&self, previous: f32, sample: f32) -> f32 {
        if self.interpolate {
            self.phase + previous / (previous - sample) * self.phase_inc
        } else {
            self.phase
        }
    }

    fn decision(&self, start: f32, previous: f32, sample: f32) -> f32 {
        if self.interpolate {
            previous + (1.0 - start) / self.phase_inc * (sample - previous)
        } else {
            sample
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_PHASE_CORRECTION: f32 = 0.75;
    const SAMPLE_RATE: f32 = 48000.0;
    const BAUD_RATE: f32 = 1200.0;

    #[test]
    fn recovers_clean_square_wave() {
        let mut clock = ClockRecovery::new(SAMPLE_RATE, BAUD_RATE, TEST_PHASE_CORRECTION);
        let samples_per_bit = (SAMPLE_RATE / BAUD_RATE) as usize;

        // Generate a clean alternating square wave: +1 for one bit, -1 for next.
        let num_bits = 20;
        let mut samples = Vec::new();
        for bit_idx in 0..num_bits {
            let value = if bit_idx % 2 == 0 { 1.0f32 } else { -1.0 };
            for _ in 0..samples_per_bit {
                samples.push(value);
            }
        }

        let mut recovered_bits = Vec::new();
        for &s in &samples {
            if let Some(decision) = clock.push_sample(s) {
                recovered_bits.push(decision >= 0.0);
            }
        }

        // Should recover approximately the right number of bits.
        // Allow +-2 due to clock startup.
        let expected = num_bits;
        assert!(
            (recovered_bits.len() as i32 - expected).unsigned_abs() <= 2,
            "Expected ~{expected} bits, got {}",
            recovered_bits.len()
        );

        // After the first couple of startup bits, the pattern should be alternating.
        // Skip first 3 bits for PLL lock.
        if recovered_bits.len() > 5 {
            let stable = &recovered_bits[3..];
            let mut alternating_count = 0;
            for window in stable.windows(2) {
                if window[0] != window[1] {
                    alternating_count += 1;
                }
            }
            let ratio = alternating_count as f32 / (stable.len() - 1) as f32;
            assert!(ratio > 0.8, "Expected mostly alternating bits after lock, got ratio {ratio}");
        }
    }

    #[test]
    fn recovers_constant_mark() {
        let mut clock = ClockRecovery::new(SAMPLE_RATE, BAUD_RATE, TEST_PHASE_CORRECTION);
        let samples_per_bit = (SAMPLE_RATE / BAUD_RATE) as usize;

        // Constant positive signal (all marks).
        let num_bits = 20;
        let samples: Vec<f32> = vec![1.0; num_bits * samples_per_bit];

        let mut recovered_bits = Vec::new();
        for &s in &samples {
            if let Some(decision) = clock.push_sample(s) {
                recovered_bits.push(decision >= 0.0);
            }
        }

        // All bits should be true (mark = positive).
        let mark_count = recovered_bits.iter().filter(|&&b| b).count();
        assert!(
            mark_count == recovered_bits.len(),
            "Expected all marks, got {mark_count}/{}",
            recovered_bits.len()
        );
    }

    fn decisions(mut clock: ClockRecovery, samples: &[f32]) -> Vec<Option<bool>> {
        samples.iter().map(|&s| clock.push_sample(s).map(|decision| decision >= 0.0)).collect()
    }

    #[test]
    fn a_loop_started_half_a_bit_in_fires_half_a_bit_early_on_the_sample_itself() {
        let mut clock = ClockRecovery::new(4800.0, BAUD_RATE, 0.5).starting_at(0.5);
        let fired: Vec<Option<f32>> = [1.0, 1.0, 1.0, 1.0, 1.0, 1.0]
            .iter()
            .map(|&sample| clock.push_sample(sample))
            .collect();
        assert_eq!(fired, [None, Some(1.0), None, None, None, Some(1.0)]);
    }

    #[test]
    fn the_interpolating_loop_decides_on_the_discriminator_at_the_instant_its_phase_wraps() {
        let clock = ClockRecovery::interpolating(3200.0, BAUD_RATE, 0.0);
        assert_eq!(
            decisions(clock, &[1.0, 1.0, -0.4, -1.0, -1.0, 1.0]),
            [None, None, Some(true), None, None, Some(false)]
        );
    }

    #[test]
    fn the_interpolating_loop_pulls_the_instant_of_a_crossing_to_mid_bit() {
        let clock = ClockRecovery::interpolating(4800.0, BAUD_RATE, 1.0);
        assert_eq!(
            decisions(clock, &[1.0, 1.0, 1.0, -1.0, -1.0, -1.0, -1.0, -1.0, -1.0]),
            [None, None, None, None, None, Some(false), None, None, None]
        );
    }

    #[test]
    fn custom_correction_recovers() {
        let mut clock = ClockRecovery::new(SAMPLE_RATE, BAUD_RATE, 0.5);
        let samples_per_bit = (SAMPLE_RATE / BAUD_RATE) as usize;

        let num_bits = 20;
        let mut samples = Vec::new();
        for bit_idx in 0..num_bits {
            let value = if bit_idx % 2 == 0 { 1.0f32 } else { -1.0 };
            for _ in 0..samples_per_bit {
                samples.push(value);
            }
        }

        let mut recovered_bits = Vec::new();
        for &s in &samples {
            if let Some(decision) = clock.push_sample(s) {
                recovered_bits.push(decision >= 0.0);
            }
        }

        assert!(
            (recovered_bits.len() as i32 - num_bits).unsigned_abs() <= 2,
            "Expected ~{num_bits} bits, got {}",
            recovered_bits.len()
        );
    }
}

#[cfg(test)]
mod properties {
    use proptest::prelude::*;

    use super::*;
    use crate::afsk::BAUD_RATE;
    use crate::strategy::{self, Clock, clocked_bits, locked};

    /// The largest rate error that the loop tolerates, as a fraction of the
    /// baud rate.
    const RATE_ERROR: f64 = 0.01;
    const DECIMATED_RATE_ERROR: f64 = 0.0075;
    /// The roll-off of the pulses given to the loop.
    const ROLLOFF: f64 = 1.0;
    /// The 1010 preamble ahead of the data, in symbols.
    const PREAMBLE: usize = 64;
    /// The number of bits within which the loop must lock.
    const LOCK: usize = PREAMBLE;

    /// Returns the bits recovered by a loop with this `sample_rate` and
    /// `correction`.  The signal for `bits` starts `phase` of a bit before
    /// its sampling instant, and its clock is off by `rate_error`.
    fn recover(
        sample_rate: f32,
        correction: f32,
        bits: &[bool],
        phase: f64,
        rate_error: f64,
    ) -> Vec<bool> {
        recover_with(
            ClockRecovery::new(sample_rate, BAUD_RATE, correction),
            sample_rate,
            bits,
            phase,
            rate_error,
        )
    }

    fn recover_with(
        mut recovery: ClockRecovery,
        sample_rate: f32,
        bits: &[bool],
        phase: f64,
        rate_error: f64,
    ) -> Vec<bool> {
        let clock =
            Clock { samples_per_symbol: f64::from(sample_rate / BAUD_RATE), phase, rate_error };
        let levels: Vec<f32> = bits.iter().map(|&bit| if bit { 1.0 } else { -1.0 }).collect();
        clock
            .raised_cosine(&levels, ROLLOFF)
            .into_iter()
            .filter_map(|sample| recovery.push_sample(sample))
            .map(|decision| decision >= 0.0)
            .collect()
    }

    #[test]
    fn a_transition_at_the_sampling_instant_is_corrected() {
        let bits: Vec<bool> = (0..PREAMBLE)
            .map(|i| i % 2 == 0)
            .chain((0..300).map(|i| (i * 7 + 3) % 11 < 5))
            .collect();
        assert_eq!(locked(&recover(48000.0, 0.05, &bits, 0.006, 36e-6), &bits, LOCK), Ok(()));
    }

    proptest! {
        #![proptest_config(strategy::config())]

        #[test]
        fn the_loop_locks_to_any_phase_within_its_rate_error(
            sample_rate in prop::sample::select(vec![22050.0f32, 44100.0, 48000.0]),
            correction in 0.05f32..=0.1,
            phase in 0.0f64..1.0,
            rate_error in -RATE_ERROR..=RATE_ERROR,
            bits in clocked_bits(PREAMBLE, 6, 300),
        ) {
            let recovered = recover(sample_rate, correction, &bits, phase, rate_error);
            prop_assert_eq!(locked(&recovered, &bits, LOCK), Ok(()));
        }

        #[test]
        fn the_loop_locks_at_the_decimated_rates_to_any_phase_within_its_rate_error(
            sample_rate in prop::sample::select(vec![7200.0f32, 9600.0, 11025.0, 12000.0, 16000.0]),
            correction in 0.05f32..=0.35,
            phase in 0.0f64..1.0,
            rate_error in -DECIMATED_RATE_ERROR..=DECIMATED_RATE_ERROR,
            bits in clocked_bits(PREAMBLE, 6, 300),
        ) {
            let recovered = recover(sample_rate, correction, &bits, phase, rate_error);
            prop_assert_eq!(locked(&recovered, &bits, LOCK), Ok(()));
        }

        #[test]
        fn the_interpolating_loop_locks_to_any_phase_within_its_rate_error(
            sample_rate in prop::sample::select(vec![7200.0f32, 9600.0, 11025.0, 12000.0, 16000.0, 22050.0, 44100.0, 48000.0]),
            correction in 0.05f32..=0.35,
            phase in 0.0f64..1.0,
            rate_error in -RATE_ERROR..=RATE_ERROR,
            bits in clocked_bits(PREAMBLE, 6, 300),
        ) {
            let clock = ClockRecovery::interpolating(sample_rate, BAUD_RATE, correction);
            let recovered = recover_with(clock, sample_rate, &bits, phase, rate_error);
            prop_assert_eq!(locked(&recovered, &bits, LOCK), Ok(()));
        }
    }
}

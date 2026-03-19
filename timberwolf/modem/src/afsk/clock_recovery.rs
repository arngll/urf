//! Digital phase-locked loop (DPLL) for bit clock recovery.
//!
//! Recovers the 1200 baud bit clock from the discriminator output by
//! tracking zero-crossings and nudging the phase accumulator.

/// Default phase correction factor applied on zero-crossings.
#[allow(dead_code)] // used by ClockRecovery::new(), which is test-only
const DEFAULT_PHASE_CORRECTION: f32 = 0.75;

/// DPLL bit clock recovery.
pub(crate) struct ClockRecovery {
    /// Phase accumulator (0.0 to 1.0 represents one bit period).
    phase: f32,
    /// Phase increment per sample.
    phase_inc: f32,
    /// Previous discriminator sample (for zero-crossing detection).
    last_sample: f32,
    /// Phase correction factor — fraction of phase error to correct per
    /// zero-crossing.  Higher values track faster but are noisier.
    phase_correction: f32,
}

impl ClockRecovery {
    /// Create a new clock recovery for the given sample and baud rates.
    #[allow(dead_code)] // used in tests
    pub fn new(sample_rate: f32, baud_rate: f32) -> Self {
        Self {
            phase: 0.0,
            phase_inc: baud_rate / sample_rate,
            last_sample: 0.0,
            phase_correction: DEFAULT_PHASE_CORRECTION,
        }
    }

    /// Create with a custom phase correction factor.
    pub fn with_correction(sample_rate: f32, baud_rate: f32, correction: f32) -> Self {
        Self {
            phase: 0.0,
            phase_inc: baud_rate / sample_rate,
            last_sample: 0.0,
            phase_correction: correction,
        }
    }

    /// Feed one discriminator output sample.
    ///
    /// Returns `Some(bit)` when the clock fires (one bit period elapsed).
    /// The bit value is `true` for mark (positive discriminator) and
    /// `false` for space (negative discriminator).
    pub fn push_sample(&mut self, sample: f32) -> Option<bool> {
        // Detect zero-crossing: sign change between this and last sample.
        let crossed = (self.last_sample >= 0.0) != (sample >= 0.0);
        self.last_sample = sample;

        if crossed {
            // Nudge phase toward the ideal transition point (0.0 / 1.0 boundary).
            // The phase error is the distance from the nearest boundary.
            // If phase < 0.5, we are early — transition happened before mid-bit,
            //   error = phase, push forward.
            // If phase >= 0.5, we are late — transition happened after mid-bit,
            //   error = 1.0 - phase, pull back.
            if self.phase < 0.5 {
                self.phase += self.phase * self.phase_correction;
            } else {
                self.phase -= (1.0 - self.phase) * self.phase_correction;
            }
        }

        self.phase += self.phase_inc;

        if self.phase >= 1.0 {
            self.phase -= 1.0;
            // Sample the bit at the clock edge: positive = mark = true.
            Some(sample >= 0.0)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_RATE: f32 = 48000.0;
    const BAUD_RATE: f32 = 1200.0;

    #[test]
    fn recovers_clean_square_wave() {
        let mut clock = ClockRecovery::new(SAMPLE_RATE, BAUD_RATE);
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
            if let Some(bit) = clock.push_sample(s) {
                recovered_bits.push(bit);
            }
        }

        // Should recover approximately the right number of bits.
        // Allow +-2 due to clock startup.
        let expected = num_bits;
        assert!(
            (recovered_bits.len() as i32 - expected as i32).unsigned_abs() <= 2,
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
            assert!(
                ratio > 0.8,
                "Expected mostly alternating bits after lock, got ratio {ratio}"
            );
        }
    }

    #[test]
    fn recovers_constant_mark() {
        let mut clock = ClockRecovery::new(SAMPLE_RATE, BAUD_RATE);
        let samples_per_bit = (SAMPLE_RATE / BAUD_RATE) as usize;

        // Constant positive signal (all marks).
        let num_bits = 20;
        let samples: Vec<f32> = vec![1.0; num_bits * samples_per_bit];

        let mut recovered_bits = Vec::new();
        for &s in &samples {
            if let Some(bit) = clock.push_sample(s) {
                recovered_bits.push(bit);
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

    #[test]
    fn custom_correction_recovers() {
        let mut clock = ClockRecovery::with_correction(SAMPLE_RATE, BAUD_RATE, 0.5);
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
            if let Some(bit) = clock.push_sample(s) {
                recovered_bits.push(bit);
            }
        }

        assert!(
            (recovered_bits.len() as i32 - num_bits as i32).unsigned_abs() <= 2,
            "Expected ~{num_bits} bits, got {}",
            recovered_bits.len()
        );
    }
}

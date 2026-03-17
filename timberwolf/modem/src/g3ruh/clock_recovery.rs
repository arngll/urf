//! DPLL clock recovery for G3RUH 9600 baud.
//!
//! Same zero-crossing DPLL structure as the AFSK clock recovery, but tuned
//! for 9600 baud where there are only ~5 samples per bit at 48 kHz. The
//! tighter loop bandwidth compensates for the reduced oversampling ratio.

/// Baud rate for G3RUH 9600.
const BAUD_RATE: f32 = 9600.0;

/// Default phase correction factor.
///
/// With only ~5 samples/bit at 48 kHz, the DPLL needs a more aggressive
/// correction factor than AFSK 1200 (which has ~40 samples/bit).
const DEFAULT_PHASE_CORRECTION: f32 = 0.20;

/// DPLL bit clock recovery for G3RUH 9600 baud.
pub struct G3ruhClockRecovery {
    /// Phase accumulator (0.0 to 1.0 represents one bit period).
    phase: f32,
    /// Phase increment per sample (baud_rate / sample_rate).
    phase_inc: f32,
    /// Previous sample value for zero-crossing detection.
    last_sample: f32,
    /// Fraction of phase error corrected per zero-crossing.
    phase_correction: f32,
}

impl G3ruhClockRecovery {
    /// Create clock recovery for the given sample rate.
    pub fn new(sample_rate: f32) -> Self {
        Self {
            phase: 0.0,
            phase_inc: BAUD_RATE / sample_rate,
            last_sample: 0.0,
            phase_correction: DEFAULT_PHASE_CORRECTION,
        }
    }

    /// Create with a custom phase correction factor.
    #[cfg(test)]
    pub fn with_correction(sample_rate: f32, correction: f32) -> Self {
        Self {
            phase: 0.0,
            phase_inc: BAUD_RATE / sample_rate,
            last_sample: 0.0,
            phase_correction: correction,
        }
    }

    /// Feed one filtered sample.
    ///
    /// Returns `Some(bit)` when the clock fires (one bit period elapsed).
    /// The bit value is `true` for positive sample, `false` for negative.
    pub fn push_sample(&mut self, sample: f32) -> Option<bool> {
        // Detect zero-crossing.
        let crossed = (self.last_sample >= 0.0) != (sample >= 0.0);
        self.last_sample = sample;

        if crossed {
            // Nudge phase toward the ideal transition point (boundary at 0.0/1.0).
            // Transitions should occur near the bit boundary, so the optimal
            // phase at a transition is 0.0 (or equivalently 1.0).
            if self.phase < 0.5 {
                // Early transition: push phase forward (toward 1.0).
                self.phase += self.phase * self.phase_correction;
            } else {
                // Late transition: pull phase back (toward 0.0 of next bit).
                self.phase -= (1.0 - self.phase) * self.phase_correction;
            }
        }

        let prev_phase = self.phase;
        self.phase += self.phase_inc;

        if self.phase >= 1.0 {
            self.phase -= 1.0;
        }

        // Sample at mid-symbol: fire when phase crosses 0.5.
        // Transitions occur near phase=0.0 (bit boundary), so the eye
        // is most open at phase=0.5.
        if prev_phase < 0.5 && self.phase >= 0.5 {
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

    #[test]
    fn recovers_clean_square_wave() {
        let mut clock = G3ruhClockRecovery::new(SAMPLE_RATE);
        let samples_per_bit = (SAMPLE_RATE / BAUD_RATE) as usize; // 5

        // Generate alternating square wave.
        let num_bits = 40;
        let mut samples = Vec::new();
        for bit_idx in 0..num_bits {
            let value = if bit_idx % 2 == 0 { 1.0_f32 } else { -1.0 };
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
        let count_diff = (recovered_bits.len() as i32 - num_bits as i32).unsigned_abs();
        assert!(
            count_diff <= 3,
            "Expected ~{num_bits} bits, got {}",
            recovered_bits.len()
        );

        // After lock-in, bits should alternate.
        if recovered_bits.len() > 8 {
            let stable = &recovered_bits[5..];
            let transitions: usize = stable.windows(2).filter(|w| w[0] != w[1]).count();
            let ratio = transitions as f32 / (stable.len() - 1) as f32;
            assert!(
                ratio > 0.75,
                "Expected mostly alternating bits, got transition ratio {ratio}"
            );
        }
    }

    #[test]
    fn recovers_constant_positive() {
        let mut clock = G3ruhClockRecovery::new(SAMPLE_RATE);
        let samples_per_bit = (SAMPLE_RATE / BAUD_RATE) as usize;

        // Constant positive (all true bits).
        let num_bits = 30;
        let samples: Vec<f32> = vec![1.0; num_bits * samples_per_bit];

        let mut recovered_bits = Vec::new();
        for &s in &samples {
            if let Some(bit) = clock.push_sample(s) {
                recovered_bits.push(bit);
            }
        }

        // All recovered bits should be true.
        let true_count = recovered_bits.iter().filter(|&&b| b).count();
        assert_eq!(
            true_count,
            recovered_bits.len(),
            "Expected all true, got {true_count}/{}",
            recovered_bits.len()
        );
    }

    #[test]
    fn recovers_known_pattern() {
        let mut clock = G3ruhClockRecovery::new(SAMPLE_RATE);
        let samples_per_bit = (SAMPLE_RATE / BAUD_RATE) as usize;

        // Pattern: alternating for lock, then known data.
        let lock_bits: Vec<bool> = (0..20).map(|i| i % 2 == 0).collect();
        let data_bits = [true, true, false, true, false, false, true, true];

        let mut samples = Vec::new();
        for &bit in lock_bits.iter().chain(data_bits.iter()) {
            let val = if bit { 1.0_f32 } else { -1.0 };
            for _ in 0..samples_per_bit {
                samples.push(val);
            }
        }

        let mut recovered = Vec::new();
        for &s in &samples {
            if let Some(bit) = clock.push_sample(s) {
                recovered.push(bit);
            }
        }

        // The data pattern should appear somewhere in the recovered bits.
        let found = recovered.windows(data_bits.len()).any(|w| w == data_bits);

        assert!(
            found,
            "Data pattern not found in recovered bits.\nRecovered: {recovered:?}"
        );
    }

    #[test]
    fn custom_correction_recovers() {
        let mut clock = G3ruhClockRecovery::with_correction(SAMPLE_RATE, 0.4);
        let samples_per_bit = (SAMPLE_RATE / BAUD_RATE) as usize;

        let num_bits = 30;
        let mut samples = Vec::new();
        for bit_idx in 0..num_bits {
            let value = if bit_idx % 2 == 0 { 1.0_f32 } else { -1.0 };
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

        let count_diff = (recovered_bits.len() as i32 - num_bits as i32).unsigned_abs();
        assert!(
            count_diff <= 3,
            "Expected ~{num_bits} bits, got {}",
            recovered_bits.len()
        );
    }

    #[test]
    fn works_at_44100() {
        let sample_rate = 44100.0;
        let mut clock = G3ruhClockRecovery::new(sample_rate);
        let samples_per_bit = (sample_rate / BAUD_RATE).round() as usize;

        let num_bits = 40;
        let mut samples = Vec::new();
        for bit_idx in 0..num_bits {
            let value = if bit_idx % 2 == 0 { 1.0_f32 } else { -1.0 };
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

        let count_diff = (recovered_bits.len() as i32 - num_bits as i32).unsigned_abs();
        assert!(
            count_diff <= 4,
            "Expected ~{num_bits} bits at 44100, got {}",
            recovered_bits.len()
        );
    }
}

//! Mueller & Müller timing recovery for G3RUH 9600.
//!
//! Symbol-rate timing recovery using the M&M timing error detector:
//!
//!   e[n] = a[n-1] * y[n] - a[n] * y[n-1]
//!
//! where a[n] is the decided symbol (+/-1) and y[n] is the interpolated
//! sample at the estimated optimal timing instant.
//!
//! Uses linear interpolation between input samples for fractional delay.
//! A PI loop filter smooths the timing error and adjusts the sampling
//! phase.

/// PI loop filter proportional gain.
const KP: f32 = 0.10;

/// PI loop filter integral gain.
const KI: f32 = 0.0002;

/// Mueller & Müller timing recovery.
pub(crate) struct MuellerMuller {
    /// Nominal samples per symbol.
    sps: f32,
    /// Fractional sample counter. When >= sps, a symbol is ready.
    counter: f32,
    /// Timing adjustment from the loop filter (added to sps each symbol).
    timing_adj: f32,
    /// PI loop filter integrator.
    integrator: f32,
    /// Previous input sample (for linear interpolation).
    prev_sample: f32,
    /// Previous interpolated on-time value y[n-1].
    prev_y: f32,
    /// Previous hard decision a[n-1].
    prev_a: f32,
    /// Whether we've output at least one symbol (need prev values).
    started: bool,
}

impl MuellerMuller {
    pub fn new(sample_rate: f32, baud_rate: f32) -> Self {
        Self {
            sps: sample_rate / baud_rate,
            counter: 0.0,
            timing_adj: 0.0,
            integrator: 0.0,
            prev_sample: 0.0,
            prev_y: 0.0,
            prev_a: 0.0,
            started: false,
        }
    }

    /// Feed one input sample. Returns Some(bit) when a symbol timing
    /// instant is reached.
    pub fn push_sample(&mut self, sample: f32) -> Option<bool> {
        self.counter += 1.0;

        // Check if we've reached the next symbol timing instant.
        let threshold = self.sps + self.timing_adj;
        if self.counter < threshold {
            self.prev_sample = sample;
            return None;
        }

        // Interpolate: the optimal sampling point is at `threshold`
        // samples after the last symbol. We're now at `counter` samples.
        // The fractional position between prev_sample and sample is:
        let overshoot = self.counter - threshold;
        let frac = 1.0 - overshoot; // 0..1, where 1 = at current sample
        let y = self.prev_sample + frac * (sample - self.prev_sample);

        self.counter = overshoot; // carry over for next symbol
        self.prev_sample = sample;

        // Hard decision.
        let a = if y >= 0.0 { 1.0_f32 } else { -1.0 };
        let bit = y >= 0.0;

        if self.started {
            // M&M timing error detector.
            let error = self.prev_a * y - a * self.prev_y;

            // PI loop filter.
            self.integrator += KI * error;
            self.timing_adj = (KP * error + self.integrator).clamp(-0.5, 0.5);
        }

        self.prev_y = y;
        self.prev_a = a;
        self.started = true;

        Some(bit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovers_clean_square_wave() {
        let sample_rate = 48000.0;
        let baud_rate = 9600.0;
        let samples_per_bit = (sample_rate / baud_rate) as usize;
        let mut mm = MuellerMuller::new(sample_rate, baud_rate);

        let num_bits = 50;
        let mut samples = Vec::new();
        for bit_idx in 0..num_bits {
            let val = if bit_idx % 2 == 0 { 1.0_f32 } else { -1.0 };
            for _ in 0..samples_per_bit {
                samples.push(val);
            }
        }

        let mut bits = Vec::new();
        for &s in &samples {
            if let Some(bit) = mm.push_sample(s) {
                bits.push(bit);
            }
        }

        let diff = (bits.len() as i32 - num_bits as i32).unsigned_abs();
        assert!(diff <= 3, "Expected ~{num_bits} bits, got {}", bits.len());

        // After lock, should be mostly alternating.
        if bits.len() > 10 {
            let stable = &bits[5..];
            let transitions: usize = stable.windows(2).filter(|w| w[0] != w[1]).count();
            let ratio = transitions as f32 / (stable.len() - 1) as f32;
            assert!(
                ratio > 0.75,
                "Expected alternating after lock, got ratio {ratio}"
            );
        }
    }

    #[test]
    fn recovers_with_phase_offset() {
        // Signal starts at a non-zero phase offset.
        let sample_rate = 48000.0;
        let baud_rate = 9600.0;
        let samples_per_bit = (sample_rate / baud_rate) as usize;
        let mut mm = MuellerMuller::new(sample_rate, baud_rate);

        let num_bits = 60;
        let offset = 3; // start 3 samples into the first bit
        let mut samples = vec![1.0f32; offset]; // partial first bit
        for bit_idx in 0..num_bits {
            let val = if bit_idx % 2 == 0 { 1.0_f32 } else { -1.0 };
            for _ in 0..samples_per_bit {
                samples.push(val);
            }
        }

        let mut bits = Vec::new();
        for &s in &samples {
            if let Some(bit) = mm.push_sample(s) {
                bits.push(bit);
            }
        }

        // Should still recover approximately the right count.
        let diff = (bits.len() as i32 - num_bits as i32).unsigned_abs();
        assert!(diff <= 5, "Expected ~{num_bits} bits, got {}", bits.len());
    }
}

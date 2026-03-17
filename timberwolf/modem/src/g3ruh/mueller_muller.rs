//! Mueller & Müller timing recovery for G3RUH 9600.
//!
//! Symbol-rate timing recovery that doesn't require upsampling. Uses the
//! M&M timing error detector:
//!
//!   e[n] = a[n-1] * y[n] - a[n] * y[n-1]
//!
//! where a[n] is the decided symbol (+/-1) and y[n] is the interpolated
//! sample at the estimated optimal timing instant.
//!
//! The fractional delay is tracked by a PI (proportional-integral) loop
//! filter that adjusts a phase accumulator. The actual sample value at
//! the fractional delay is computed via polyphase interpolation of the
//! input signal.

use super::polyphase::PolyphaseInterpolator;

/// PI loop filter proportional gain.
const KP: f32 = 0.01;

/// PI loop filter integral gain.
const KI: f32 = 0.001;

/// Polyphase filter taps for M&M interpolation.
const MM_INTERP_TAPS: usize = 60;

/// Polyphase phases (interpolation resolution).
const MM_PHASES: usize = 32;

/// Mueller & Müller timing recovery.
pub(crate) struct MuellerMuller {
    /// Polyphase interpolator for fractional delay.
    interp: PolyphaseInterpolator,
    /// Samples per symbol at the input rate.
    samples_per_sym: f32,
    /// Input sample buffer (circular, holds enough for interpolation).
    input_buf: Vec<f32>,
    input_pos: usize,
    /// Phase accumulator (fractional sample position within a symbol).
    mu: f32,
    /// Loop filter integrator state.
    integrator: f32,
    /// Previous on-time sample value (y[n-1]).
    prev_y: f32,
    /// Previous decided symbol (a[n-1]).
    prev_a: f32,
    /// Sample counter since last symbol output.
    sample_count: f32,
}

impl MuellerMuller {
    pub fn new(sample_rate: f32, baud_rate: f32) -> Self {
        let samples_per_sym = sample_rate / baud_rate;
        // The polyphase interpolator with MM_PHASES phases gives us
        // 1/MM_PHASES sample resolution in fractional delay.
        let interp = PolyphaseInterpolator::new(MM_PHASES, MM_INTERP_TAPS, sample_rate);
        let buf_len = (MM_INTERP_TAPS / MM_PHASES) + 2; // sub-filter length + margin
        Self {
            interp,
            samples_per_sym,
            input_buf: vec![0.0; buf_len],
            input_pos: 0,
            mu: 0.0,
            integrator: 0.0,
            prev_y: 0.0,
            prev_a: 0.0,
            sample_count: 0.0,
        }
    }

    /// Feed one input sample. Returns Some(decided_bit) when a symbol
    /// timing instant is reached.
    pub fn push_sample(&mut self, sample: f32) -> Option<bool> {
        // Store input sample.
        self.input_buf[self.input_pos] = sample;
        self.input_pos = (self.input_pos + 1) % self.input_buf.len();

        self.sample_count += 1.0;

        // Check if we've accumulated enough samples for the next symbol.
        if self.sample_count >= self.samples_per_sym + self.mu {
            self.sample_count -= self.samples_per_sym + self.mu;

            // Interpolate at the current fractional delay.
            let y = self.interpolate_at_current_phase(sample);

            // Hard decision.
            let a = if y >= 0.0 { 1.0_f32 } else { -1.0 };
            let bit = y >= 0.0;

            // M&M timing error detector.
            let error = self.prev_a * y - a * self.prev_y;

            // PI loop filter.
            self.integrator += KI * error;
            let correction = KP * error + self.integrator;

            // Update fractional delay (mu).
            self.mu = correction.clamp(-0.5, 0.5);

            // Save for next symbol.
            self.prev_y = y;
            self.prev_a = a;

            Some(bit)
        } else {
            None
        }
    }

    /// Compute the interpolated sample at the current fractional phase.
    ///
    /// Uses the polyphase interpolator's sub-filters: select the phase
    /// closest to the desired fractional delay, then convolve with the
    /// input buffer.
    fn interpolate_at_current_phase(&self, _current: f32) -> f32 {
        // Map mu to a polyphase phase index.
        // mu is in [-0.5, 0.5] samples. Map to [0, MM_PHASES).
        let frac = (self.mu + 0.5).clamp(0.0, 0.9999);
        let phase = (frac * MM_PHASES as f32) as usize;

        // Convolve the selected sub-filter with the input buffer.
        let sub = &self.interp.sub_filter(phase);
        let sub_len = sub.len();
        let buf_len = self.input_buf.len();
        let mut acc = 0.0_f32;

        for (tap, &coeff) in sub.iter().enumerate() {
            let idx = (self.input_pos + buf_len - 1 - tap) % buf_len;
            acc += coeff * self.input_buf[idx];
        }

        acc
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

        // Alternating +1/-1 at exactly 9600 baud.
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

        // Should recover approximately the right number of bits.
        let diff = (bits.len() as i32 - num_bits as i32).unsigned_abs();
        assert!(diff <= 3, "Expected ~{num_bits} bits, got {}", bits.len());
    }
}

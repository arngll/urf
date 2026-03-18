#![allow(dead_code)]
//! Mueller & Muller timing recovery for G3RUH 9600.
//!
//! Symbol-rate timing recovery using the M&M timing error detector:
//!
//!   e[n] = a[n-1] * y[n] - a[n] * y[n-1]
//!
//! where a[n] is the decided symbol (+/-1) and y[n] is the interpolated
//! sample at the estimated optimal timing instant.
//!
//! Uses 4-point cubic (Catmull-Rom) interpolation between input samples
//! for fractional delay, providing smoother timing estimates than linear
//! interpolation.  A PI loop filter smooths the timing error and adjusts
//! the sampling phase.

/// Default PI loop filter proportional gain.
const DEFAULT_KP: f32 = 0.10;

/// Default PI loop filter integral gain.
const DEFAULT_KI: f32 = 0.0002;

/// Number of previous samples buffered for cubic interpolation.
/// We need y0, y1, y2, y3 where the interpolation point lies between
/// y1 and y2, so we keep the 3 most recent previous samples (y0, y1, y2)
/// and the current sample is y3.
const HISTORY_LEN: usize = 3;

/// 4-point Catmull-Rom cubic interpolation.
///
/// Given samples (y0, y1, y2, y3) and fractional position `t` in [0, 1]
/// between y1 and y2, returns the interpolated value.
fn cubic_interpolate(y0: f32, y1: f32, y2: f32, y3: f32, t: f32) -> f32 {
    let a0 = -0.5 * y0 + 1.5 * y1 - 1.5 * y2 + 0.5 * y3;
    let a1 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
    let a2 = -0.5 * y0 + 0.5 * y2;
    let a3 = y1;
    ((a0 * t + a1) * t + a2) * t + a3
}

/// Mueller & Muller timing recovery.
pub(crate) struct MuellerMuller {
    /// Nominal samples per symbol.
    sps: f32,
    /// Fractional sample counter. When >= sps, a symbol is ready.
    counter: f32,
    /// Timing adjustment from the loop filter (added to sps each symbol).
    timing_adj: f32,
    /// PI loop filter integrator.
    integrator: f32,
    /// Ring buffer of previous input samples for cubic interpolation.
    /// Index 0 is the oldest (y0), index 2 is the most recent (y2).
    /// The current incoming sample serves as y3.
    history: [f32; HISTORY_LEN],
    /// Number of samples received so far (saturates at HISTORY_LEN).
    history_count: u8,
    /// Previous interpolated on-time value y[n-1].
    prev_y: f32,
    /// Previous hard decision a[n-1].
    prev_a: f32,
    /// Whether we've output at least one symbol (need prev values).
    started: bool,
    /// PI loop proportional gain.
    kp: f32,
    /// PI loop integral gain.
    ki: f32,
}

impl MuellerMuller {
    pub fn new(sample_rate: f32, baud_rate: f32) -> Self {
        Self::with_gains(sample_rate, baud_rate, DEFAULT_KP, DEFAULT_KI)
    }

    /// Create with custom PI loop gains.
    pub fn with_gains(sample_rate: f32, baud_rate: f32, kp: f32, ki: f32) -> Self {
        Self {
            sps: sample_rate / baud_rate,
            counter: 0.0,
            timing_adj: 0.0,
            integrator: 0.0,
            history: [0.0; HISTORY_LEN],
            history_count: 0,
            prev_y: 0.0,
            prev_a: 0.0,
            started: false,
            kp,
            ki,
        }
    }

    /// Shift a new sample into the history buffer.
    fn push_history(&mut self, sample: f32) {
        self.history[0] = self.history[1];
        self.history[1] = self.history[2];
        self.history[2] = sample;
        if self.history_count < HISTORY_LEN as u8 {
            self.history_count += 1;
        }
    }

    /// Interpolate at fractional position `t` between history[1] (y1) and
    /// the current sample (y2), using history[0] (y0) and the sample
    /// after y2 (y3) for the cubic fit.
    ///
    /// When insufficient history is available, falls back to linear
    /// interpolation between the two nearest points.
    fn interpolate(&self, current_sample: f32, t: f32) -> f32 {
        // Linear interpolation between the previous sample and current.
        // Cubic (Catmull-Rom) was tested but the y3 extrapolation degraded
        // performance on noisy signals. Linear is robust at 5 samples/bit.
        let prev = self.history[2];
        prev + t * (current_sample - prev)
    }

    /// Feed one input sample. Returns `Some(bit)` when a symbol timing
    /// instant is reached.
    pub fn push_sample(&mut self, sample: f32) -> Option<bool> {
        self.counter += 1.0;

        // Check if we've reached the next symbol timing instant.
        let threshold = self.sps + self.timing_adj;
        if self.counter < threshold {
            self.push_history(sample);
            return None;
        }

        // The optimal sampling point is at `threshold` samples after the
        // last symbol.  We're now at `counter` samples, so we overshot.
        let overshoot = self.counter - threshold;
        let frac = 1.0 - overshoot; // 0..1, fraction between prev and current

        let y = self.interpolate(sample, frac);

        self.counter = overshoot;
        self.push_history(sample);

        // Hard decision.
        let a = if y >= 0.0 { 1.0_f32 } else { -1.0 };
        let bit = y >= 0.0;

        if self.started {
            // M&M timing error detector.
            let error = self.prev_a * y - a * self.prev_y;

            // PI loop filter.
            self.integrator += self.ki * error;
            self.timing_adj = (self.kp * error + self.integrator).clamp(-0.5, 0.5);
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
    fn cubic_interpolate_midpoint() {
        // For a straight line y = x: points (0, 1, 2, 3), t=0.5 should
        // give 1.5 (midpoint between y1=1 and y2=2).
        let result = cubic_interpolate(0.0, 1.0, 2.0, 3.0, 0.5);
        assert!((result - 1.5).abs() < 1e-6, "Expected 1.5, got {result}");
    }

    #[test]
    fn cubic_interpolate_endpoints() {
        let y0 = 0.3;
        let y1 = 1.7;
        let y2 = -0.5;
        let y3 = 2.1;

        // t=0 should return y1.
        let at_zero = cubic_interpolate(y0, y1, y2, y3, 0.0);
        assert!(
            (at_zero - y1).abs() < 1e-6,
            "Expected {y1} at t=0, got {at_zero}"
        );

        // t=1 should return y2.
        let at_one = cubic_interpolate(y0, y1, y2, y3, 1.0);
        assert!(
            (at_one - y2).abs() < 1e-6,
            "Expected {y2} at t=1, got {at_one}"
        );
    }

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

    #[test]
    fn custom_gains_are_applied() {
        let mm = MuellerMuller::with_gains(48000.0, 9600.0, 0.05, 0.001);
        assert!((mm.kp - 0.05).abs() < 1e-9);
        assert!((mm.ki - 0.001).abs() < 1e-9);
    }
}

#![allow(dead_code)]
//! First-order DC-blocking highpass filter.
//!
//! Removes slow DC offset from the input signal while preserving the
//! signal content.  The transfer function is:
//!
//!   y[n] = x[n] - x[n-1] + alpha * y[n-1]
//!
//! With alpha close to 1.0, the cutoff frequency is very low, removing
//! only the DC component without distorting the baseband signal.

/// Pole coefficient for the DC-blocking filter.  alpha = 0.998 gives a
/// -3 dB cutoff around 15 Hz at 48 kHz sample rate.
const ALPHA: f32 = 0.998;

/// First-order IIR highpass filter for DC removal.
pub(crate) struct DcBlocker {
    alpha: f32,
    prev_input: f32,
    prev_output: f32,
}

impl DcBlocker {
    /// Create a new DC blocker with the default pole coefficient.
    pub fn new() -> Self {
        Self {
            alpha: ALPHA,
            prev_input: 0.0,
            prev_output: 0.0,
        }
    }

    /// Process one input sample and return the DC-blocked output.
    pub fn process(&mut self, x: f32) -> f32 {
        let y = x - self.prev_input + self.alpha * self.prev_output;
        self.prev_input = x;
        self.prev_output = y;
        y
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removes_dc_offset() {
        let mut dc = DcBlocker::new();
        // Feed a signal with a large DC offset for enough samples to settle.
        let offset = 2.5_f32;
        let mut last = 0.0;
        for _ in 0..10_000 {
            last = dc.process(offset);
        }
        // After convergence, output should be near zero.
        assert!(
            last.abs() < 0.01,
            "Expected near-zero after DC removal, got {last}"
        );
    }

    #[test]
    fn passes_ac_signal() {
        let mut dc = DcBlocker::new();
        let freq = 9600.0_f32;
        let sample_rate = 48000.0_f32;
        let omega = 2.0 * std::f32::consts::PI * freq / sample_rate;

        // Let filter settle.
        for i in 0..5000 {
            let x = (omega * i as f32).sin();
            dc.process(x);
        }

        // Measure peak output over one cycle.
        let samples_per_cycle = (sample_rate / freq) as usize;
        let mut peak = 0.0_f32;
        for i in 5000..(5000 + samples_per_cycle) {
            let x = (omega * i as f32).sin();
            let y = dc.process(x);
            peak = peak.max(y.abs());
        }

        // AC signal should pass through with minimal attenuation.
        assert!(peak > 0.95, "Expected AC passthrough near 1.0, got {peak}");
    }
}

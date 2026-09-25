//! Costas loop carrier/phase recovery for PSK.
//!
//! A decision-directed PLL that tracks the carrier phase of a PSK
//! signal.  Uses constellation decisions to estimate phase error,
//! then corrects the input sample.
//!
//! The loop has a 4-fold phase ambiguity for QPSK (any 90° rotation
//! maps to a valid constellation).  Resolution requires a known
//! preamble or differential encoding.

use crate::iq::Iq;
use crate::psk::constellation::{Constellation, demap};

/// Costas loop for carrier/phase recovery.
pub struct CostasLoop {
    /// Constellation type (determines phase error estimator).
    constellation: Constellation,
    /// Current phase estimate (radians).
    phase: f32,
    /// Frequency estimate (radians per sample).
    freq: f32,
    /// Proportional gain.
    kp: f32,
    /// Integral gain.
    ki: f32,
    /// Integrator state.
    integrator: f32,
}

impl CostasLoop {
    /// Create a Costas loop with the given loop bandwidth.
    ///
    /// `loop_bw` is the normalized loop bandwidth (0 to 1, typically 0.01–0.06).
    /// Lower values track more slowly but reject more noise.
    pub fn new(constellation: Constellation, loop_bw: f32) -> Self {
        // PI loop filter gains derived from loop bandwidth.
        // Using the standard formulas for a second-order PLL:
        //   damping = 1/√2 (critically damped)
        //   BnT = loop_bw
        let damping = std::f32::consts::FRAC_1_SQRT_2;
        let denom = 1.0 + 2.0 * damping * loop_bw + loop_bw * loop_bw;
        let kp = 4.0 * damping * loop_bw / denom;
        let ki = 4.0 * loop_bw * loop_bw / denom;

        Self {
            constellation,
            phase: 0.0,
            freq: 0.0,
            kp,
            ki,
            integrator: 0.0,
        }
    }

    /// Process one I/Q sample.
    ///
    /// Returns the phase-corrected sample (carrier removed).
    pub fn process(&mut self, sample: Iq) -> Iq {
        let corrected = self.correct(sample);
        self.track(corrected, 1.0);
        corrected
    }

    pub(super) fn correct(&mut self, sample: Iq) -> Iq {
        let corrected = sample * Iq::from_polar(1.0, -self.phase);
        self.phase = wrap_phase(self.phase + self.freq);
        corrected
    }

    pub(super) fn track(&mut self, symbol: Iq, samples_per_symbol: f32) {
        let error = self.phase_error(symbol);
        self.integrator += self.ki * error / samples_per_symbol;
        self.freq = self.integrator;
        self.phase = wrap_phase(self.phase + self.kp * error);
    }

    /// Estimate phase error from a corrected sample.
    fn phase_error(&self, sample: Iq) -> f32 {
        match self.constellation {
            Constellation::Bpsk => {
                // Error = Im(received) * sign(Re(received))
                sample.im * sample.re.signum()
            }
            Constellation::Qpsk => {
                // Decision-directed: error = Im(received * conj(decided))
                let decided = self
                    .constellation
                    .map(demap(self.constellation, sample).bits);
                (sample * decided.conj()).im
            }
        }
    }

    /// Current phase estimate.
    pub fn phase_estimate(&self) -> f32 {
        self.phase
    }

    /// Current frequency estimate (radians per sample).
    pub fn freq_estimate(&self) -> f32 {
        self.freq
    }
}

fn wrap_phase(phase: f32) -> f32 {
    use std::f32::consts::PI;
    let two_pi = 2.0 * PI;
    phase - two_pi * (phase / two_pi).round()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::iq::iq;

    #[test]
    fn tracks_static_phase_offset() {
        let mut costas = CostasLoop::new(Constellation::Qpsk, 0.05);
        let s = std::f32::consts::FRAC_1_SQRT_2;

        // Transmit symbol 00 at (+s, +s), rotated by 0.3 radians.
        let original = iq(s, s);
        let offset = 0.3_f32;
        let rotated = original * Iq::from_polar(1.0, offset);

        // Feed the same rotated symbol repeatedly.
        let mut last = iq(0.0, 0.0);
        for _ in 0..200 {
            last = costas.process(rotated);
        }

        // After convergence, the output should be close to the original.
        assert!(
            (last.re - original.re).abs() < 0.1,
            "re={}, expected {}",
            last.re,
            original.re
        );
        assert!(
            (last.im - original.im).abs() < 0.1,
            "im={}, expected {}",
            last.im,
            original.im
        );
    }

    #[test]
    fn tracks_frequency_offset() {
        let mut costas = CostasLoop::new(Constellation::Qpsk, 0.04);

        // Symbol sequence with a small frequency offset (0.01 rad/sample).
        let symbols = [0b00, 0b01, 0b11, 0b10]; // rotating through all quadrants
        let freq_offset = 0.01_f32;

        let mut phase = 0.0_f32;
        let mut correct = 0;
        let total = 400;

        for i in 0..total {
            let sym = symbols[i % 4];
            let original = Constellation::Qpsk.map(sym);
            let rotated = original * Iq::from_polar(1.0, phase);
            phase += freq_offset;

            let output = costas.process(rotated);

            // Check if we got the right symbol after convergence.
            if i > 100 {
                let decided = demap(Constellation::Qpsk, output);
                if decided.bits == sym {
                    correct += 1;
                }
            }
        }

        let accuracy = correct as f32 / (total - 100) as f32;
        assert!(
            accuracy > 0.8,
            "should track frequency offset, accuracy={}",
            accuracy
        );
    }
}

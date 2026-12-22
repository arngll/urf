//! Costas loop carrier/phase recovery for PSK.
//!
//! The Costas loop is a decision-directed PLL that tracks the carrier
//! phase of a PSK signal.  It estimates the phase error from the
//! constellation decisions, and corrects each input sample by its current
//! estimate of the phase.
//!
//! For QPSK, a rotation by any multiple of 90° maps the constellation onto
//! itself, so the loop can lock at any of four phases.  It cannot tell
//! which one is right, so the ambiguity has to be resolved outside the
//! loop.

use crate::iq::Iq;
use crate::psk::constellation::{Constellation, demap};

/// Costas loop for carrier/phase recovery.
pub struct CostasLoop {
    /// The constellation, which determines how the phase error is estimated.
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
    detector_gain: f32,
}

impl CostasLoop {
    /// Create a Costas loop with the given loop bandwidth.
    ///
    /// `loop_bw` is the normalized loop bandwidth (0 to 1, typically 0.01–0.06).
    /// Lower values track more slowly but reject more noise.
    pub fn new(constellation: Constellation, loop_bw: f32, detector_gain: f32) -> Self {
        let (kp, ki) = super::loop_gains(loop_bw, detector_gain);

        Self { constellation, phase: 0.0, freq: 0.0, kp, ki, integrator: 0.0, detector_gain }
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

    /// Returns the turn, in radians, from the loop's phase to `phase`, or
    /// to the nearest phase that the constellation cannot distinguish from
    /// it.
    pub(super) fn turn_to(&self, phase: f32) -> f32 {
        let ambiguity = self.constellation.ambiguity();
        let turn = phase - self.phase;
        turn - ambiguity * (turn / ambiguity).round()
    }

    /// Sets the loop to a carrier phase that was measured outside the loop.
    /// `phase` is the phase now, in radians, and is known only within the
    /// constellation's ambiguity.  The loop moves to the nearest phase that
    /// the ambiguity allows, so a loop that is already locked keeps its
    /// rotation.
    pub(super) fn turn(&mut self, phase: f32) {
        self.phase = wrap_phase(self.phase + self.turn_to(phase));
    }

    /// Sets the loop to a carrier frequency that was measured outside the
    /// loop, in radians per sample.
    pub(super) fn retune(&mut self, frequency: f32) {
        self.freq = frequency;
        self.integrator = frequency;
    }

    pub(super) fn pull_in_within(&self, symbols: f32) -> f32 {
        self.detector_gain * (self.kp * self.ki * symbols).sqrt()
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
                let decided = self.constellation.map(demap(self.constellation, sample).bits);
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
        let mut costas = CostasLoop::new(Constellation::Qpsk, 0.05, 1.0);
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
        assert!((last.re - original.re).abs() < 0.1, "re={}, expected {}", last.re, original.re);
        assert!((last.im - original.im).abs() < 0.1, "im={}, expected {}", last.im, original.im);
    }

    #[test]
    fn a_measured_phase_turns_the_loop_the_nearest_way() {
        let mut costas = CostasLoop::new(Constellation::Qpsk, 0.04, 1.0);
        assert_eq!(costas.turn_to(0.25), 0.25);
        assert_eq!(costas.turn_to(1.25), 1.25 - std::f32::consts::FRAC_PI_2);
        assert_eq!(costas.turn_to(-3.0), -3.0 + std::f32::consts::PI);
        costas.turn(1.25);
        assert_eq!(costas.phase_estimate(), 1.25 - std::f32::consts::FRAC_PI_2);
    }

    #[test]
    fn the_loop_pulls_in_the_frequency_gardners_pull_in_time_gives_whatever_the_detectors_gain() {
        for (bandwidth, expected) in [(0.04, 0.071_925_46), (0.02, 0.026_158_35)] {
            for gain in [1.0, 0.627] {
                let pulled_in =
                    CostasLoop::new(Constellation::Qpsk, bandwidth, gain).pull_in_within(8.0);
                assert!(
                    (pulled_in - expected).abs() < 1e-6,
                    "{bandwidth} at a gain of {gain}: {pulled_in}"
                );
            }
        }
    }

    #[test]
    fn tracks_frequency_offset() {
        let mut costas = CostasLoop::new(Constellation::Qpsk, 0.04, 1.0);

        // Symbols from all four quadrants, with a small frequency offset
        // (0.01 rad/sample).
        let symbols = [0b00, 0b01, 0b11, 0b10];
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

            // Count the correct symbols once the loop has converged.
            if i > 100 {
                let decided = demap(Constellation::Qpsk, output);
                if decided.bits == sym {
                    correct += 1;
                }
            }
        }

        let accuracy = correct as f32 / (total - 100) as f32;
        assert!(accuracy > 0.8, "should track frequency offset, accuracy={}", accuracy);
    }
}

#[cfg(test)]
mod properties {
    use std::f32::consts::PI;

    use proptest::prelude::*;

    use super::*;
    use crate::iq::iq;
    use crate::strategy;

    /// The loop bandwidth under test, which is what the demodulator uses
    /// for BPSK.
    const BANDWIDTH: f32 = 0.04;
    /// The largest carrier offset that the loop pulls in, in radians per
    /// symbol.
    const PULL_IN: f32 = 0.1;
    /// The number of symbols within which the loop must lock.
    const LOCK: usize = 16;
    /// The largest error in the loop's frequency estimate once it is
    /// locked, in radians per symbol.
    const FREQUENCY_TOLERANCE: f32 = 1e-5;
    /// The largest error in the loop's phase estimate once it is locked, in
    /// radians, disregarding the ambiguity.
    const PHASE_TOLERANCE: f32 = 0.01;
    const GAIN_TOLERANCE: f32 = 1e-4;

    fn constellation() -> impl Strategy<Value = Constellation> {
        prop_oneof![Just(Constellation::Bpsk), Just(Constellation::Qpsk)]
    }

    /// Returns the symbol that `symbol` is received as after `turns`
    /// quarter turns (half turns for BPSK).
    fn rotated(constellation: Constellation, symbol: u8, turns: u8) -> u8 {
        let step = match constellation {
            Constellation::Bpsk => iq(-1.0, 0.0),
            Constellation::Qpsk => iq(0.0, 1.0),
        };
        let point = (0..turns).fold(constellation.map(symbol), |point, _| point * step);
        demap(constellation, point).bits
    }

    proptest! {
        #![proptest_config(strategy::config())]

        #[test]
        fn the_loop_locks_to_any_phase_and_any_offset_within_pull_in(
            constellation in constellation(),
            symbols in prop::collection::vec(0u8..4, 600),
            phase in -PI..PI,
            offset in -PULL_IN..=PULL_IN,
            samples_per_symbol in 1usize..=30,
        ) {
            let symbols: Vec<u8> = symbols.into_iter().map(|s| s % constellation.order() as u8).collect();
            let sps = samples_per_symbol as f32;
            let carrier = |sample: usize| phase + offset / sps * sample as f32;
            let mut costas = CostasLoop::new(constellation, BANDWIDTH, 1.0);
            let decided: Vec<u8> = symbols
                .iter()
                .enumerate()
                .map(|(n, &symbol)| {
                    let point = constellation.map(symbol);
                    let last = (0..samples_per_symbol)
                        .map(|m| costas.correct(point * Iq::from_polar(1.0, carrier(n * samples_per_symbol + m))))
                        .last()
                        .unwrap_or(point);
                    costas.track(last, sps);
                    demap(constellation, last).bits
                })
                .collect();
            let (turns, ambiguity) = match constellation {
                Constellation::Bpsk => (2, PI),
                Constellation::Qpsk => (4, PI / 2.0),
            };
            let lock = (0..turns).find(|&turn| {
                (LOCK..symbols.len()).all(|n| decided[n] == rotated(constellation, symbols[n], turn))
            });
            prop_assert!(lock.is_some(), "no fixed rotation from symbol {LOCK}: {decided:?}");
            prop_assert!((costas.freq_estimate() - offset / sps).abs() <= FREQUENCY_TOLERANCE / sps,
                "frequency {} against {}", costas.freq_estimate(), offset / sps);
            let error = costas.phase_estimate() - carrier(symbols.len() * samples_per_symbol);
            let error = error - ambiguity * (error / ambiguity).round();
            prop_assert!(error.abs() <= PHASE_TOLERANCE, "phase off by {error}");
        }

        #[test]
        fn a_loop_given_its_detectors_gain_tracks_a_signal_of_that_gain_as_a_loop_of_unit_gain_tracks_one_of_unit_gain(
            constellation in constellation(),
            symbols in prop::collection::vec(0u8..4, 200),
            phase in -PI..PI,
            offset in -PULL_IN..=PULL_IN,
            gain in 0.25f32..=1.0,
        ) {
            let mut unit = CostasLoop::new(constellation, BANDWIDTH, 1.0);
            let mut given = CostasLoop::new(constellation, BANDWIDTH, gain);
            for (n, &symbol) in symbols.iter().enumerate() {
                let point = constellation.map(symbol % constellation.order() as u8)
                    * Iq::from_polar(1.0, phase + offset * n as f32);
                let corrected = unit.correct(point);
                unit.track(corrected, 1.0);
                let corrected = given.correct(point * gain);
                given.track(corrected, 1.0);
                let apart = unit.phase_estimate() - given.phase_estimate();
                let apart = apart - 2.0 * PI * (apart / (2.0 * PI)).round();
                prop_assert!(apart.abs() <= GAIN_TOLERANCE, "symbol {n}: phases {apart} apart");
            }
        }
    }
}

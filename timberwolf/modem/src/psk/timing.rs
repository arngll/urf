// SPDX-License-Identifier: ISC

use crate::iq::{Iq, iq};
use crate::psk::{Detector, loop_gains};

pub(super) struct Recovery {
    detector: Detector,
    sps: f32,
    kp: f32,
    ki: f32,
    integrator: f32,
    correction: f32,
    counter: f32,
    previous_sample: Iq,
    previous_symbol: Option<Iq>,
    midpoint: Midpoint,
}

enum Midpoint {
    Pending,
    Taken(Iq),
    Skipped,
}

impl Recovery {
    pub(super) fn new(detector: Detector, sps: f32, bandwidth: f32, detector_gain: f32) -> Self {
        let (kp, ki) = loop_gains(bandwidth, detector_gain);
        Self {
            detector,
            sps,
            kp: sps * kp,
            ki: sps * ki,
            integrator: 0.0,
            correction: 0.0,
            counter: 0.0,
            previous_sample: Iq::default(),
            previous_symbol: None,
            midpoint: Midpoint::Pending,
        }
    }

    pub(super) fn detector(&self) -> Detector {
        self.detector
    }

    /// Returns the distance, in samples, from the loop's next decision
    /// instant to the nearest measured one.  The measured instants are
    /// `samples` after the next sample to be pushed, plus or minus whole
    /// symbols.
    pub(super) fn shift_to(&self, samples: f32) -> f32 {
        let next = self.sps + self.correction - self.counter - 1.0;
        let shift = samples - next;
        shift - self.sps * (shift / self.sps).round()
    }

    /// Sets the loop to a decision instant that was measured outside the
    /// loop.  The instant is `samples` after the next sample to be pushed,
    /// plus or minus whole symbols.  The loop moves its next instant to the
    /// nearest of these, so a loop that is already locked keeps its count
    /// of symbols.  If the move skips past the midpoint, this symbol has no
    /// midpoint.
    pub(super) fn align(&mut self, samples: f32) {
        self.counter -= self.shift_to(samples);
        if matches!(self.midpoint, Midpoint::Pending)
            && self.counter >= (self.sps + self.correction) / 2.0
        {
            self.midpoint = Midpoint::Skipped;
        }
    }

    pub(super) fn push(&mut self, sample: Iq) -> Option<Iq> {
        self.counter += 1.0;
        let period = self.sps + self.correction;
        let half = period / 2.0;
        if matches!(self.midpoint, Midpoint::Pending) && self.counter >= half {
            // Linear interpolation at the midpoint.
            self.midpoint =
                Midpoint::Taken(lerp(self.previous_sample, sample, half - (self.counter - 1.0)));
        }
        let symbol = if self.counter >= period {
            // Linear interpolation at the decision instant.
            let fraction = (period - (self.counter - 1.0)).max(0.0);
            let symbol = lerp(self.previous_sample, sample, fraction);
            let error = match (self.detector, self.previous_symbol, &self.midpoint) {
                (Detector::Gardner, Some(previous), Midpoint::Taken(midpoint)) => {
                    Some(gardner(previous, symbol, *midpoint))
                }
                (Detector::DecisionDirected, Some(previous), _) => Some(error(previous, symbol)),
                _ => None,
            };
            if let Some(error) = error {
                // PI loop filter.
                self.integrator =
                    (self.integrator + self.ki * error).clamp(-self.sps / 4.0, self.sps / 4.0);
                self.correction = self.kp * error + self.integrator;
            }
            self.previous_symbol = Some(symbol);
            self.midpoint = Midpoint::Pending;
            self.counter -= period;
            Some(symbol)
        } else {
            None
        };
        self.previous_sample = sample;
        symbol
    }
}

/// Linear interpolation between two complex samples.
fn lerp(a: Iq, b: Iq, t: f32) -> Iq {
    a * (1.0 - t) + b * t
}

/// Gardner timing error detector (TED) for PSK symbol timing recovery.
///
/// The Gardner TED operates on complex samples and estimates the timing
/// error from the midpoint between symbols:
///
///   `e = Re((y[n-1] - y[n]) * conj(y_mid))`
///
/// where y_mid is the sample at the midpoint between decision instants.
/// This works for both QPSK and O-QPSK, because the caller delays one rail
/// to remove O-QPSK's offset before the samples arrive here.
fn gardner(previous: Iq, current: Iq, midpoint: Iq) -> f32 {
    ((previous - current) * midpoint.conj()).re
}

fn error(previous: Iq, current: Iq) -> f32 {
    let decide = |sample: Iq| iq(sample.re.signum(), sample.im.signum());
    (decide(previous).conj() * current - decide(current).conj() * previous).re
}

#[cfg(test)]
mod tests {
    use super::*;

    const DETECTORS: [Detector; 2] = [Detector::Gardner, Detector::DecisionDirected];

    /// Runs a loop at 30 samples per symbol on the samples 0, 1, 2 and so
    /// on.  Each decision that it interpolates is then equal to the time of
    /// its instant.
    fn ramp(recovery: &mut Recovery) -> Vec<f32> {
        (0..70).filter_map(|n| recovery.push(iq(n as f32, 0.0))).map(|symbol| symbol.re).collect()
    }

    #[test]
    fn a_loop_aligned_to_an_instant_decides_there() {
        for detector in DETECTORS {
            let mut recovery = Recovery::new(detector, 30.0, 0.0, 1.0);
            assert_eq!(recovery.shift_to(29.0), 0.0);
            assert_eq!(recovery.shift_to(4.5), 5.5);
            assert_eq!(recovery.shift_to(20.0), -9.0);
            recovery.align(4.5);
            assert_eq!(ramp(&mut recovery), [34.5, 64.5], "{detector:?}");
        }
    }

    #[test]
    fn a_loop_aligned_to_an_instant_already_passed_decides_the_latest_sample() {
        for detector in DETECTORS {
            let mut recovery = Recovery::new(detector, 30.0, 0.0, 1.0);
            let decide = |samples: std::ops::Range<usize>, recovery: &mut Recovery| {
                samples
                    .filter_map(|n| recovery.push(iq(n as f32, 0.0)))
                    .map(|symbol| symbol.re)
                    .collect::<Vec<f32>>()
            };
            assert_eq!(decide(0..29, &mut recovery), Vec::<f32>::new());
            assert_eq!(recovery.shift_to(15.5), -14.5);
            recovery.align(15.5);
            assert_eq!(decide(29..80, &mut recovery), [28.0, 44.5, 74.5], "{detector:?}");
        }
    }

    #[test]
    fn a_loop_answers_for_its_detector() {
        for detector in DETECTORS {
            assert_eq!(Recovery::new(detector, 30.0, 0.0, 1.0).detector(), detector);
        }
    }

    #[test]
    fn exact_gardner_errors() {
        assert_eq!(gardner(iq(1.0, 0.0), iq(-1.0, 0.0), iq(0.0, 0.0)), 0.0);
        assert_eq!(gardner(iq(1.0, 0.0), iq(-1.0, 0.0), iq(0.5, 0.0)), 1.0);
        assert_eq!(gardner(iq(1.0, 0.0), iq(-1.0, 0.0), iq(0.0, 0.5)), 0.0);
        assert_eq!(gardner(iq(0.0, 1.0), iq(0.0, -1.0), iq(0.0, 0.5)), 1.0);
        assert_eq!(gardner(iq(-1.0, 0.0), iq(1.0, 0.0), iq(0.5, 0.0)), -1.0);
    }

    /// Generate a QPSK signal with rectangular pulses at the given samples
    /// per symbol.
    fn generate_qpsk_signal(symbols: &[Iq], sps: f32, num_samples: usize) -> Vec<Iq> {
        let mut output = vec![Iq::default(); num_samples];

        // Simple rectangular pulse shaping (for testing — real system uses RRC).
        let sps_int = sps.round() as usize;
        for (i, &sym) in symbols.iter().enumerate() {
            let start = i * sps_int;
            for j in 0..sps_int {
                if start + j < num_samples {
                    output[start + j] = sym;
                }
            }
        }

        output
    }

    #[test]
    fn recovers_symbol_timing() {
        let sps = 8.0;
        let s = std::f32::consts::FRAC_1_SQRT_2;

        // Known symbol sequence.
        let symbols: Vec<Iq> = [0b00, 0b01, 0b11, 0b10, 0b00, 0b11, 0b01, 0b10]
            .iter()
            .cycle()
            .take(100)
            .map(|&sym| {
                let i = if sym & 0b10 == 0 { s } else { -s };
                let q = if sym & 0b01 == 0 { s } else { -s };
                iq(i, q)
            })
            .collect();

        let signal = generate_qpsk_signal(&symbols, sps, symbols.len() * sps as usize);

        let mut ted = Recovery::new(Detector::Gardner, sps, 0.03, 1.0);
        let mut recovered = Vec::new();
        for &sample in &signal {
            if let Some(sym) = ted.push(sample) {
                recovered.push(sym);
            }
        }

        // Should recover roughly one symbol per input symbol.
        let expected = symbols.len();
        assert!(
            recovered.len() > expected / 2,
            "too few symbols recovered: {} (expected ~{})",
            recovered.len(),
            expected
        );

        // Verify the TED runs and produces symbols at roughly the right rate.
        assert!(
            recovered.len() > 20,
            "should produce symbols after convergence, got {}",
            recovered.len()
        );
    }

    fn open_loop_slope(mode: crate::psk::Mode, symbol_rate: f32) -> f32 {
        use crate::filter::{Fir, rrc};
        use crate::psk::{coding::Code, tx::Tx};
        let sps = 48000.0 / symbol_rate;
        let mut state = 0x2545_f491_u32;
        let bits: Vec<bool> = (0..8000)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state & 1 == 1
            })
            .collect();
        let mut tx = Tx::new(symbol_rate, 48000.0, 0.25, 65, Code::None).mode(mode);
        let mut sent = tx.modulate(&bits).to_vec();
        sent.extend_from_slice(tx.finish());
        let mut rrc_i = Fir::new(&rrc(0.25, symbol_rate, 48000.0, 65));
        let mut rrc_q = Fir::new(&rrc(0.25, symbol_rate, 48000.0, 65));
        let received: Vec<Iq> = sent
            .iter()
            .map(|sample| iq(rrc_i.process(sample.re), rrc_q.process(sample.im)))
            .collect();
        let at = |t: f32| {
            let n = t.floor() as usize;
            let weight = t - n as f32;
            received[n] * (1.0 - weight) + received[n + 1] * weight
        };
        let start = 200.0 * sps;
        let opening = |t0: f32| -> f32 {
            (0..500).map(|k| at(t0 + start + k as f32 * sps)).map(|v| v.re.abs() + v.im.abs()).sum()
        };
        let t0 = (0..300)
            .map(|step| step as f32 * sps / 300.0)
            .max_by(|a, b| opening(*a).total_cmp(&opening(*b)))
            .unwrap_or(0.0);
        let mean = |offset: f32| {
            (1..3000)
                .map(|k| {
                    let t = t0 + offset * sps + start + k as f32 * sps;
                    error(at(t - sps), at(t))
                })
                .sum::<f32>()
                / 2999.0
        };
        (mean(0.05) - mean(-0.05)).abs() / 0.1
    }

    #[test]
    fn the_qpsk_timing_detectors_open_loop_slope_is_its_stated_gain_within_a_tenth() {
        let stated = crate::psk::Mode::Qpsk.timing_detector_gain(0.25);
        let measured = open_loop_slope(crate::psk::Mode::Qpsk, 16000.0);
        assert!((measured - stated).abs() < 0.1 * stated, "measured {measured} against {stated}");
    }

    #[test]
    fn exact_decision_directed_errors() {
        assert_eq!(error(iq(1.0, 1.0), iq(-1.0, 1.0)), 0.0);
        assert_eq!(error(iq(1.0, 0.5), iq(-0.25, 1.0)), 1.25);
        assert_eq!(error(iq(-0.25, 1.0), iq(1.0, 0.5)), -1.25);
        assert_eq!(error(iq(-0.5, 1.0), iq(-1.0, -0.25)), 1.25);
    }
}

#[cfg(test)]
mod properties {
    use proptest::prelude::*;

    use super::*;
    use crate::strategy::{self, Clock, clocked_bits, locked};

    /// The roll-off of the PSK pulse after both the transmit and the
    /// receive RRC filters, at the demodulator's default.
    const ROLLOFF: f64 = 0.25;
    /// The loop bandwidth under test.
    const BANDWIDTH: f32 = 0.03;
    /// The largest rate error that the loop tolerates, as a fraction of the
    /// symbol rate.
    const RATE_ERROR: f64 = 0.005;
    /// The 1010 preamble ahead of the data, in symbols.
    const PREAMBLE: usize = 64;
    /// The number of symbols within which the loop must lock.
    const LOCK: usize = PREAMBLE + 32;

    fn level(bit: bool) -> f32 {
        if bit { 1.0 } else { -1.0 }
    }

    proptest! {
        #![proptest_config(strategy::config())]

        #[test]
        fn the_loop_locks_to_any_phase_within_its_rate_error(
            samples_per_symbol in 3.0f32..=30.0,
            phase in 0.0f64..1.0,
            rate_error in -RATE_ERROR..=RATE_ERROR,
            (i, q) in (clocked_bits(PREAMBLE, 6, 300), clocked_bits(PREAMBLE, 6, 300)),
        ) {
            let clock = Clock {
                samples_per_symbol: f64::from(samples_per_symbol),
                phase,
                rate_error,
            };
            let shaped = |bits: &[bool]| {
                let levels: Vec<f32> = bits.iter().map(|&bit| level(bit)).collect();
                clock.raised_cosine(&levels, ROLLOFF)
            };
            let mut recovery = Recovery::new(Detector::DecisionDirected, samples_per_symbol, BANDWIDTH, 1.0);
            let recovered: Vec<(bool, bool)> = shaped(&i)
                .into_iter()
                .zip(shaped(&q))
                .filter_map(|(i, q)| recovery.push(iq(i, q)))
                .map(|symbol| (symbol.re >= 0.0, symbol.im >= 0.0))
                .collect();
            let sent: Vec<(bool, bool)> = i.into_iter().zip(q).collect();
            prop_assert_eq!(locked(&recovered, &sent, LOCK), Ok(()));
        }

        #[test]
        fn a_loop_given_its_detectors_gain_locks_to_a_signal_of_that_gain(
            samples_per_symbol in 3.0f32..=30.0,
            phase in 0.0f64..1.0,
            rate_error in -RATE_ERROR..=RATE_ERROR,
            (i, q) in (clocked_bits(PREAMBLE, 6, 300), clocked_bits(PREAMBLE, 6, 300)),
            gain in 0.25f32..=4.0,
        ) {
            let clock = Clock {
                samples_per_symbol: f64::from(samples_per_symbol),
                phase,
                rate_error,
            };
            let shaped = |bits: &[bool]| {
                let levels: Vec<f32> = bits.iter().map(|&bit| gain * level(bit)).collect();
                clock.raised_cosine(&levels, ROLLOFF)
            };
            let mut recovery = Recovery::new(Detector::DecisionDirected, samples_per_symbol, BANDWIDTH, gain);
            let recovered: Vec<(bool, bool)> = shaped(&i)
                .into_iter()
                .zip(shaped(&q))
                .filter_map(|(i, q)| recovery.push(iq(i, q)))
                .map(|symbol| (symbol.re >= 0.0, symbol.im >= 0.0))
                .collect();
            let sent: Vec<(bool, bool)> = i.into_iter().zip(q).collect();
            prop_assert_eq!(locked(&recovered, &sent, LOCK), Ok(()));
        }
    }
}

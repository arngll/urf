// SPDX-License-Identifier: ISC

use crate::iq::{Iq, iq};

pub(super) struct Recovery {
    sps: f32,
    kp: f32,
    ki: f32,
    integrator: f32,
    correction: f32,
    counter: f32,
    previous_sample: Iq,
    previous_symbol: Option<Iq>,
}

impl Recovery {
    pub(super) fn new(sps: f32, bandwidth: f32) -> Self {
        let damping = std::f32::consts::FRAC_1_SQRT_2;
        let denominator = 1.0 + 2.0 * damping * bandwidth + bandwidth * bandwidth;
        Self {
            sps,
            kp: sps * 4.0 * damping * bandwidth / denominator,
            ki: sps * 4.0 * bandwidth * bandwidth / denominator,
            integrator: 0.0,
            correction: 0.0,
            counter: 0.0,
            previous_sample: Iq::default(),
            previous_symbol: None,
        }
    }

    pub(super) fn push(&mut self, sample: Iq) -> Option<Iq> {
        self.counter += 1.0;
        let period = self.sps + self.correction;
        let symbol = if self.counter >= period {
            let fraction = period - (self.counter - 1.0);
            let symbol = self.previous_sample * (1.0 - fraction) + sample * fraction;
            if let Some(previous) = self.previous_symbol {
                let error = error(previous, symbol);
                self.integrator =
                    (self.integrator + self.ki * error).clamp(-self.sps / 4.0, self.sps / 4.0);
                self.correction = self.kp * error + self.integrator;
            }
            self.previous_symbol = Some(symbol);
            self.counter -= period;
            Some(symbol)
        } else {
            None
        };
        self.previous_sample = sample;
        symbol
    }
}

fn error(previous: Iq, current: Iq) -> f32 {
    let decide = |sample: Iq| iq(sample.re.signum(), sample.im.signum());
    (decide(previous).conj() * current - decide(current).conj() * previous).re
}

#[cfg(test)]
mod tests {
    use super::*;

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

    /// The roll-off of the PSK pulse, the demodulator's default RRC
    /// filters together.
    const ROLLOFF: f64 = 0.25;
    /// The loop bandwidth the demodulator runs the loop at.
    const BANDWIDTH: f32 = 0.03;
    /// The largest rate error the loop holds, as a fraction of the symbol rate.
    const RATE_ERROR: f64 = 0.005;
    /// The 1010 preamble ahead of the data, in symbols.
    const PREAMBLE: usize = 64;
    /// Symbols the loop takes to lock.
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
            let mut recovery = Recovery::new(samples_per_symbol, BANDWIDTH);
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

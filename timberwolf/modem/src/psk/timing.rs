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

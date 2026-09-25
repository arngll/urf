// SPDX-License-Identifier: MIT

use super::{Mode, OqpskDemod, OqpskDemodBuilder, constellation::SoftSymbol};
use crate::iq::{Iq, iq};

pub struct Quadrants {
    demods: [OqpskDemod; 4],
    rotated: Vec<Iq>,
}

impl Quadrants {
    pub fn new(mode: Mode, symbol_rate: f32, sample_rate: f32, rrc_alpha: f32) -> Self {
        Self {
            demods: std::array::from_fn(|_| {
                OqpskDemodBuilder::new(symbol_rate, sample_rate)
                    .mode(mode)
                    .rrc_alpha(rrc_alpha)
                    .build()
            }),
            rotated: Vec::new(),
        }
    }

    pub fn process(&mut self, samples: &[Iq], mut consume: impl FnMut(usize, &[SoftSymbol])) {
        for (quadrant, demod) in self.demods.iter_mut().enumerate() {
            self.rotated.clear();
            self.rotated
                .extend(samples.iter().map(|sample| match quadrant {
                    0 => *sample,
                    1 => iq(-sample.im, sample.re),
                    2 => -*sample,
                    _ => iq(sample.im, -sample.re),
                }));
            consume(quadrant, demod.process(&self.rotated));
        }
    }
}

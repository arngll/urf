// SPDX-License-Identifier: ISC

//! The receiver for IL2P v0.6's differential PSK: the coherent
//! demodulator decides each symbol, and the change from one decision to
//! the next carries the bits, so whichever rotation the carrier loop
//! locks at, one path decodes.

use super::{Event, Frames};
use crate::framing::Framing;
use crate::iq::Iq;
use crate::psk::{OqpskDemod, OqpskDemodBuilder, differential};

const ACQUIRING_TIMING_BANDWIDTH: f32 = 0.03;

pub struct Differential {
    paths: [Path; 2],
}

impl Differential {
    pub fn new(
        map: differential::Map,
        symbol_rate: f32,
        sample_rate: f32,
        rrc_alpha: f32,
        framings: &[Framing],
    ) -> Self {
        let demod = || {
            OqpskDemodBuilder::new(symbol_rate, sample_rate)
                .mode(map.mode())
                .rrc_alpha(rrc_alpha)
        };
        Self {
            paths: [
                Path::new(demod().build(), map, framings),
                Path::new(
                    demod().ted_bw(ACQUIRING_TIMING_BANDWIDTH).build(),
                    map,
                    framings,
                ),
            ],
        }
    }

    pub fn process(&mut self, samples: &[Iq]) -> Vec<Event> {
        let mut events = Vec::new();
        for path in &mut self.paths {
            path.process(samples, &mut events);
        }
        events
    }
}

struct Path {
    demod: OqpskDemod,
    decoder: differential::Decoder,
    frames: Frames,
}

impl Path {
    fn new(demod: OqpskDemod, map: differential::Map, framings: &[Framing]) -> Self {
        Self {
            demod,
            decoder: differential::Decoder::new(map),
            frames: Frames::new(framings),
        }
    }

    fn process(&mut self, samples: &[Iq], events: &mut Vec<Event>) {
        for symbol in self.demod.process(samples) {
            for bit in self.decoder.decode(symbol) {
                self.frames.push_soft(bit.value, bit.reliability, events);
            }
        }
    }
}

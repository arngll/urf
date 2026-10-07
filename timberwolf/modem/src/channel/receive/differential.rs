// SPDX-License-Identifier: ISC

//! The receiver for IL2P v0.6's differential PSK: the coherent
//! demodulator decides each symbol, and the change from one decision to
//! the next carries the bits, so whichever rotation the carrier loop
//! locks at, one path decodes.

use super::{Event, Frames};
use crate::framing::Framing;
use crate::iq::Iq;
use crate::psk::{OqpskDemod, OqpskDemodBuilder, differential};

pub struct Differential {
    demod: OqpskDemod,
    decoder: differential::Decoder,
    frames: Frames,
}

impl Differential {
    pub fn new(
        map: differential::Map,
        symbol_rate: f32,
        sample_rate: f32,
        rrc_alpha: f32,
        framings: &[Framing],
    ) -> Self {
        Self {
            demod: OqpskDemodBuilder::new(symbol_rate, sample_rate)
                .mode(map.mode())
                .rrc_alpha(rrc_alpha)
                .build(),
            decoder: differential::Decoder::new(map),
            frames: Frames::new(framings),
        }
    }

    pub fn process(&mut self, samples: &[Iq]) -> Vec<Event> {
        let mut events = Vec::new();
        for symbol in self.demod.process(samples) {
            for bit in self.decoder.decode(symbol.bits) {
                self.frames.push(bit, bit, &mut events);
            }
        }
        events
    }
}

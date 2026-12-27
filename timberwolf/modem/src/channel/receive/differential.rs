// SPDX-License-Identifier: ISC

//! The receiver for IL2P v0.6's differential PSK.
//!
//! A coherent demodulator decides each symbol, and the bits are in the
//! change from one decision to the next.  The carrier loop may therefore
//! lock at any rotation of the constellation, and the receiver does not
//! need a separate path for each one.

use super::{Event, Frames, SampleClock};
use crate::framing::Framing;
use crate::iq::Iq;
use crate::psk::{OqpskDemod, OqpskDemodBuilder, differential};

const ACQUIRING_TIMING_BANDWIDTH: f32 = 0.03;

pub struct Differential {
    paths: [Path; 2],
    clock: SampleClock,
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
            OqpskDemodBuilder::new(symbol_rate, sample_rate).mode(map.mode()).rrc_alpha(rrc_alpha)
        };
        let clock = SampleClock::new(sample_rate / symbol_rate);
        let path = |demod: OqpskDemodBuilder| {
            let samples_per_bit = clock.samples_per_symbol() / map.bits_per_symbol() as f64;
            Path::new(demod.build(), map, Frames::new(framings, samples_per_bit))
        };
        Self { paths: [path(demod()), path(demod().ted_bw(ACQUIRING_TIMING_BANDWIDTH))], clock }
    }

    pub fn process(&mut self, samples: &[Iq]) -> Vec<Event> {
        self.clock.advance(samples.len());
        let mut events = Vec::new();
        for path in &mut self.paths {
            path.process(samples, &self.clock, &mut events);
        }
        events
    }

    pub(super) fn block_began(&self) -> Option<u64> {
        self.paths.iter().filter_map(|path| path.frames.block_began()).min()
    }
}

struct Path {
    demod: OqpskDemod,
    decoder: differential::Decoder,
    frames: Frames,
}

impl Path {
    fn new(demod: OqpskDemod, map: differential::Map, frames: Frames) -> Self {
        Self { demod, decoder: differential::Decoder::new(map), frames }
    }

    fn process(&mut self, samples: &[Iq], clock: &SampleClock, events: &mut Vec<Event>) {
        let symbols = self.demod.process(samples);
        for (symbol, ended) in symbols.iter().zip(clock.symbol_ends(symbols.len())) {
            for bit in self.decoder.decode(symbol) {
                self.frames.push_soft(bit.value, bit.reliability, ended, events);
            }
        }
    }
}

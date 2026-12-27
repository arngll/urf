// SPDX-License-Identifier: ISC

mod clock;
mod differential;
mod frames;
mod held;
mod psk;
mod receptions;

pub use differential::Differential;
pub use psk::Psk;
pub use receptions::Receptions;

use std::ops::Range;

use crate::afsk::BAUD_RATE;
use crate::channel::{Modulation, Samples};
use crate::framing::Framing;
use crate::nrzi::NrziDecoder;
use crate::pipeline::{PathSpec, Pipeline, afsk_carrier_path, afsk_diversity_specs};
use clock::SampleClock;
use frames::Frames;
use held::Held;

const LONGEST_SLICE: usize = 1024;

pub enum Event {
    Decoded {
        framing: Framing,
        payload: bytes::Bytes,
        corrections: Option<usize>,
        samples: Range<u64>,
    },
    Rejected(Framing),
}

#[cfg(test)]
impl Event {
    fn outcome(self) -> Result<Vec<u8>, Framing> {
        match self {
            Self::Decoded { payload, .. } => Ok(payload.to_vec()),
            Self::Rejected(framing) => Err(framing),
        }
    }
}

/// A receiver for one modulation.
pub struct Receiver {
    demodulator: Demodulator,
    held: Held,
    receptions: Receptions,
}

enum Demodulator {
    Afsk(Afsk),
    G3ruh(Box<G3ruh>),
    Psk(Box<Psk>),
    Differential(Box<Differential>),
}

impl Receiver {
    pub fn new(modulation: Modulation, sample_rate: f32, framings: &[Framing]) -> Self {
        Self::reporting(Demodulator::new(modulation, sample_rate, framings))
    }

    pub fn afsk(specs: &[PathSpec], sample_rate: f32, framings: &[Framing]) -> Self {
        Self::reporting(Demodulator::Afsk(Afsk::new(specs, sample_rate, framings)))
    }

    fn reporting(demodulator: Demodulator) -> Self {
        Self { demodulator, held: Held::default(), receptions: Receptions::default() }
    }

    #[must_use]
    pub fn sharing(self, receptions: Receptions) -> Self {
        Self { receptions, ..self }
    }

    pub fn process(&mut self, samples: Samples<'_>) -> Vec<Event> {
        samples
            .chunks(LONGEST_SLICE)
            .flat_map(|slice| {
                let heard = self.demodulator.process(slice);
                let settled = self.held.settle(heard, self.demodulator.block_began());
                self.receptions.report(settled)
            })
            .collect()
    }

    pub fn detects_data(&self) -> bool {
        match &self.demodulator {
            Demodulator::Afsk(rx) => rx.pipeline.detects_data(rx.carrier_path),
            Demodulator::G3ruh(rx) => rx.demod.detects_data(),
            Demodulator::Psk(_) | Demodulator::Differential(_) => false,
        }
    }

    pub fn forget_transitions(&mut self) {
        match &mut self.demodulator {
            Demodulator::Afsk(rx) => rx.pipeline.forget_transitions(),
            Demodulator::G3ruh(rx) => rx.demod.forget_transitions(),
            Demodulator::Psk(_) | Demodulator::Differential(_) => {}
        }
    }
}

impl Demodulator {
    fn new(modulation: Modulation, sample_rate: f32, framings: &[Framing]) -> Self {
        match modulation {
            Modulation::Afsk1200 => {
                Self::Afsk(Afsk::new(&afsk_diversity_specs(sample_rate), sample_rate, framings))
            }
            Modulation::G3ruh9600 => Self::G3ruh(Box::new(G3ruh::new(sample_rate, framings))),
            Modulation::Psk { mode, symbol_rate, rrc_alpha, coding } => Self::Psk(Box::new(
                Psk::new(mode, symbol_rate, sample_rate, rrc_alpha, coding, framings),
            )),
            Modulation::Differential { map, symbol_rate, rrc_alpha } => Self::Differential(
                Box::new(Differential::new(map, symbol_rate, sample_rate, rrc_alpha, framings)),
            ),
        }
    }

    fn process(&mut self, samples: Samples<'_>) -> Vec<Event> {
        match (self, samples) {
            (Self::Afsk(rx), Samples::Real(samples)) => rx.process(samples),
            (Self::G3ruh(rx), Samples::Real(samples)) => rx.process(samples),
            (Self::Psk(rx), Samples::Iq(samples)) => rx.process(samples),
            (Self::Differential(rx), Samples::Iq(samples)) => rx.process(samples),
            _ => unreachable!("the transmitter and receiver of one modulation share a domain"),
        }
    }

    fn block_began(&self) -> Option<u64> {
        match self {
            Self::Afsk(rx) => rx.paths.iter().filter_map(|(_, frames)| frames.block_began()).min(),
            Self::G3ruh(rx) => rx.frames.block_began(),
            Self::Psk(rx) => rx.block_began(),
            Self::Differential(rx) => rx.block_began(),
        }
    }
}

pub struct Afsk {
    pipeline: Pipeline,
    carrier_path: usize,
    paths: Vec<(NrziDecoder, Frames)>,
    clock: SampleClock,
}

impl Afsk {
    pub fn new(specs: &[PathSpec], sample_rate: f32, framings: &[Framing]) -> Self {
        let carrier = afsk_carrier_path(sample_rate);
        let mut demodulated = specs.to_vec();
        let carrier_path = specs.iter().position(|spec| *spec == carrier).unwrap_or_else(|| {
            demodulated.push(carrier);
            specs.len()
        });
        let pipeline = Pipeline::from_specs(&demodulated, sample_rate);
        let clock = SampleClock::new(sample_rate / BAUD_RATE);
        let paths = specs
            .iter()
            .map(|_| (NrziDecoder::new(), Frames::new(framings, clock.samples_per_symbol())))
            .collect();
        Self { pipeline, carrier_path, paths, clock }
    }

    pub fn process(&mut self, samples: &[f32]) -> Vec<Event> {
        self.paths(samples).into_iter().flatten().collect()
    }

    pub fn paths(&mut self, samples: &[f32]) -> Vec<Vec<Event>> {
        self.clock.advance(samples.len());
        self.pipeline
            .process(samples)
            .iter()
            .zip(&mut self.paths)
            .map(|(symbols, (nrzi, frames))| {
                let mut events = Vec::new();
                for (&symbol, ended) in symbols.iter().zip(self.clock.symbol_ends(symbols.len())) {
                    frames.push(nrzi.decode(symbol), symbol, ended, &mut events);
                }
                events
            })
            .collect()
    }
}

pub struct G3ruh {
    demod: crate::g3ruh::G3ruh9600Demod,
    descrambler: crate::g3ruh::descrambler::G3ruhDescrambler,
    nrzi: NrziDecoder,
    frames: Frames,
    clock: SampleClock,
}

impl G3ruh {
    pub fn new(sample_rate: f32, framings: &[Framing]) -> Self {
        Self::from_demod(crate::g3ruh::G3ruh9600Demod::new(sample_rate), framings)
    }

    pub fn from_demod(demod: crate::g3ruh::G3ruh9600Demod, framings: &[Framing]) -> Self {
        let clock = SampleClock::new(demod.samples_per_symbol());
        Self {
            demod,
            descrambler: crate::g3ruh::descrambler::G3ruhDescrambler::new(),
            nrzi: NrziDecoder::new(),
            frames: Frames::new(framings, clock.samples_per_symbol()),
            clock,
        }
    }

    pub fn process(&mut self, samples: &[f32]) -> Vec<Event> {
        self.clock.advance(samples.len());
        let symbols = self.demod.process(samples);
        let ends = self.clock.symbol_ends(symbols.len());
        let mut events = Vec::new();
        for (raw, ended) in symbols.into_iter().zip(ends) {
            let symbol = self.descrambler.descramble_bit(raw);
            self.frames.push(self.nrzi.decode(symbol), raw, ended, &mut events);
        }
        events
    }
}

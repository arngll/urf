// SPDX-License-Identifier: ISC

mod clock;
mod differential;
mod frames;
mod psk;
mod receptions;

pub use differential::Differential;
pub use psk::Psk;

use crate::channel::{Modulation, Samples};
use crate::framing::Framing;
use crate::nrzi::NrziDecoder;
use crate::pipeline::{PathSpec, Pipeline, afsk_diversity_specs};
use frames::Frames;

pub enum Event {
    Decoded { framing: Framing, payload: bytes::Bytes, corrections: Option<usize> },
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
pub enum Receiver {
    Afsk(Afsk),
    G3ruh(Box<G3ruh>),
    Psk(Box<Psk>),
    Differential(Box<Differential>),
}

impl Receiver {
    pub fn new(modulation: Modulation, sample_rate: f32, framings: &[Framing]) -> Self {
        match modulation {
            Modulation::Afsk1200 => {
                Self::afsk(&afsk_diversity_specs(sample_rate), sample_rate, framings)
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

    pub fn afsk(specs: &[PathSpec], sample_rate: f32, framings: &[Framing]) -> Self {
        Self::Afsk(Afsk::new(specs, sample_rate, framings))
    }

    pub fn process(&mut self, samples: Samples<'_>) -> Vec<Event> {
        match (self, samples) {
            (Self::Afsk(rx), Samples::Real(samples)) => rx.process(samples),
            (Self::G3ruh(rx), Samples::Real(samples)) => rx.process(samples),
            (Self::Psk(rx), Samples::Iq(samples)) => rx.process(samples),
            (Self::Differential(rx), Samples::Iq(samples)) => rx.process(samples),
            _ => unreachable!("the transmitter and receiver of one modulation share a domain"),
        }
    }
}

pub struct Afsk {
    pipeline: Pipeline,
    paths: Vec<(NrziDecoder, Frames)>,
}

impl Afsk {
    pub fn new(specs: &[PathSpec], sample_rate: f32, framings: &[Framing]) -> Self {
        let pipeline = Pipeline::from_specs(specs, sample_rate);
        let paths = (0..pipeline.num_paths())
            .map(|_| (NrziDecoder::new(), Frames::new(framings)))
            .collect();
        Self { pipeline, paths }
    }

    pub fn process(&mut self, samples: &[f32]) -> Vec<Event> {
        self.paths(samples).into_iter().flatten().collect()
    }

    pub fn paths(&mut self, samples: &[f32]) -> Vec<Vec<Event>> {
        self.pipeline
            .process(samples)
            .iter()
            .zip(&mut self.paths)
            .map(|(symbols, (nrzi, frames))| {
                let mut events = Vec::new();
                for &symbol in symbols {
                    frames.push(nrzi.decode(symbol), symbol, &mut events);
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
}

impl G3ruh {
    pub fn new(sample_rate: f32, framings: &[Framing]) -> Self {
        Self::from_demod(crate::g3ruh::G3ruh9600Demod::new(sample_rate), framings)
    }

    pub fn from_demod(demod: crate::g3ruh::G3ruh9600Demod, framings: &[Framing]) -> Self {
        Self {
            demod,
            descrambler: crate::g3ruh::descrambler::G3ruhDescrambler::new(),
            nrzi: NrziDecoder::new(),
            frames: Frames::new(framings),
        }
    }

    pub fn process(&mut self, samples: &[f32]) -> Vec<Event> {
        let mut events = Vec::new();
        for raw in self.demod.process(samples) {
            let symbol = self.descrambler.descramble_bit(raw);
            self.frames.push(self.nrzi.decode(symbol), raw, &mut events);
        }
        events
    }
}

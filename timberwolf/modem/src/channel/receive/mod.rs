// SPDX-License-Identifier: ISC

mod differential;
mod frames;
mod psk;

pub use differential::Differential;
pub use psk::Psk;

use crate::framing::Framing;
use crate::nrzi::NrziDecoder;
use crate::pipeline::{PathSpec, Pipeline};
use frames::Frames;

pub enum Event {
    Decoded {
        framing: Framing,
        payload: bytes::Bytes,
        corrections: usize,
    },
    Rejected(Framing),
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
        let mut events = Vec::new();
        for (symbols, (nrzi, frames)) in self.pipeline.process(samples).iter().zip(&mut self.paths)
        {
            for &symbol in symbols {
                frames.push(nrzi.decode(symbol), symbol, &mut events);
            }
        }
        events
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
        Self {
            demod: crate::g3ruh::G3ruh9600Demod::new(sample_rate),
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

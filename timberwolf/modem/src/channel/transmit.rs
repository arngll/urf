// SPDX-License-Identifier: ISC

use super::Modulation;
use crate::framing::Framing;
use crate::iq::Iq;
use crate::psk::{coding::Code, differential};

pub enum Signal {
    Real(Vec<f32>),
    Iq(Vec<Iq>),
}

#[derive(Clone, Copy)]
pub enum Samples<'a> {
    Real(&'a [f32]),
    Iq(&'a [Iq]),
}

impl<'a> Samples<'a> {
    fn len(self) -> usize {
        match self {
            Self::Real(samples) => samples.len(),
            Self::Iq(samples) => samples.len(),
        }
    }

    fn slice(self, start: usize, len: usize) -> Self {
        match self {
            Self::Real(samples) => Self::Real(&samples[start..(start + len).min(samples.len())]),
            Self::Iq(samples) => Self::Iq(&samples[start..(start + len).min(samples.len())]),
        }
    }

    pub fn chunks(self, len: usize) -> impl Iterator<Item = Samples<'a>> {
        (0..self.len()).step_by(len).map(move |start| self.slice(start, len))
    }
}

impl Signal {
    fn samples(&self) -> Samples<'_> {
        match self {
            Self::Real(samples) => Samples::Real(samples),
            Self::Iq(samples) => Samples::Iq(samples),
        }
    }

    pub fn chunks(&self, len: usize) -> impl Iterator<Item = Samples<'_>> {
        self.samples().chunks(len)
    }
}

enum Encoder {
    Afsk(crate::afsk::tx::Afsk1200Tx),
    G3ruh(crate::g3ruh::tx::G3ruh9600Tx),
    Psk(Psk),
}

struct Psk {
    tx: crate::psk::tx::Tx,
    differential: Option<Differential>,
}

impl Psk {
    fn modulate(&mut self, bits: &[bool]) -> Vec<Iq> {
        match &mut self.differential {
            Some(differential) => differential.modulate(&mut self.tx, bits),
            None => self.tx.modulate(bits).to_vec(),
        }
    }
}

/// Encodes bits with a differential map, for sending as the symbols of the
/// map's coherent mode.
struct Differential {
    map: differential::Map,
    encoder: differential::Encoder,
}

impl Differential {
    /// Returns the samples for `bits`, which are first encoded as changes
    /// of phase from symbol to symbol.
    fn modulate(&mut self, tx: &mut crate::psk::tx::Tx, bits: &[bool]) -> Vec<Iq> {
        let width = self.map.bits_per_symbol();
        let symbol_bits: Vec<bool> = self
            .encoder
            .encode(bits)
            .into_iter()
            .flat_map(|symbol| (0..width).rev().map(move |at| symbol >> at & 1 != 0))
            .collect();
        tx.modulate(&symbol_bits).to_vec()
    }
}

pub struct Tx {
    encoder: Encoder,
}

impl Tx {
    pub fn new(modulation: Modulation, sample_rate: f32) -> Self {
        let encoder = match modulation {
            Modulation::Afsk1200 => Encoder::Afsk(crate::afsk::tx::Afsk1200Tx::new(sample_rate)),
            Modulation::G3ruh9600 => {
                Encoder::G3ruh(crate::g3ruh::tx::G3ruh9600Tx::new(sample_rate))
            }
            Modulation::Psk { mode, symbol_rate, rrc_alpha, coding } => Encoder::Psk(Psk {
                tx: crate::psk::tx::Tx::new(symbol_rate, sample_rate, rrc_alpha, 65, coding)
                    .mode(mode),
                differential: None,
            }),
            Modulation::Differential { map, symbol_rate, rrc_alpha } => Encoder::Psk(Psk {
                tx: crate::psk::tx::Tx::new(symbol_rate, sample_rate, rrc_alpha, 65, Code::None)
                    .mode(map.mode()),
                differential: Some(Differential { map, encoder: differential::Encoder::new(map) }),
            }),
        };
        Self { encoder }
    }

    pub fn burst(&mut self, bits: &[bool], framing: Framing) -> Signal {
        match (self.modulate(bits, framing), self.finish()) {
            (Signal::Iq(mut samples), Signal::Iq(rest)) => {
                samples.extend(rest);
                Signal::Iq(samples)
            }
            (signal, _) => signal,
        }
    }

    pub fn modulate(&mut self, bits: &[bool], framing: Framing) -> Signal {
        match (&mut self.encoder, framing) {
            (Encoder::Afsk(tx), Framing::Il2p(_)) => Signal::Real(tx.encode_symbols(bits)),
            (Encoder::Afsk(tx), _) => Signal::Real(tx.encode_bits(bits)),
            (Encoder::G3ruh(tx), Framing::Il2p(_)) => Signal::Real(tx.encode_symbols(bits)),
            (Encoder::G3ruh(tx), _) => Signal::Real(tx.encode_bits(bits)),
            (Encoder::Psk(psk), _) => Signal::Iq(psk.modulate(bits)),
        }
    }

    pub fn finish(&mut self) -> Signal {
        match &mut self.encoder {
            Encoder::Afsk(_) | Encoder::G3ruh(_) => Signal::Real(Vec::new()),
            Encoder::Psk(psk) => Signal::Iq(psk.tx.finish().to_vec()),
        }
    }
}

// SPDX-License-Identifier: ISC

use super::Modulation;
use crate::framing::Framing;
use crate::iq::Iq;
use crate::psk::{coding::Code, differential};

pub enum Signal {
    Real(Vec<f32>),
    Iq(Vec<Iq>),
}

enum Encoder {
    Afsk(crate::afsk::tx::Afsk1200Tx),
    G3ruh(crate::g3ruh::tx::G3ruh9600Tx),
    Psk(crate::psk::tx::Tx),
    Differential(Differential),
}

/// A differential map's symbols, sent as its coherent mode's.
struct Differential {
    map: differential::Map,
    encoder: differential::Encoder,
    tx: crate::psk::tx::Tx,
}

impl Differential {
    /// The samples of `bits`, turned into the symbols that carry their
    /// changes of phase.
    fn modulate(&mut self, bits: &[bool]) -> Vec<Iq> {
        let width = self.map.bits_per_symbol();
        let symbol_bits: Vec<bool> = self
            .encoder
            .encode(bits)
            .into_iter()
            .flat_map(|symbol| (0..width).rev().map(move |at| symbol >> at & 1 != 0))
            .collect();
        self.tx.modulate(&symbol_bits).to_vec()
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
            Modulation::Psk {
                mode,
                symbol_rate,
                rrc_alpha,
                coding,
            } => Encoder::Psk(
                crate::psk::tx::Tx::new(symbol_rate, sample_rate, rrc_alpha, 65, coding).mode(mode),
            ),
            Modulation::Differential {
                map,
                symbol_rate,
                rrc_alpha,
            } => Encoder::Differential(Differential {
                map,
                encoder: differential::Encoder::new(map),
                tx: crate::psk::tx::Tx::new(symbol_rate, sample_rate, rrc_alpha, 65, Code::None)
                    .mode(map.mode()),
            }),
        };
        Self { encoder }
    }

    pub fn burst(&mut self, bits: &[bool], framing: Framing) -> Signal {
        match &mut self.encoder {
            Encoder::Psk(tx) => {
                let mut samples = tx.modulate(bits).to_vec();
                samples.extend_from_slice(tx.finish());
                Signal::Iq(samples)
            }
            Encoder::Differential(differential) => {
                let mut samples = differential.modulate(bits);
                samples.extend_from_slice(differential.tx.finish());
                Signal::Iq(samples)
            }
            _ => self.modulate(bits, framing),
        }
    }
    pub fn modulate(&mut self, bits: &[bool], framing: Framing) -> Signal {
        match (&mut self.encoder, framing) {
            (Encoder::Afsk(tx), Framing::Il2p(_)) => Signal::Real(tx.encode_symbols(bits)),
            (Encoder::Afsk(tx), _) => Signal::Real(tx.encode_bits(bits)),
            (Encoder::G3ruh(tx), Framing::Il2p(_)) => Signal::Real(tx.encode_symbols(bits)),
            (Encoder::G3ruh(tx), _) => Signal::Real(tx.encode_bits(bits)),
            (Encoder::Psk(tx), _) => Signal::Iq(tx.modulate(bits).to_vec()),
            (Encoder::Differential(differential), _) => Signal::Iq(differential.modulate(bits)),
        }
    }
}

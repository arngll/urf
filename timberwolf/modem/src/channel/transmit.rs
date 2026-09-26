// SPDX-License-Identifier: ISC

use super::Modulation;
use crate::framing::{self, Framing};
use crate::iq::Iq;
use std::time::Duration;

pub enum Signal {
    Real(Vec<f32>),
    Iq(Vec<Iq>),
}

enum Encoder {
    Afsk(crate::afsk::tx::Afsk1200Tx),
    G3ruh(crate::g3ruh::tx::G3ruh9600Tx),
    Psk(crate::psk::tx::Tx),
}

pub struct Tx {
    encoder: Encoder,
    modulation: Modulation,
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
        };
        Self {
            encoder,
            modulation,
        }
    }

    pub fn encode(
        &mut self,
        payload: &[u8],
        framing: Framing,
        lead: Option<Duration>,
        tail: Option<Duration>,
    ) -> Result<Signal, String> {
        let bit_rate = self.modulation.bit_rate();
        let bits = framing::burst(
            &framing::preamble(framing, bit_rate, lead),
            &[framing::frame(payload, framing)?],
            &framing::tail(framing, bit_rate, tail),
        );
        Ok(self.burst(&bits, framing))
    }

    pub fn burst(&mut self, bits: &[bool], framing: Framing) -> Signal {
        match &mut self.encoder {
            Encoder::Psk(tx) => {
                let mut samples = tx.modulate(bits).to_vec();
                samples.extend_from_slice(tx.finish());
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
        }
    }
}

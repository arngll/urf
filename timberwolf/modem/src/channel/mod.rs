// SPDX-License-Identifier: MIT

pub mod receive;
mod transmit;

pub use transmit::{Signal, Tx};

#[derive(Clone, Copy)]
pub enum Modulation {
    Afsk1200,
    G3ruh9600,
    Psk {
        mode: crate::psk::Mode,
        symbol_rate: f32,
        rrc_alpha: f32,
        coding: crate::psk::coding::Code,
    },
}

impl Modulation {
    pub fn bit_rate(self) -> f64 {
        match self {
            Self::Afsk1200 => 1200.0,
            Self::G3ruh9600 => 9600.0,
            Self::Psk { symbol_rate, .. } => f64::from(symbol_rate) * 2.0,
        }
    }
}

// SPDX-License-Identifier: ISC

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
    /// PSK with IL2P v0.6's differential symbol map: NinoTNC's PSK modes.
    Differential {
        map: crate::psk::differential::Map,
        symbol_rate: f32,
        rrc_alpha: f32,
    },
}

impl Modulation {
    /// How long `bits` data bits take on the air, FEC included.
    pub fn airtime(self, bits: usize) -> std::time::Duration {
        let channel_bits = match self {
            Self::Psk { coding, .. } => coding.coded_len(bits),
            _ => bits,
        };
        std::time::Duration::from_secs_f64(channel_bits as f64 / self.bit_rate())
    }

    pub fn bit_rate(self) -> f64 {
        match self {
            Self::Afsk1200 => 1200.0,
            Self::G3ruh9600 => 9600.0,
            Self::Psk {
                mode, symbol_rate, ..
            } => f64::from(symbol_rate) * f64::from(mode.constellation().bits_per_symbol()),
            Self::Differential {
                map, symbol_rate, ..
            } => f64::from(symbol_rate) * map.bits_per_symbol() as f64,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn airtime_counts_the_bits_the_modulation_sends() {
        use crate::psk::coding::Code;
        assert_eq!(Modulation::Afsk1200.airtime(1200), Duration::from_secs(1));
        assert_eq!(
            Modulation::G3ruh9600.airtime(4800),
            Duration::from_millis(500)
        );
        let psk = |coding| Modulation::Psk {
            mode: crate::psk::Mode::Qpsk,
            symbol_rate: 1000.0,
            rrc_alpha: 0.25,
            coding,
        };
        assert_eq!(psk(Code::None).airtime(1000), Duration::from_millis(500));
        assert_eq!(psk(Code::ViterbiK7).airtime(994), Duration::from_secs(1));
        assert_eq!(
            psk(Code::LdpcTc512).airtime(256),
            Duration::from_millis(320)
        );
        assert_eq!(
            psk(Code::LdpcTc512).airtime(257),
            Duration::from_millis(608)
        );
        assert_eq!(psk(Code::LdpcTc512).airtime(0), Duration::ZERO);
    }
}

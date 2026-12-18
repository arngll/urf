// SPDX-License-Identifier: ISC

use std::num::NonZeroU32;

use packet_api::v1;

use super::{Malformed, known, port_name, wires};
use crate::types::arngll::Protocol;
use crate::types::port;

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, strum::Display, strum::EnumIter, strum::EnumString,
)]
#[strum(serialize_all = "UPPERCASE")]
pub enum Modulation {
    Afsk1200,
    G3ruh9600,
    Qpsk,
    Oqpsk,
}

/// 1200 baud, as a rate rather than a number that might be zero.
const BAUD_1200: NonZeroU32 = NonZeroU32::new(1200).unwrap();

/// 9600 baud, likewise.
const BAUD_9600: NonZeroU32 = NonZeroU32::new(9600).unwrap();

impl Modulation {
    /// Physical baud rate for this modulation type.
    ///
    /// Never zero, and the type says so: the adaptive T1 estimator
    /// divides by this rate to derive the physical floor on a frame's
    /// transit time, and a rate of zero would be a modulation that
    /// never sends anything.
    pub const fn baud_rate(self) -> NonZeroU32 {
        match self {
            Self::Afsk1200 => BAUD_1200,
            Self::G3ruh9600 => BAUD_9600,
            Self::Qpsk => BAUD_9600,
            Self::Oqpsk => BAUD_9600,
        }
    }
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, strum::Display, strum::EnumIter, strum::EnumString,
)]
#[strum(serialize_all = "UPPERCASE")]
pub enum Framing {
    Hdlc,
    #[strum(to_string = "FX25", serialize = "FX.25")]
    Fx25,
    Il2p,
    Il2pc,
    #[strum(to_string = "IEEE802154", serialize = "IEEE802.15.4")]
    Ieee802154,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Mode {
    pub modulation: Modulation,
    pub framing: Framing,
}

impl std::fmt::Display for Mode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.modulation, self.framing)
    }
}

impl TryFrom<v1::LinkMode> for Mode {
    type Error = Malformed;

    fn try_from(mode: v1::LinkMode) -> Result<Self, Malformed> {
        let modulation = match mode.modulation() {
            v1::Modulation::Afsk1200 => Modulation::Afsk1200,
            v1::Modulation::G3ruh9600 => Modulation::G3ruh9600,
            v1::Modulation::Qpsk => Modulation::Qpsk,
            v1::Modulation::Oqpsk => Modulation::Oqpsk,
            v1::Modulation::Unspecified => return Err(Malformed::absent("modulation")),
        };
        let framing = match mode.framing() {
            v1::Framing::Hdlc => Framing::Hdlc,
            v1::Framing::Fx25 => Framing::Fx25,
            v1::Framing::Il2p => Framing::Il2p,
            v1::Framing::Il2pc => Framing::Il2pc,
            v1::Framing::Ieee802154 => Framing::Ieee802154,
            v1::Framing::Unspecified => return Err(Malformed::absent("framing")),
        };
        Ok(Self { modulation, framing })
    }
}

impl From<Mode> for v1::LinkMode {
    fn from(mode: Mode) -> Self {
        let modulation = match mode.modulation {
            Modulation::Afsk1200 => v1::Modulation::Afsk1200,
            Modulation::G3ruh9600 => v1::Modulation::G3ruh9600,
            Modulation::Qpsk => v1::Modulation::Qpsk,
            Modulation::Oqpsk => v1::Modulation::Oqpsk,
        };
        let framing = match mode.framing {
            Framing::Hdlc => v1::Framing::Hdlc,
            Framing::Fx25 => v1::Framing::Fx25,
            Framing::Il2p => v1::Framing::Il2p,
            Framing::Il2pc => v1::Framing::Il2pc,
            Framing::Ieee802154 => v1::Framing::Ieee802154,
        };
        Self { modulation: modulation.into(), framing: framing.into() }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Medium {
    Radio(Option<Mode>),
    Wire,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub port: port::Name,
    pub medium: Medium,
    pub bit_rate: u32,
    pub largest_frame: u32,
}

impl TryFrom<v1::Link> for Link {
    type Error = Malformed;

    fn try_from(link: v1::Link) -> Result<Self, Malformed> {
        let medium = match link.medium.ok_or_else(|| Malformed::absent("medium"))? {
            v1::link::Medium::Radio(mode) => Medium::Radio(known(Some(mode))),
            v1::link::Medium::Wire(v1::Wire {}) => Medium::Wire,
        };
        Ok(Self {
            port: port_name("port", &link.port)?,
            medium,
            bit_rate: link.bit_rate,
            largest_frame: link.largest_frame,
        })
    }
}

impl From<Link> for v1::Link {
    fn from(link: Link) -> Self {
        let medium = match link.medium {
            Medium::Radio(mode) => {
                v1::link::Medium::Radio(mode.map(Into::into).unwrap_or_default())
            }
            Medium::Wire => v1::link::Medium::Wire(v1::Wire {}),
        };
        Self {
            port: link.port.to_string(),
            medium: Some(medium),
            bit_rate: link.bit_rate,
            largest_frame: link.largest_frame,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Offers {
    Radio { default: Option<Mode>, modes: Vec<Mode> },
    Wire,
}

impl Offers {
    pub fn offers(&self, mode: Mode) -> bool {
        match self {
            Self::Radio { modes, .. } => modes.contains(&mode),
            Self::Wire => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Port {
    pub name: port::Name,
    pub offers: Offers,
    pub bit_rate: u32,
    pub largest_frame: u32,
    pub arngll_protocol: Option<Protocol>,
}

fn offers(medium: v1::port::Medium) -> Offers {
    match medium {
        v1::port::Medium::Radio(radio) => Offers::Radio {
            default: known(radio.default_mode),
            modes: radio.modes.into_iter().filter_map(|mode| known(Some(mode))).collect(),
        },
        v1::port::Medium::Wire(v1::Wire {}) => Offers::Wire,
    }
}

impl TryFrom<v1::Port> for Port {
    type Error = Malformed;

    fn try_from(port: v1::Port) -> Result<Self, Malformed> {
        let offers = offers(port.medium.ok_or_else(|| Malformed::absent("medium"))?);
        Ok(Self {
            name: port_name("name", &port.name)?,
            offers,
            bit_rate: port.bit_rate,
            largest_frame: port.largest_frame,
            arngll_protocol: port
                .arngll_protocol
                .map(|n| super::arngll::protocol("arngll_protocol", n))
                .transpose()?,
        })
    }
}

impl From<Port> for v1::Port {
    fn from(port: Port) -> Self {
        let medium = match port.offers {
            Offers::Radio { default, modes } => v1::port::Medium::Radio(v1::Radio {
                default_mode: default.map(Into::into),
                modes: wires(modes),
            }),
            Offers::Wire => v1::port::Medium::Wire(v1::Wire {}),
        };
        Self {
            name: port.name.to_string(),
            medium: Some(medium),
            bit_rate: port.bit_rate,
            largest_frame: port.largest_frame,
            arngll_protocol: port.arngll_protocol.map(Protocol::get),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Reception {
    pub mode: Option<Mode>,
    pub level: f32,
    pub noise_floor: f32,
    pub snr_db: f32,
    pub corrected: Option<u32>,
}

impl From<v1::Reception> for Reception {
    fn from(reception: v1::Reception) -> Self {
        Self {
            mode: known(reception.mode),
            level: reception.level,
            noise_floor: reception.noise_floor,
            snr_db: reception.snr_db,
            corrected: reception.corrected,
        }
    }
}

impl From<Reception> for v1::Reception {
    fn from(reception: Reception) -> Self {
        Self {
            mode: reception.mode.map(Into::into),
            level: reception.level,
            noise_floor: reception.noise_floor,
            snr_db: reception.snr_db,
            corrected: reception.corrected,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Attempt {
    pub number: u32,
    pub of: u32,
}

impl From<v1::Attempt> for Attempt {
    fn from(attempt: v1::Attempt) -> Self {
        Self { number: attempt.number, of: attempt.of }
    }
}

impl From<Attempt> for v1::Attempt {
    fn from(attempt: Attempt) -> Self {
        Self { number: attempt.number, of: attempt.of }
    }
}

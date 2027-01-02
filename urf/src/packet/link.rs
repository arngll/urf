// SPDX-License-Identifier: ISC

use std::num::{NonZeroU16, NonZeroU32};

use packet_api::v1;
use urf_protocol::ax25::Modulus;
use urf_protocol::framing::{
    FX25_SURE_FRAME, HDLC_ENCODED, IEEE802154_PAYLOAD, IL2P_PAYLOAD, LONGEST_BURST, frame_in_hdlc,
    info_in,
};

use super::wire::{Malformed, known, port_name, wires};
use crate::arngll::Protocol;
use crate::port;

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

/// 1200 baud.
const BAUD_1200: NonZeroU32 = NonZeroU32::new(1200).unwrap();

/// 9600 baud.
const BAUD_9600: NonZeroU32 = NonZeroU32::new(9600).unwrap();

impl Modulation {
    /// Physical baud rate for this modulation type.
    ///
    /// The type is non-zero because the adaptive T1 estimator divides by
    /// this rate to derive the physical floor on a frame's transit time.
    pub const fn baud_rate(self) -> NonZeroU32 {
        match self {
            Self::Afsk1200 => BAUD_1200,
            Self::G3ruh9600 => BAUD_9600,
            Self::Qpsk => BAUD_9600,
            Self::Oqpsk => BAUD_9600,
        }
    }

    pub fn longest_hdlc_frame(self) -> usize {
        let encoded = match self {
            Self::Afsk1200 | Self::G3ruh9600 => {
                let bits = u128::from(self.baud_rate().get()) * LONGEST_BURST.as_millis() / 1000;
                usize::try_from(bits / 8).map_or(HDLC_ENCODED, |octets| octets.min(HDLC_ENCODED))
            }
            Self::Qpsk | Self::Oqpsk => HDLC_ENCODED,
        };
        frame_in_hdlc(encoded)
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

impl Framing {
    fn longest_frame(self) -> Option<usize> {
        match self {
            Self::Hdlc | Self::Fx25 => None,
            Self::Il2p | Self::Il2pc => Some(IL2P_PAYLOAD),
            Self::Ieee802154 => Some(IEEE802154_PAYLOAD),
        }
    }

    pub fn largest_info(self, modulus: Modulus, digipeaters: usize) -> Option<NonZeroU16> {
        info_of(self.longest_frame()?, modulus, digipeaters)
    }

    pub fn largest_sure_info(self, modulus: Modulus, digipeaters: usize) -> Option<NonZeroU16> {
        let sure_frame = match self {
            Self::Fx25 => Some(FX25_SURE_FRAME),
            _ => self.longest_frame(),
        };
        info_of(sure_frame?, modulus, digipeaters)
    }
}

fn info_of(frame: usize, modulus: Modulus, digipeaters: usize) -> Option<NonZeroU16> {
    let info = u16::try_from(info_in(frame, modulus, digipeaters)).ok()?;
    Some(NonZeroU16::new(info).unwrap_or(NonZeroU16::MIN))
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

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Loss(f64);

impl Eq for Loss {}

impl Loss {
    pub fn new(per_octet: f64) -> Option<Self> {
        if per_octet.is_finite() && per_octet >= 0.0 { Some(Self(per_octet)) } else { None }
    }

    pub fn per_octet(self) -> f64 {
        self.0
    }

    fn parse(field: &str, per_octet: f64) -> Result<Self, Malformed> {
        Self::new(per_octet)
            .ok_or_else(|| Malformed::new(field, format!("{per_octet} is not a number from 0 up")))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Occupancy(f64);

impl Eq for Occupancy {}

impl Occupancy {
    pub fn new(fraction: f64) -> Option<Self> {
        (0.0..=1.0).contains(&fraction).then_some(Self(fraction))
    }

    pub fn fraction(self) -> f64 {
        self.0
    }

    fn parse(field: &str, fraction: f64) -> Result<Self, Malformed> {
        Self::new(fraction)
            .ok_or_else(|| Malformed::new(field, format!("{fraction} is not 0 to 1")))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Port {
    pub name: port::Name,
    pub offers: Offers,
    pub bit_rate: u32,
    pub largest_frame: u32,
    pub largest_arngll_packet: NonZeroU16,
    pub paclen: NonZeroU16,
    pub arngll_protocol: Option<Protocol>,
    pub loss: Option<Loss>,
    pub occupancy: Option<Occupancy>,
    pub effective_packet_size: Option<NonZeroU16>,
}

fn packet_size(field: &str, n: u32) -> Result<NonZeroU16, Malformed> {
    u16::try_from(n)
        .ok()
        .and_then(NonZeroU16::new)
        .ok_or_else(|| Malformed::new(field, format!("{n} is not 1 to {}", u16::MAX)))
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
            largest_arngll_packet: packet_size(
                "largest_arngll_packet",
                port.largest_arngll_packet,
            )?,
            paclen: packet_size("paclen", port.paclen)?,
            arngll_protocol: port
                .arngll_protocol
                .map(|n| crate::arngll::wire::protocol("arngll_protocol", n))
                .transpose()?,
            loss: port.loss.map(|loss| Loss::parse("loss", loss)).transpose()?,
            occupancy: port
                .occupancy
                .map(|fraction| Occupancy::parse("occupancy", fraction))
                .transpose()?,
            effective_packet_size: port
                .effective_packet_size
                .map(|size| packet_size("effective_packet_size", size))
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
            largest_arngll_packet: port.largest_arngll_packet.get().into(),
            paclen: port.paclen.get().into(),
            arngll_protocol: port.arngll_protocol.map(Protocol::get),
            loss: port.loss.map(Loss::per_octet),
            occupancy: port.occupancy.map(Occupancy::fraction),
            effective_packet_size: port.effective_packet_size.map(|size| size.get().into()),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn sure(framing: Framing, digipeaters: usize) -> [Option<u16>; 2] {
        [Modulus::Mod8, Modulus::Mod128]
            .map(|modulus| framing.largest_sure_info(modulus, digipeaters).map(NonZeroU16::get))
    }

    #[test]
    fn a_framing_is_sure_to_carry_what_its_header_and_worst_stuffing_leave() {
        assert_eq!(sure(Framing::Hdlc, 0), [None, None]);
        assert_eq!(sure(Framing::Fx25, 0), [Some(179), Some(178)]);
        assert_eq!(sure(Framing::Il2p, 0), [Some(1007), Some(1006)]);
        assert_eq!(sure(Framing::Il2pc, 0), [Some(1007), Some(1006)]);
        assert_eq!(sure(Framing::Ieee802154, 0), [Some(109), Some(108)]);
    }

    #[test]
    fn each_digipeater_takes_seven_octets_of_the_information() {
        assert_eq!(sure(Framing::Hdlc, 8), [None, None]);
        assert_eq!(sure(Framing::Fx25, 1), [Some(172), Some(171)]);
        assert_eq!(sure(Framing::Il2pc, 2), [Some(993), Some(992)]);
        assert_eq!(sure(Framing::Ieee802154, 8), [Some(53), Some(52)]);
    }

    #[test]
    fn a_framing_that_can_send_no_longer_frame_bounds_the_information_and_fx25_and_hdlc_do_not() {
        let most = |framing: Framing, digipeaters| {
            framing.largest_info(Modulus::Mod128, digipeaters).map(NonZeroU16::get)
        };
        assert_eq!(most(Framing::Hdlc, 0), None);
        assert_eq!(most(Framing::Fx25, 0), None);
        assert_eq!(most(Framing::Il2p, 0), Some(1006));
        assert_eq!(most(Framing::Il2pc, 2), Some(992));
        assert_eq!(most(Framing::Ieee802154, 0), Some(108));
        assert_eq!(most(Framing::Ieee802154, 1), Some(101));
    }

    #[test]
    fn a_frame_too_long_for_fx25_goes_as_hdlc_and_il2p_and_802154_carry_no_longer_one() {
        assert_eq!(Framing::Hdlc.longest_frame(), None);
        assert_eq!(Framing::Fx25.longest_frame(), None);
        assert_eq!(Framing::Il2p.longest_frame(), Some(1023));
        assert_eq!(Framing::Il2pc.longest_frame(), Some(1023));
        assert_eq!(Framing::Ieee802154.longest_frame(), Some(125));
    }
}

#[cfg(test)]
mod properties;

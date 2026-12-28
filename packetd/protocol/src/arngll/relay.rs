//! ARNGLL relay and MAC-layer acknowledgment.
//!
//! `sent_on` flips the direction bit of a frame that a relay sends on.
//! An `Ack` is what a frame with `ack_requested` set asks for: its
//! checksum, in the name of the station it is for.  `Ack::frame`
//! produces that Ack frame, and a sender, the relay included, awaits it.
//!
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md)

use std::borrow::Cow;

use crate::arngll::frame::{self, Direction, FrameInfo, FrameType};
use urf::arngll::HamAddr;

#[must_use]
pub fn sent_on(raw_frame: &[u8]) -> Vec<u8> {
    frame::with_direction(raw_frame, Direction::Outbound)
}

/// The acknowledgment checksum (ACS) of a frame as it went on the
/// air, without its FCS: what an Ack for it names, and what a sender
/// awaiting one matches on.
pub fn acknowledgment(raw_frame: &[u8]) -> u16 {
    crate::fcs::X25.checksum(raw_frame)
}

/// The station in whose name `frame` is acknowledged: its destination;
/// none when it asks for no acknowledgment or is for more than one
/// station.
#[must_use]
pub fn acknowledger(frame: &FrameInfo) -> Option<HamAddr> {
    (frame.ack_requested && frame.dst.is_unicast()).then_some(frame.dst)
}

/// A MAC-level acknowledgment: the checksum of the frame it answers,
/// and the station it names as its source.  A sender awaits the one its
/// frame asks for, and only that one acknowledges it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Ack {
    /// The acknowledgment checksum of the frame answered.
    pub acs: u16,
    /// The station the Ack names as its source.
    pub from: HamAddr,
}

impl Ack {
    #[must_use]
    pub fn to_await(frame: &FrameInfo, raw: &[u8]) -> Option<Self> {
        let from = acknowledger(frame)?;
        let acs = match frame.relay {
            Some((_, Direction::Inbound)) => acknowledgment(&sent_on(raw)),
            _ => acknowledgment(raw),
        };
        Some(Self { acs, from })
    }

    /// The Ack that `frame` is, when it is an Ack frame.
    #[must_use]
    pub fn heard(frame: &FrameInfo) -> Option<Self> {
        (frame.frame_type == FrameType::Ack).then_some(Self { acs: frame.ack_crc, from: frame.src })
    }

    /// The Ack frame that says this.
    #[must_use]
    pub fn frame(self) -> FrameInfo {
        FrameInfo {
            frame_type: FrameType::Ack,
            src: self.from,
            ack_crc: self.acs,
            ..FrameInfo::EMPTY
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Heard<'a> {
    Ack(Ack),
    TowardRelay(TowardRelay<'a>),
    Arrived(Arrived<'a>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TowardRelay<'a> {
    relay: HamAddr,
    info: FrameInfo,
    payload: &'a [u8],
    raw: &'a [u8],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Arrived<'a> {
    info: FrameInfo,
    payload: &'a [u8],
    raw: Cow<'a, [u8]>,
}

impl<'a> Heard<'a> {
    #[must_use]
    pub fn of(info: FrameInfo, payload: &'a [u8], raw: &'a [u8]) -> Self {
        if let Some(ack) = Ack::heard(&info) {
            return Self::Ack(ack);
        }
        match info.relay {
            Some((relay, Direction::Inbound)) => {
                Self::TowardRelay(TowardRelay { relay, info, payload, raw })
            }
            _ => Self::Arrived(Arrived { info, payload, raw: raw.into() }),
        }
    }
}

impl<'a> TowardRelay<'a> {
    pub fn relay(&self) -> HamAddr {
        self.relay
    }

    pub fn info(&self) -> &FrameInfo {
        &self.info
    }

    pub fn payload(&self) -> &'a [u8] {
        self.payload
    }

    #[must_use]
    pub fn sent_on(self) -> Arrived<'a> {
        let info = FrameInfo { relay: Some((self.relay, Direction::Outbound)), ..self.info };
        Arrived { info, payload: self.payload, raw: sent_on(self.raw).into() }
    }
}

impl<'a> Arrived<'a> {
    pub fn info(&self) -> &FrameInfo {
        &self.info
    }

    pub fn payload(&self) -> &'a [u8] {
        self.payload
    }

    pub fn raw(&self) -> &[u8] {
        &self.raw
    }

    #[must_use]
    pub fn ack(&self) -> Option<Ack> {
        Ack::to_await(&self.info, &self.raw)
    }
}

#[cfg(test)]
mod tests;

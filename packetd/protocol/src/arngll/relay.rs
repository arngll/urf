//! ARNGLL relay and MAC-layer acknowledgment.
//!
//! `relay` flips the direction bit when a frame's relay address matches
//! one of our addresses.  An `Ack` is what a frame with `ack_requested`
//! set asks for: its checksum, in the name of the station it is for.
//! `generate_ack` produces that Ack frame, and a sender, the relay
//! included, awaits it.
//!
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md)

use std::collections::BTreeSet;

use bytes::Bytes;

use crate::arngll::frame::{Direction, FrameInfo, FrameType};
use urf::arngll::HamAddr;

/// Relay a frame if its relay address matches one of our addresses and
/// the direction bit indicates it is heading toward the relay (not yet relayed).
///
/// Returns a modified `FrameInfo` with the direction bit flipped, or `None`
/// if no relaying is needed.  The payload is unchanged by relay.
pub fn relay(frame: &FrameInfo, our_addresses: &[HamAddr]) -> Option<FrameInfo> {
    let (relay_addr, dir) = frame.relay?;
    if dir == Direction::Outbound {
        return None;
    }
    if !our_addresses.contains(&relay_addr) {
        return None;
    }
    Some(FrameInfo { relay: Some((relay_addr, Direction::Outbound)), ..*frame })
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
    /// The Ack that `frame`, as `raw` has it on the air, asks for; none
    /// when it asks for no acknowledgment, or is on its way to a relay.
    #[must_use]
    pub fn asked_by(frame: &FrameInfo, raw: &[u8]) -> Option<Self> {
        if matches!(frame.relay, Some((_, Direction::Inbound))) {
            return None;
        }
        acknowledger(frame).map(|from| Self { acs: acknowledgment(raw), from })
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

/// Generate a MAC-layer Ack frame if `ack_requested` is set on the input frame.
///
/// The Ack frame's source is the destination of the original frame.
/// `raw_frame` is the original frame bytes used to compute the ack CRC.
pub fn generate_ack(frame: &FrameInfo, raw_frame: &[u8]) -> Option<FrameInfo> {
    Ack::asked_by(frame, raw_frame).map(Ack::frame)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Awaiting {
    from: HamAddr,
    acs: BTreeSet<u16>,
    through: Option<Through>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Through {
    src: HamAddr,
    relay: HamAddr,
    payload: Bytes,
}

impl Awaiting {
    #[must_use]
    pub fn of(frame: &FrameInfo, payload: &[u8], raw: &[u8]) -> Option<Self> {
        let from = acknowledger(frame)?;
        let acs = Ack::asked_by(frame, raw).map(|ack| ack.acs).into_iter().collect();
        let through = match frame.relay {
            Some((relay, Direction::Inbound)) => {
                Some(Through { src: frame.src, relay, payload: Bytes::copy_from_slice(payload) })
            }
            _ => None,
        };
        Some(Self { from, acs, through })
    }

    pub fn hears(&mut self, frame: &FrameInfo, payload: &[u8], raw: &[u8]) -> Option<Ack> {
        if let Some(ack) = Ack::heard(frame) {
            return (ack.from == self.from && self.acs.contains(&ack.acs)).then_some(ack);
        }
        let through = self.through.as_ref()?;
        if frame.dst == self.from && through.sent_on(frame, payload) {
            self.acs.insert(acknowledgment(raw));
        }
        None
    }
}

impl Through {
    fn sent_on(&self, frame: &FrameInfo, payload: &[u8]) -> bool {
        frame.src == self.src
            && frame.relay == Some((self.relay, Direction::Outbound))
            && payload == self.payload
    }
}

#[cfg(test)]
mod tests;

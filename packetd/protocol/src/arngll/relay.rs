//! ARNGLL relay and MAC-layer acknowledgment.
//!
//! `relay` flips the direction bit when a frame's relay address matches
//! one of our addresses.  `generate_ack` produces an Ack frame when
//! `ack_requested` is set.
//!
//! Design: [architecture](../../../docs/design/ax25-netrom-architecture.md)

use crate::arngll::frame::{Direction, FrameInfo, FrameType};
use crate::hamaddr::HamAddr;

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
    Some(FrameInfo {
        relay: Some((relay_addr, Direction::Outbound)),
        ..*frame
    })
}

/// The acknowledgment checksum (ACS) of a frame as it went on the
/// air, without its FCS: what an Ack for it names, and what a sender
/// awaiting one matches on.
pub fn acknowledgment(raw_frame: &[u8]) -> u16 {
    crate::fcs::X25.checksum(raw_frame)
}

/// Generate a MAC-layer Ack frame if `ack_requested` is set on the input frame.
///
/// The Ack frame's source is the destination of the original frame (or the
/// relay address if the frame was relayed to us), as the reference
/// implementation has it.  `raw_frame` is the original frame bytes
/// used to compute the ack CRC.
pub fn generate_ack(frame: &FrameInfo, raw_frame: &[u8]) -> Option<FrameInfo> {
    if !frame.ack_requested {
        return None;
    }
    let src = if let Some((relay, Direction::Outbound)) = frame.relay {
        relay
    } else {
        frame.dst
    };
    Some(FrameInfo {
        frame_type: FrameType::Ack,
        src,
        ack_crc: acknowledgment(raw_frame),
        ..FrameInfo::EMPTY
    })
}

#[cfg(test)]
mod tests;

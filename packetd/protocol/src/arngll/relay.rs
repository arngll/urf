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

/// CRC-16/X.25 (CRC-CCITT) used for ARNGLL MAC-layer ack CRC.
const CRC_X25: crc::Crc<u16> = crc::Crc::<u16>::new(&crc::CRC_16_IBM_SDLC);

/// The acknowledgment checksum (ACS) of a frame as it went on the
/// air, without its FCS: what an Ack for it names, and what a sender
/// awaiting one matches on.
pub fn acknowledgment(raw_frame: &[u8]) -> u16 {
    CRC_X25.checksum(raw_frame)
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
mod tests {
    use super::*;

    fn addr(s: &str) -> HamAddr {
        HamAddr::try_from_callsign(s).unwrap()
    }

    fn data_frame_with_relay(relay_addr: HamAddr, dir: Direction) -> FrameInfo {
        FrameInfo::data(addr("X1X"), addr("HUXLEY"), Some((relay_addr, dir)))
    }

    #[test]
    fn relay_matches_toward_relay() {
        let frame = data_frame_with_relay(addr("VK3XX"), Direction::Inbound);
        let our = [addr("VK3XX")];
        let relayed = relay(&frame, &our).unwrap();
        assert_eq!(relayed.relay, Some((addr("VK3XX"), Direction::Outbound)));
        assert_eq!(relayed.dst, frame.dst);
        assert_eq!(relayed.src, frame.src);
    }

    #[test]
    fn relay_already_relayed() {
        let frame = data_frame_with_relay(addr("VK3XX"), Direction::Outbound);
        let our = [addr("VK3XX")];
        assert!(relay(&frame, &our).is_none());
    }

    #[test]
    fn relay_no_relay_addr() {
        let frame = FrameInfo {
            frame_type: FrameType::Data,
            dst: addr("X1X"),
            src: addr("HUXLEY"),
            ..FrameInfo::EMPTY
        };
        let our = [addr("VK3XX")];
        assert!(relay(&frame, &our).is_none());
    }

    #[test]
    fn relay_no_match() {
        let frame = data_frame_with_relay(addr("OTHER"), Direction::Inbound);
        let our = [addr("VK3XX")];
        assert!(relay(&frame, &our).is_none());
    }

    #[test]
    fn ack_generation() {
        let frame = FrameInfo {
            frame_type: FrameType::Data,
            ack_requested: true,
            dst: addr("VK3XX"),
            src: addr("HUXLEY"),
            ..FrameInfo::EMPTY
        };
        let raw = frame.to_vec(b"test");
        let ack = generate_ack(&frame, &raw).unwrap();
        assert_eq!(ack.frame_type, FrameType::Ack);
        assert_eq!(ack.src, frame.dst);
        assert_ne!(ack.ack_crc, 0); // CRC computed from raw bytes.
    }

    #[test]
    fn ack_generation_via_relay() {
        let frame = FrameInfo {
            frame_type: FrameType::Data,
            ack_requested: true,
            dst: addr("X1X"),
            src: addr("HUXLEY"),
            relay: Some((addr("VK3XX"), Direction::Outbound)),
            ..FrameInfo::EMPTY
        };
        let raw = frame.to_vec(b"relay");
        let ack = generate_ack(&frame, &raw).unwrap();
        assert_eq!(ack.frame_type, FrameType::Ack);
        assert_eq!(ack.src, addr("VK3XX"));
        assert_ne!(ack.ack_crc, 0);
    }

    #[test]
    fn no_ack_when_not_requested() {
        let frame = FrameInfo {
            frame_type: FrameType::Data,
            ack_requested: false,
            dst: addr("VK3XX"),
            src: addr("HUXLEY"),
            ..FrameInfo::EMPTY
        };
        assert!(generate_ack(&frame, &[]).is_none());
    }

    #[test]
    fn ack_crc_is_deterministic() {
        let frame = FrameInfo {
            frame_type: FrameType::Data,
            ack_requested: true,
            dst: addr("VK3XX"),
            src: addr("HUXLEY"),
            ..FrameInfo::EMPTY
        };
        let raw = frame.to_vec(b"determinism");
        let ack1 = generate_ack(&frame, &raw).unwrap();
        let ack2 = generate_ack(&frame, &raw).unwrap();
        assert_eq!(ack1.ack_crc, ack2.ack_crc);
    }
}

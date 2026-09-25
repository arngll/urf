// SPDX-License-Identifier: MIT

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

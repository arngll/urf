// SPDX-License-Identifier: ISC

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
fn acknowledgment_is_crc16_x25() {
    assert_eq!(acknowledgment(b"123456789"), 0x906E);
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
    assert_eq!(ack.ack_crc, 0x10C9);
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
    assert_eq!(ack.ack_crc, 0xE697);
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
fn a_frame_to_a_station_asks_for_an_ack_in_that_stations_name() {
    let frame = FrameInfo::data(addr("VK3XX"), addr("HUXLEY"), None).with_ack_requested(true);
    let raw = frame.to_vec(b"test");
    assert_eq!(
        Ack::asked_by(&frame, &raw),
        Some(Ack {
            acs: 0x10C9,
            from: addr("VK3XX"),
        })
    );
}

#[test]
fn a_frame_sent_toward_its_relay_asks_for_an_ack_in_its_destinations_name() {
    let frame = data_frame_with_relay(addr("VK3XX"), Direction::Inbound).with_ack_requested(true);
    let raw = frame.to_vec(b"relay");
    assert_eq!(
        Ack::asked_by(&frame, &raw),
        Some(Ack {
            acs: 0xB653,
            from: addr("X1X"),
        })
    );
}

#[test]
fn a_frame_the_relay_sent_on_asks_for_an_ack_in_the_relays_name() {
    let frame = data_frame_with_relay(addr("VK3XX"), Direction::Outbound).with_ack_requested(true);
    let raw = frame.to_vec(b"relay");
    assert_eq!(
        Ack::asked_by(&frame, &raw),
        Some(Ack {
            acs: 0xE697,
            from: addr("VK3XX"),
        })
    );
}

#[test]
fn a_frame_asking_for_no_acknowledgment_asks_for_no_ack() {
    let frame = FrameInfo::data(addr("VK3XX"), addr("HUXLEY"), None);
    assert_eq!(Ack::asked_by(&frame, &frame.to_vec(b"test")), None);
}

#[test]
fn an_ack_frame_heard_is_the_ack_it_names() {
    let ack = Ack {
        acs: 0xBEEF,
        from: addr("HUXLEY"),
    };
    let raw = ack.frame().to_vec(&[]);
    let (heard, payload) = FrameInfo::parse(&raw).unwrap();
    assert_eq!(
        (heard.frame_type, heard.src, heard.ack_crc, payload),
        (FrameType::Ack, addr("HUXLEY"), 0xBEEF, &[][..])
    );
    assert_eq!(Ack::heard(&heard), Some(ack));
}

#[test]
fn a_data_frame_is_no_ack() {
    let frame = FrameInfo::data(addr("VK3XX"), addr("HUXLEY"), None);
    assert_eq!(Ack::heard(&frame), None);
}

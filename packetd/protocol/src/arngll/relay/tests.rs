// SPDX-License-Identifier: ISC

use super::*;
use urf::arngll::testing::ham;

fn data_frame_with_relay(relay_addr: HamAddr, dir: Direction) -> FrameInfo {
    FrameInfo::data(ham("X1X"), ham("HUXLEY"), Some((relay_addr, dir)))
}

fn toward<'a>(frame: &FrameInfo, payload: &'a [u8], raw: &'a [u8]) -> TowardRelay<'a> {
    match Heard::of(frame.clone(), payload, raw) {
        Heard::TowardRelay(toward) => toward,
        heard => panic!("not on its way to a relay: {heard:?}"),
    }
}

#[test]
fn a_frame_on_its_way_to_a_relay_arrives_only_as_the_relay_sends_it_on() {
    for asks in [true, false] {
        let inbound =
            data_frame_with_relay(ham("VK3XX"), Direction::Inbound).with_ack_requested(asks);
        let outbound =
            data_frame_with_relay(ham("VK3XX"), Direction::Outbound).with_ack_requested(asks);
        let raw = inbound.to_vec(b"relay");
        let toward = toward(&inbound, b"relay", &raw);
        assert_eq!((toward.relay(), toward.info()), (ham("VK3XX"), &inbound));
        let arrived = toward.sent_on();
        assert_eq!((arrived.info(), arrived.payload()), (&outbound, &b"relay"[..]));
        assert_eq!(arrived.raw(), outbound.to_vec(b"relay"));
        assert_eq!(Heard::of(outbound, b"relay", arrived.raw()), Heard::Arrived(arrived.clone()));
    }
}

#[test]
fn a_frame_that_names_no_relay_has_arrived() {
    let frame = data_frame_with_relay(ham("VK3XX"), Direction::Outbound);
    let direct = FrameInfo { relay: None, ..frame };
    let raw = direct.to_vec(b"test");
    let Heard::Arrived(arrived) = Heard::of(direct.clone(), b"test", &raw) else {
        panic!("a direct frame is not on its way to a relay");
    };
    assert_eq!(
        (arrived.info(), arrived.payload(), arrived.raw()),
        (&direct, &b"test"[..], &raw[..])
    );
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
        dst: ham("VK3XX"),
        src: ham("HUXLEY"),
        ..FrameInfo::EMPTY
    };
    let raw = frame.to_vec(b"test");
    let ack = Ack::to_await(&frame, &raw).unwrap().frame();
    assert_eq!(ack.frame_type, FrameType::Ack);
    assert_eq!(ack.src, frame.dst);
    assert_eq!(ack.ack_crc, 0x10C9);
}

#[test]
fn ack_generation_via_relay() {
    let frame = FrameInfo {
        frame_type: FrameType::Data,
        ack_requested: true,
        dst: ham("X1X"),
        src: ham("HUXLEY"),
        relay: Some((ham("VK3XX"), Direction::Outbound)),
        ..FrameInfo::EMPTY
    };
    let raw = frame.to_vec(b"relay");
    let ack = Ack::to_await(&frame, &raw).unwrap().frame();
    assert_eq!(ack.frame_type, FrameType::Ack);
    assert_eq!(ack.src, ham("X1X"));
    assert_eq!(ack.ack_crc, 0xE697);
}

#[test]
fn no_ack_when_not_requested() {
    let frame = FrameInfo {
        frame_type: FrameType::Data,
        ack_requested: false,
        dst: ham("VK3XX"),
        src: ham("HUXLEY"),
        ..FrameInfo::EMPTY
    };
    assert!(Ack::to_await(&frame, &[]).is_none());
}

#[test]
fn a_frame_to_more_than_one_station_asks_for_no_ack() {
    let relayed = Some((ham("VK3XX"), Direction::Outbound));
    for relay in [None, relayed] {
        let frame =
            FrameInfo::data(HamAddr::BROADCAST, ham("HUXLEY"), relay).with_ack_requested(true);
        assert_eq!(Ack::to_await(&frame, &frame.to_vec(b"cq")), None);
    }
}

#[test]
fn a_relay_changes_the_direction_bit_alone() {
    let came = std::vec![
        0x17, 0xB4, // data; 4-octet destination, 8-octet source; S, A, R, a reserved bit
        0x5C, 0xAC, 0x70, 0xF8, // N6DRC
        0x5C, 0xB6, 0x26, 0xE8, 0x00, 0x00, 0x00, 0x00, // N6NFI, padded
        0x5C, 0xAC, // the relay
        0x80, // SCF: encrypted, 4-octet MIC, key by addresses
        0x00, 0x00, 0x00, 0x01, // FCNT
        b'p', 0xDE, 0xAD, 0xBE, 0xEF,
    ];
    let mut onward = came.clone();
    onward[1] = 0xBC;
    assert_eq!(sent_on(&came), onward);
    let (info, payload) = FrameInfo::parse(&came).unwrap();
    let (relayed, _) = FrameInfo::parse(&onward).unwrap();
    let arrived = toward(&info, payload, &came).sent_on();
    assert_eq!((arrived.info(), arrived.raw()), (&relayed, &onward[..]));
}

#[test]
fn a_sender_awaits_the_ack_of_what_the_destination_hears_directly_or_from_the_relay() {
    let direct = FrameInfo::data(ham("VK3XX"), ham("HUXLEY"), None).with_ack_requested(true);
    let raw = direct.to_vec(b"test");
    assert_eq!(Ack::to_await(&direct, &raw), Some(Ack { acs: 0x10C9, from: ham("VK3XX") }));

    for direction in [Direction::Inbound, Direction::Outbound] {
        let frame = data_frame_with_relay(ham("VK3XX"), direction).with_ack_requested(true);
        let raw = frame.to_vec(b"relay");
        assert_eq!(Ack::to_await(&frame, &raw), Some(Ack { acs: 0xE697, from: ham("X1X") }));
    }
}

#[test]
fn a_frame_that_asks_for_no_ack_awaits_none() {
    let frame = FrameInfo::data(ham("VK3XX"), ham("HUXLEY"), None);
    assert_eq!(Ack::to_await(&frame, &frame.to_vec(b"test")), None);
}

#[test]
fn an_ack_frame_heard_is_the_ack_it_names() {
    let ack = Ack { acs: 0xBEEF, from: ham("HUXLEY") };
    let raw = ack.frame().to_vec(&[]);
    let (heard, payload) = FrameInfo::parse(&raw).unwrap();
    assert_eq!(
        (heard.frame_type, heard.src, heard.ack_crc, payload),
        (FrameType::Ack, ham("HUXLEY"), 0xBEEF, &[][..])
    );
    assert_eq!(Ack::heard(&heard), Some(ack));
    assert_eq!(Heard::of(heard, payload, &raw), Heard::Ack(ack));
}

#[test]
fn a_data_frame_is_no_ack() {
    let frame = FrameInfo::data(ham("VK3XX"), ham("HUXLEY"), None);
    assert_eq!(Ack::heard(&frame), None);
}

// SPDX-License-Identifier: ISC

use super::*;
use urf::arngll::testing::ham;

fn data_frame_with_relay(relay_addr: HamAddr, dir: Direction) -> FrameInfo {
    FrameInfo::data(ham("X1X"), ham("HUXLEY"), Some((relay_addr, dir)))
}

#[test]
fn relay_matches_toward_relay() {
    let frame = data_frame_with_relay(ham("VK3XX"), Direction::Inbound);
    let our = [ham("VK3XX")];
    let relayed = relay(&frame, &our).unwrap();
    assert_eq!(relayed.relay, Some((ham("VK3XX"), Direction::Outbound)));
    assert_eq!(relayed.dst, frame.dst);
    assert_eq!(relayed.src, frame.src);
}

#[test]
fn a_relay_leaves_the_ack_bit_as_the_source_set_it() {
    for asks in [true, false] {
        let inbound = data_frame_with_relay(ham("VK3XX"), Direction::Inbound);
        let outbound = data_frame_with_relay(ham("VK3XX"), Direction::Outbound);
        assert_eq!(
            relay(&inbound.with_ack_requested(asks), &[ham("VK3XX")]),
            Some(outbound.with_ack_requested(asks))
        );
    }
}

#[test]
fn relay_already_relayed() {
    let frame = data_frame_with_relay(ham("VK3XX"), Direction::Outbound);
    let our = [ham("VK3XX")];
    assert!(relay(&frame, &our).is_none());
}

#[test]
fn relay_no_relay_addr() {
    let frame = FrameInfo {
        frame_type: FrameType::Data,
        dst: ham("X1X"),
        src: ham("HUXLEY"),
        ..FrameInfo::EMPTY
    };
    let our = [ham("VK3XX")];
    assert!(relay(&frame, &our).is_none());
}

#[test]
fn relay_no_match() {
    let frame = data_frame_with_relay(ham("OTHER"), Direction::Inbound);
    let our = [ham("VK3XX")];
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
        dst: ham("VK3XX"),
        src: ham("HUXLEY"),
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
        dst: ham("X1X"),
        src: ham("HUXLEY"),
        relay: Some((ham("VK3XX"), Direction::Outbound)),
        ..FrameInfo::EMPTY
    };
    let raw = frame.to_vec(b"relay");
    let ack = generate_ack(&frame, &raw).unwrap();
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
    assert!(generate_ack(&frame, &[]).is_none());
}

#[test]
fn a_frame_to_a_station_asks_for_an_ack_in_that_stations_name() {
    let frame = FrameInfo::data(ham("VK3XX"), ham("HUXLEY"), None).with_ack_requested(true);
    let raw = frame.to_vec(b"test");
    assert_eq!(Ack::asked_by(&frame, &raw), Some(Ack { acs: 0x10C9, from: ham("VK3XX") }));
}

#[test]
fn a_frame_on_its_way_to_its_relay_is_acknowledged_by_nobody() {
    let frame = data_frame_with_relay(ham("VK3XX"), Direction::Inbound).with_ack_requested(true);
    assert_eq!(Ack::asked_by(&frame, &frame.to_vec(b"relay")), None);
}

#[test]
fn a_frame_the_relay_sent_on_asks_for_an_ack_in_its_destinations_name() {
    let frame = data_frame_with_relay(ham("VK3XX"), Direction::Outbound).with_ack_requested(true);
    let raw = frame.to_vec(b"relay");
    assert_eq!(Ack::asked_by(&frame, &raw), Some(Ack { acs: 0xE697, from: ham("X1X") }));
}

#[test]
fn a_frame_to_more_than_one_station_asks_for_no_ack() {
    let relayed = Some((ham("VK3XX"), Direction::Outbound));
    for relay in [None, relayed] {
        let frame =
            FrameInfo::data(HamAddr::BROADCAST, ham("HUXLEY"), relay).with_ack_requested(true);
        assert_eq!(Ack::asked_by(&frame, &frame.to_vec(b"cq")), None);
    }
}

fn hears(awaiting: &mut Awaiting, frame: &FrameInfo, payload: &[u8]) -> Option<Ack> {
    awaiting.hears(frame, payload, &frame.to_vec(payload))
}

fn hears_ack(awaiting: &mut Awaiting, acs: u16, from: &str) -> Option<Ack> {
    hears(awaiting, &Ack { acs, from: ham(from) }.frame(), &[])
}

fn acknowledged(acs: u16, from: &str) -> Ack {
    Ack { acs, from: ham(from) }
}

#[test]
fn a_frame_to_a_station_is_acknowledged_by_that_stations_ack_of_it() {
    let direct = FrameInfo::data(ham("VK3XX"), ham("HUXLEY"), None).with_ack_requested(true);
    let mut awaiting = Awaiting::of(&direct, b"test", &direct.to_vec(b"test")).unwrap();
    assert_eq!(hears_ack(&mut awaiting, 0xBEEF, "VK3XX"), None);
    assert_eq!(hears_ack(&mut awaiting, 0x10C9, "X1X"), None);
    assert_eq!(hears_ack(&mut awaiting, 0x10C9, "VK3XX"), Some(acknowledged(0x10C9, "VK3XX")));
}

#[test]
fn a_relay_is_answered_by_the_destinations_ack_of_the_frame_it_sent_on() {
    let onward = data_frame_with_relay(ham("VK3XX"), Direction::Outbound).with_ack_requested(true);
    let mut awaiting = Awaiting::of(&onward, b"relay", &onward.to_vec(b"relay")).unwrap();
    assert_eq!(hears(&mut awaiting, &onward, b"relay"), None);
    assert_eq!(hears_ack(&mut awaiting, 0xE697, "VK3XX"), None);
    assert_eq!(hears_ack(&mut awaiting, 0xE697, "X1X"), Some(acknowledged(0xE697, "X1X")));
}

#[test]
fn a_source_awaits_the_destinations_ack_of_the_frame_it_heard_its_relay_send_on() {
    let toward = data_frame_with_relay(ham("VK3XX"), Direction::Inbound).with_ack_requested(true);
    let onward = data_frame_with_relay(ham("VK3XX"), Direction::Outbound).with_ack_requested(true);
    let mut awaiting = Awaiting::of(&toward, b"relay", &toward.to_vec(b"relay")).unwrap();
    assert_eq!(hears_ack(&mut awaiting, 0xE697, "X1X"), None);
    assert_eq!(hears(&mut awaiting, &onward, b"relay"), None);
    assert_eq!(hears_ack(&mut awaiting, 0xB653, "X1X"), None);
    assert_eq!(hears_ack(&mut awaiting, 0xE697, "VK3XX"), None);
    assert_eq!(hears_ack(&mut awaiting, 0xE697, "X1X"), Some(acknowledged(0xE697, "X1X")));
}

#[test]
fn a_source_learns_nothing_from_another_frame_than_its_own_sent_on() {
    let relayed = |to, from, relay, direction| {
        FrameInfo::data(ham(to), ham(from), Some((ham(relay), direction))).with_ack_requested(true)
    };
    let toward = relayed("X1X", "HUXLEY", "VK3XX", Direction::Inbound);
    let mut awaiting = Awaiting::of(&toward, b"relay", &toward.to_vec(b"relay")).unwrap();
    for other in [
        relayed("N7LEM", "HUXLEY", "VK3XX", Direction::Outbound),
        relayed("X1X", "N7LEM", "VK3XX", Direction::Outbound),
        relayed("X1X", "HUXLEY", "N7LEM", Direction::Outbound),
        toward.clone(),
        FrameInfo::data(ham("X1X"), ham("HUXLEY"), None).with_ack_requested(true),
    ] {
        assert_eq!(hears(&mut awaiting, &other, b"relay"), None);
        let acs = acknowledgment(&other.to_vec(b"relay"));
        assert_eq!(hears_ack(&mut awaiting, acs, "X1X"), None, "{other:?}");
    }
    let onward = relayed("X1X", "HUXLEY", "VK3XX", Direction::Outbound);
    assert_eq!(hears(&mut awaiting, &onward, b"other"), None);
    let acs = acknowledgment(&onward.to_vec(b"other"));
    assert_eq!(hears_ack(&mut awaiting, acs, "X1X"), None);
}

#[test]
fn every_transmission_of_the_relays_that_the_source_heard_may_be_the_one_acknowledged() {
    let sealed = |direction, counter| {
        let security = crate::arngll::Security::authenticated(
            crate::arngll::KeyId::Pair,
            counter,
            crate::arngll::MicLen::Octets8,
        );
        data_frame_with_relay(ham("VK3XX"), direction)
            .with_ack_requested(true)
            .with_security(Some(security))
    };
    let toward = sealed(Direction::Inbound, 1);
    let first = sealed(Direction::Outbound, 7);
    let second = sealed(Direction::Outbound, 8);
    let acs = |frame: &FrameInfo| acknowledgment(&frame.to_vec(b"relay"));
    assert_ne!(acs(&first), acs(&second));
    for answered in [&first, &second] {
        let mut awaiting = Awaiting::of(&toward, b"relay", &toward.to_vec(b"relay")).unwrap();
        assert_eq!(hears(&mut awaiting, &first, b"relay"), None);
        assert_eq!(hears(&mut awaiting, &second, b"relay"), None);
        let acs = acs(answered);
        assert_eq!(hears_ack(&mut awaiting, acs, "X1X"), Some(acknowledged(acs, "X1X")));
    }
}

#[test]
fn a_frame_that_asks_for_no_ack_awaits_none() {
    let frame = FrameInfo::data(ham("VK3XX"), ham("HUXLEY"), None);
    assert_eq!(Awaiting::of(&frame, b"test", &frame.to_vec(b"test")), None);
}

#[test]
fn a_frame_asking_for_no_acknowledgment_asks_for_no_ack() {
    let frame = FrameInfo::data(ham("VK3XX"), ham("HUXLEY"), None);
    assert_eq!(Ack::asked_by(&frame, &frame.to_vec(b"test")), None);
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
}

#[test]
fn a_data_frame_is_no_ack() {
    let frame = FrameInfo::data(ham("VK3XX"), ham("HUXLEY"), None);
    assert_eq!(Ack::heard(&frame), None);
}

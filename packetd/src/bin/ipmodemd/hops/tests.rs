// SPDX-License-Identifier: ISC

use protocol::arngll::{Direction, FrameInfo, FrameType};
use urf::arngll::testing::ham;
use urf::arngll::{Address, Group, HamAddr};

use super::*;
use crate::routes::pattern;
use crate::testing::{SABME, ack, arngll, asking, frame, ui};

fn ax25(station: &str) -> Hop {
    Hop::Ax25(station.parse().unwrap())
}

fn arngll_station(address: &str) -> Hop {
    Hop::Arngll(Address::parse(address).unwrap())
}

fn handled_by(frame: &[u8]) -> Vec<Hop> {
    Frame::parse(frame).unwrap().handled_by()
}

fn goes_to(frame: &[u8], arngll: bool) -> Result<To, NotSent> {
    let broadcast = Broadcast { names: vec![pattern("nodes").unwrap()], arngll };
    Frame::parse(frame).unwrap().goes_to(&broadcast)
}

const THROUGH_DIGIPEATERS: [(&str, bool); 3] =
    [("VK2DOT", true), ("W1AW-1", false), ("KW1U", false)];

#[test]
fn the_arngll_frames_of_these_tests_are_arngll() {
    assert_eq!(arngll(ham("N7LEM"), "KZ2X", None), b"\x15\x00\x5c\xdc\x21\x48\x48\xed\x96\x00hi");
    assert_eq!(asking(ham("KZ2X"), "N7LEM", None), b"\x15\x20\x48\xed\x96\x00\x5c\xdc\x21\x48hi");
    assert_eq!(ack("N7LEM", 0x1234), b"\x21\x5c\xdc\x21\x48\x12\x34");
}

#[test]
fn an_ax25_frame_has_been_handled_by_its_source_and_the_digipeaters_that_repeated_it() {
    let frame = ui("KZ2X", "N7LEM-1", &THROUGH_DIGIPEATERS);
    assert_eq!(handled_by(&frame), [ax25("N7LEM-1"), ax25("VK2DOT")]);
}

#[test]
fn an_ax25_frame_goes_to_the_first_digipeater_that_has_not_repeated_it() {
    let frame = ui("KZ2X", "N7LEM", &THROUGH_DIGIPEATERS);
    assert_eq!(goes_to(&frame, false), Ok(To::Next(ax25("W1AW-1"))));
}

#[test]
fn an_ax25_frame_with_no_digipeater_left_goes_to_its_destination() {
    let to_kz2x = Ok(To::Next(ax25("KZ2X")));
    assert_eq!(goes_to(&ui("KZ2X", "N7LEM", &[]), false), to_kz2x);
    assert_eq!(goes_to(&ui("KZ2X", "N7LEM", &[("VK2DOT", true)]), false), to_kz2x);
}

#[test]
fn an_ax25_ui_frame_for_a_name_on_the_broadcast_line_goes_to_every_address() {
    assert_eq!(goes_to(&ui("NODES", "N7LEM", &[]), false), Ok(To::Every));
    let sabme = frame("NODES", "N7LEM", &[], SABME);
    assert_eq!(goes_to(&sabme, false), Ok(To::Next(ax25("NODES"))));
}

#[test]
fn arngll_true_makes_no_ax25_frame_a_broadcast() {
    assert_eq!(goes_to(&ui("QST", "N7LEM", &[]), true), Ok(To::Next(ax25("QST"))));
}

#[test]
fn an_arngll_frame_has_been_handled_by_its_source() {
    let direct = arngll(ham("KZ2X"), "N7LEM/1", None);
    assert_eq!(handled_by(&direct), [arngll_station("N7LEM/1")]);
    let toward_relay = arngll(ham("KZ2X"), "N7LEM/1", Some(("VK3XX", Direction::Inbound)));
    assert_eq!(handled_by(&toward_relay), [arngll_station("N7LEM/1")]);
}

#[test]
fn an_arngll_frame_that_its_relay_sent_has_been_handled_by_the_relay_too() {
    let from_relay = arngll(ham("KZ2X"), "N7LEM/1", Some(("VK3XX", Direction::Outbound)));
    assert_eq!(handled_by(&from_relay), [arngll_station("N7LEM/1"), arngll_station("VK3XX")]);
}

#[test]
fn an_acknowledgment_has_been_handled_by_the_station_that_acknowledges() {
    assert_eq!(handled_by(&ack("N7LEM/1", 0x1234)), [arngll_station("N7LEM/1")]);
}

#[test]
fn a_group_in_the_place_of_a_source_is_no_station() {
    let from_everyone = FrameInfo::data(ham("KZ2X"), HamAddr::BROADCAST, None).to_vec(b"hi");
    assert_eq!(handled_by(&from_everyone), []);
}

#[test]
fn an_arngll_frame_on_its_way_to_a_relay_goes_to_the_relay() {
    let relay = Some(("VK3XX", Direction::Inbound));
    let to_relay = Ok(To::Next(arngll_station("VK3XX")));
    assert_eq!(goes_to(&arngll(ham("N7LEM"), "KZ2X", relay), true), to_relay);
    assert_eq!(goes_to(&arngll(HamAddr::BROADCAST, "KZ2X", relay), true), to_relay);
}

#[test]
fn an_arngll_frame_without_a_relay_or_sent_by_it_goes_to_its_destination() {
    let to_n7lem = Ok(To::Next(arngll_station("N7LEM")));
    assert_eq!(goes_to(&arngll(ham("N7LEM"), "KZ2X", None), false), to_n7lem);
    let from_relay = Some(("VK3XX", Direction::Outbound));
    assert_eq!(goes_to(&arngll(ham("N7LEM"), "KZ2X", from_relay), false), to_n7lem);
}

#[test]
fn an_arngll_frame_for_everyone_goes_to_every_address_of_a_channel_that_allows_it() {
    let data = arngll(HamAddr::BROADCAST, "KZ2X", None);
    let beacon = FrameInfo::data(HamAddr::BROADCAST, ham("KZ2X"), None)
        .as_type(FrameType::Beacon)
        .to_vec(b"\x01");
    for frame in [data, beacon] {
        assert_eq!(goes_to(&frame, true), Ok(To::Every));
        let refused = goes_to(&frame, false).unwrap_err();
        assert_eq!(refused, NotSent::Group(HamAddr::BROADCAST));
        assert_eq!(
            refused.to_string(),
            "the frame is for the ARNGLL group FFFF, and the channel's broadcast line does not \
             say arngll=#true"
        );
    }
}

#[test]
fn an_arngll_frame_for_a_multicast_group_goes_to_every_address_of_a_channel_that_allows_it() {
    let group = HamAddr::from(Group::Ipv4([1, 0, 0]));
    let frame = arngll(group, "KZ2X", None);
    assert_eq!(goes_to(&frame, true), Ok(To::Every));
    assert_eq!(
        goes_to(&frame, false).unwrap_err().to_string(),
        "the frame is for the ARNGLL group FB00-0001, and the channel's broadcast line does not \
         say arngll=#true"
    );
}

#[test]
fn an_acknowledgment_goes_to_the_sender_of_the_frame_whose_checksum_it_carries() {
    for allowed in [false, true] {
        assert_eq!(goes_to(&ack("KZ2X", 0x8515), allowed), Ok(To::SenderOf(0x8515)));
    }
}

fn asks_for(frame: &[u8]) -> Option<u16> {
    Frame::parse(frame).unwrap().asks_for()
}

#[test]
fn a_frame_that_asks_is_answered_with_the_checksum_it_has_when_its_destination_hears_it() {
    let from_n7lem = |relay| asks_for(&asking(ham("KZ2X"), "N7LEM", relay));
    assert_eq!(from_n7lem(None), Some(0x8515));
    assert_eq!(from_n7lem(Some(("VK3XX", Direction::Inbound))), Some(0xa7e2));
    assert_eq!(from_n7lem(Some(("VK3XX", Direction::Outbound))), Some(0xa7e2));
}

#[test]
fn a_frame_that_nobody_acknowledges_asks_for_nothing() {
    assert_eq!(asks_for(&arngll(ham("KZ2X"), "N7LEM", None)), None);
    assert_eq!(asks_for(&asking(HamAddr::BROADCAST, "N7LEM", None)), None);
    assert_eq!(asks_for(&ack("N7LEM", 0x8515)), None);
    assert_eq!(asks_for(&ui("KZ2X", "N7LEM", &[])), None);
}

#[test]
fn octets_of_neither_protocol_are_no_frame() {
    assert_eq!(Frame::parse(b"\xff\xff\xff\xff\xff"), None);
}

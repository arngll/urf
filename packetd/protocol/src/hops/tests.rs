// SPDX-License-Identifier: ISC

use urf::arngll::Group;
use urf::arngll::testing::ham;
use urf::station::testing::id;

use super::*;
use crate::arngll::FrameInfo;
use crate::tests::frames::{ack, arngll, asking, ui};

fn ax25(station: &str) -> Hop {
    Hop::Ax25(id(station))
}

fn arngll_station(address: &str) -> Hop {
    Hop::Arngll(Address::parse(address).unwrap())
}

fn next_hop(raw: &[u8]) -> Next {
    crate::classify(raw).unwrap().next_hop()
}

fn handled_by(raw: &[u8]) -> Vec<Hop> {
    crate::classify(raw).unwrap().handled_by()
}

fn sent_by(raw: &[u8]) -> Option<Hop> {
    crate::classify(raw).unwrap().sent_by()
}

fn asks_for(raw: &[u8]) -> Option<u16> {
    crate::classify(raw).unwrap().asks_for(raw)
}

const THROUGH_DIGIPEATERS: [(&str, bool); 3] =
    [("VK2DOT", true), ("W1AW-1", false), ("KW1U", false)];

#[test]
fn an_ax25_frame_is_next_for_the_first_digipeater_that_has_not_repeated_it() {
    let frame = ui("KZ2X", "N7LEM", &THROUGH_DIGIPEATERS);
    assert_eq!(next_hop(&frame), Next::Station(ax25("W1AW-1")));
}

#[test]
fn an_ax25_frame_with_no_digipeater_left_is_next_for_its_destination() {
    let repeated = ui("KZ2X", "N7LEM", &[("VK2DOT", true)]);
    assert_eq!(next_hop(&ui("KZ2X", "N7LEM", &[])), Next::Station(ax25("KZ2X")));
    assert_eq!(next_hop(&repeated), Next::Station(ax25("KZ2X")));
}

#[test]
fn an_arngll_frame_is_next_for_its_relay_until_the_relay_has_sent_it() {
    let through = |direction| arngll(ham("KZ2X"), "N7LEM", Some(("VK3XX", direction)));
    assert_eq!(next_hop(&through(Direction::Inbound)), Next::Station(arngll_station("VK3XX")));
    assert_eq!(next_hop(&through(Direction::Outbound)), Next::Station(arngll_station("KZ2X")));
}

#[test]
fn an_arngll_frame_for_a_group_is_for_the_group_once_no_relay_is_ahead() {
    let ipv4 = HamAddr::from(Group::Ipv4([1, 0, 0]));
    let to_relay = arngll(ipv4, "N7LEM", Some(("VK3XX", Direction::Inbound)));
    assert_eq!(next_hop(&arngll(ipv4, "N7LEM", None)), Next::Group(ipv4));
    let to_all = arngll(HamAddr::BROADCAST, "N7LEM", None);
    assert_eq!(next_hop(&to_all), Next::Group(HamAddr::BROADCAST));
    assert_eq!(next_hop(&to_relay), Next::Station(arngll_station("VK3XX")));
}

#[test]
fn an_acknowledgment_is_for_the_sender_of_the_frame_it_answers() {
    assert_eq!(next_hop(&ack("KZ2X", 0x8515)), Next::SenderOf(0x8515));
}

#[test]
fn an_ax25_frame_has_been_handled_by_its_source_and_the_digipeaters_that_repeated_it() {
    let frame = ui("KZ2X", "N7LEM-1", &THROUGH_DIGIPEATERS);
    assert_eq!(handled_by(&frame), [ax25("N7LEM-1"), ax25("VK2DOT")]);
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
fn an_ax25_frame_was_sent_by_the_last_digipeater_that_repeated_it_or_else_by_its_source() {
    let sent_through = |via| sent_by(&ui("KZ2X", "N7LEM", via));
    assert_eq!(sent_through(&[]), Some(ax25("N7LEM")));
    assert_eq!(sent_through(&[("VK2DOT", false)]), Some(ax25("N7LEM")));
    assert_eq!(sent_through(&THROUGH_DIGIPEATERS), Some(ax25("VK2DOT")));
    let twice = [("VK2DOT", true), ("W1AW-1", true), ("KW1U", false)];
    assert_eq!(sent_through(&twice), Some(ax25("W1AW-1")));
}

#[test]
fn an_n_n_alias_marked_as_repeated_is_not_the_station_that_sent_the_frame() {
    let sent_through = |via| sent_by(&ui("APRS", "N7LEM", via));
    assert_eq!(sent_through(&[("WIDE1", true), ("WIDE2-1", false)]), None);
    assert_eq!(sent_through(&[("VK2DOT", true), ("WIDE2", true)]), Some(ax25("VK2DOT")));
}

#[test]
fn an_arngll_frame_was_sent_by_its_relay_once_the_relay_has_sent_it_and_by_its_source_before() {
    let through = |direction| arngll(ham("KZ2X"), "N7LEM/1", Some(("VK3XX", direction)));
    assert_eq!(sent_by(&arngll(ham("KZ2X"), "N7LEM/1", None)), Some(arngll_station("N7LEM/1")));
    assert_eq!(sent_by(&through(Direction::Inbound)), Some(arngll_station("N7LEM/1")));
    assert_eq!(sent_by(&through(Direction::Outbound)), Some(arngll_station("VK3XX")));
}

#[test]
fn an_acknowledgment_was_sent_by_the_station_that_acknowledges() {
    assert_eq!(sent_by(&ack("N7LEM/1", 0x1234)), Some(arngll_station("N7LEM/1")));
}

// SPDX-License-Identifier: ISC

use urf::arngll::testing::ham;
use urf::arngll::{Address, Group, HamAddr};
use urf::station::testing::id;

use super::*;
use crate::arngll::Direction;
use crate::ax25::{Lesson, Opening};
use crate::tests::frames::{ack, arngll, asking, ui};

const SECOND: Duration = Duration::from_secs(1);
const MINUTE: Duration = Duration::from_secs(60);
const HOUR: Duration = Duration::from_secs(60 * 60);
const ACKNOWLEDGED_WITHIN: Duration = Duration::from_secs(18);

const VHF: &str = "vhf";
const UHF: &str = "uhf";
const SHF: &str = "shf";

fn lan() -> Ports<&'static str> {
    lan_remembering_links_for(HOUR)
}

fn lan_remembering_links_for(remembered_for: Duration) -> Ports<&'static str> {
    Ports::joining(vec![VHF, UHF, SHF], ACKNOWLEDGED_WITHIN, remembered_for)
}

fn hear(
    ports: &mut Ports<&'static str>,
    from: &'static str,
    raw: &[u8],
    now: Instant,
) -> Onward<&'static str> {
    let frame = crate::classify(raw).unwrap();
    ports.learn(&frame, from, now);
    ports.onward(&frame, raw, from, now)
}

fn n7lem_to(dst: &str) -> Vec<u8> {
    arngll(ham(dst), "N7LEM", None)
}

fn cq_from(src: &str) -> Vec<u8> {
    arngll(HamAddr::BROADCAST, src, None)
}

#[test]
fn a_frame_for_every_station_goes_to_every_other_port() {
    let now = Instant::now();
    assert_eq!(hear(&mut lan(), VHF, &cq_from("N7LEM"), now), Onward::Each(vec![UHF, SHF]));
    assert_eq!(hear(&mut lan(), UHF, &cq_from("N7LEM"), now), Onward::Each(vec![VHF, SHF]));
}

#[test]
fn a_frame_for_a_multicast_group_goes_to_every_other_port() {
    let group = HamAddr::from(Group::Ipv4([1, 0, 0]));
    let raw = arngll(group, "N7LEM", None);
    assert_eq!(hear(&mut lan(), VHF, &raw, Instant::now()), Onward::Each(vec![UHF, SHF]));
}

#[test]
fn a_frame_for_a_station_that_was_heard_goes_to_the_port_it_was_heard_on() {
    let now = Instant::now();
    let mut lan = lan();
    hear(&mut lan, UHF, &cq_from("KZ2X"), now);
    assert_eq!(hear(&mut lan, VHF, &n7lem_to("KZ2X"), now), Onward::Port(UHF));
}

#[test]
fn a_frame_for_a_station_on_the_port_it_arrived_on_goes_nowhere() {
    let now = Instant::now();
    let mut lan = lan();
    hear(&mut lan, VHF, &cq_from("KZ2X"), now);
    assert_eq!(hear(&mut lan, VHF, &n7lem_to("KZ2X"), now), Onward::Nowhere);
}

#[test]
fn a_frame_for_a_station_that_was_not_heard_goes_to_every_other_port() {
    let raw = n7lem_to("KZ2X");
    assert_eq!(hear(&mut lan(), VHF, &raw, Instant::now()), Onward::Each(vec![UHF, SHF]));
}

#[test]
fn a_station_is_at_the_port_it_was_last_heard_on() {
    let now = Instant::now();
    let mut lan = lan();
    hear(&mut lan, UHF, &cq_from("KZ2X"), now);
    hear(&mut lan, SHF, &cq_from("KZ2X"), now + SECOND);
    assert_eq!(hear(&mut lan, VHF, &n7lem_to("KZ2X"), now + SECOND), Onward::Port(SHF));
}

#[test]
fn a_station_is_forgotten_after_an_hour_of_silence() {
    let start = Instant::now();
    let mut lan = lan();
    hear(&mut lan, UHF, &cq_from("KZ2X"), start);
    let before = start + HOUR - SECOND;
    assert_eq!(hear(&mut lan, VHF, &n7lem_to("KZ2X"), before), Onward::Port(UHF));
    let after = start + HOUR;
    assert_eq!(hear(&mut lan, VHF, &n7lem_to("KZ2X"), after), Onward::Each(vec![UHF, SHF]));
}

fn hear_others(lan: &mut Ports<&'static str>, others: u32, now: Instant) {
    for n in 0..others {
        let letter = |place: u32| char::from(b'A' + u8::try_from(n / place % 26).unwrap());
        let station = format!("W1{}{}{}", letter(676), letter(26), letter(1));
        hear(lan, SHF, &cq_from(&station), now);
    }
}

fn onward_to_kz2x_after_hearing_it_and_then(others: u32) -> Onward<&'static str> {
    let start = Instant::now();
    let mut lan = lan();
    hear(&mut lan, UHF, &cq_from("KZ2X"), start);
    hear_others(&mut lan, others, start + SECOND);
    hear(&mut lan, VHF, &n7lem_to("KZ2X"), start + 2 * SECOND)
}

#[test]
fn the_station_heard_longest_ago_makes_room_when_1024_are_remembered() {
    assert_eq!(onward_to_kz2x_after_hearing_it_and_then(1022), Onward::Port(UHF));
    assert_eq!(onward_to_kz2x_after_hearing_it_and_then(1023), Onward::Each(vec![UHF, SHF]));
}

#[test]
fn a_frame_on_its_way_to_a_relay_goes_toward_the_relay_whatever_its_destination() {
    let now = Instant::now();
    let mut lan = lan();
    hear(&mut lan, UHF, &cq_from("VK3XX"), now);
    hear(&mut lan, SHF, &cq_from("KZ2X"), now);
    let relay = Some(("VK3XX", Direction::Inbound));
    for dst in [ham("KZ2X"), HamAddr::BROADCAST] {
        let raw = arngll(dst, "N7LEM", relay);
        assert_eq!(hear(&mut lan, VHF, &raw, now), Onward::Port(UHF));
    }
}

#[test]
fn a_relays_copy_teaches_where_the_relay_is_and_not_where_the_source_is() {
    let now = Instant::now();
    let mut lan = lan();
    hear(&mut lan, VHF, &cq_from("N7LEM"), now);
    let copy = arngll(ham("KZ2X"), "N7LEM", Some(("VK3XX", Direction::Outbound)));
    hear(&mut lan, UHF, &copy, now);
    let to_source = arngll(ham("N7LEM"), "W1AW", None);
    assert_eq!(hear(&mut lan, SHF, &to_source, now), Onward::Port(VHF));
    let to_relay = arngll(ham("VK3XX"), "W1AW", None);
    assert_eq!(hear(&mut lan, SHF, &to_relay, now), Onward::Port(UHF));
}

#[test]
fn an_acknowledgment_teaches_where_the_station_that_acknowledges_is() {
    let now = Instant::now();
    let mut lan = lan();
    assert_eq!(hear(&mut lan, UHF, &ack("KZ2X", 0x1234), now), Onward::Nowhere);
    assert_eq!(hear(&mut lan, VHF, &n7lem_to("KZ2X"), now), Onward::Port(UHF));
}

#[test]
fn an_acknowledgment_goes_once_to_the_port_its_frame_arrived_on() {
    let now = Instant::now();
    let mut lan = lan();
    let raw = asking(ham("KZ2X"), "N7LEM", None);
    assert_eq!(hear(&mut lan, VHF, &raw, now), Onward::Each(vec![UHF, SHF]));
    assert_eq!(hear(&mut lan, UHF, &ack("KZ2X", 0x8515), now), Onward::Port(VHF));
    assert_eq!(hear(&mut lan, UHF, &ack("KZ2X", 0x8515), now), Onward::Nowhere);
}

#[test]
fn an_acknowledgment_of_a_frame_that_was_not_sent_on_goes_nowhere() {
    let now = Instant::now();
    let mut lan = lan();
    hear(&mut lan, VHF, &cq_from("KZ2X"), now);
    let raw = asking(ham("KZ2X"), "N7LEM", None);
    assert_eq!(hear(&mut lan, VHF, &raw, now), Onward::Nowhere);
    assert_eq!(hear(&mut lan, UHF, &ack("KZ2X", 0x8515), now), Onward::Nowhere);
}

#[test]
fn an_acknowledgment_heard_on_the_port_its_frame_arrived_on_goes_nowhere_and_uses_the_entry_up() {
    let now = Instant::now();
    let mut lan = lan();
    hear(&mut lan, VHF, &asking(ham("KZ2X"), "N7LEM", None), now);
    assert_eq!(hear(&mut lan, VHF, &ack("KZ2X", 0x8515), now), Onward::Nowhere);
    assert_eq!(hear(&mut lan, UHF, &ack("KZ2X", 0x8515), now), Onward::Nowhere);
}

#[test]
fn an_acknowledgment_is_not_expected_longer_than_packetd_waits_for_one() {
    let start = Instant::now();
    let raw = asking(ham("KZ2X"), "N7LEM", None);
    for (after, onward) in
        [(ACKNOWLEDGED_WITHIN - SECOND, Onward::Port(VHF)), (ACKNOWLEDGED_WITHIN, Onward::Nowhere)]
    {
        let mut lan = lan();
        hear(&mut lan, VHF, &raw, start);
        assert_eq!(hear(&mut lan, UHF, &ack("KZ2X", 0x8515), start + after), onward);
    }
}

#[test]
fn a_relays_copy_leaves_the_acknowledgment_going_to_the_port_the_frame_first_arrived_on() {
    let now = Instant::now();
    let mut lan = lan();
    let through = |direction| asking(ham("KZ2X"), "N7LEM", Some(("VK3XX", direction)));
    let everywhere_but_vhf = Onward::Each(vec![UHF, SHF]);
    assert_eq!(hear(&mut lan, VHF, &through(Direction::Inbound), now), everywhere_but_vhf);
    let copy = through(Direction::Outbound);
    assert_eq!(hear(&mut lan, UHF, &copy, now), Onward::Each(vec![VHF, SHF]));
    assert_eq!(hear(&mut lan, UHF, &ack("KZ2X", 0xa7e2), now), Onward::Port(VHF));
}

#[test]
fn an_ax25_frame_goes_to_the_port_its_next_station_was_heard_on() {
    let now = Instant::now();
    let mut lan = lan();
    hear(&mut lan, UHF, &ui("QST", "KZ2X", &[]), now);
    hear(&mut lan, SHF, &ui("QST", "VK3XX", &[]), now);
    assert_eq!(hear(&mut lan, VHF, &ui("KZ2X", "N7LEM", &[]), now), Onward::Port(UHF));
    let through = ui("KZ2X", "N7LEM", &[("VK3XX", false)]);
    assert_eq!(hear(&mut lan, VHF, &through, now), Onward::Port(SHF));
    assert_eq!(hear(&mut lan, UHF, &ui("KZ2X", "N7LEM", &[]), now), Onward::Nowhere);
}

#[test]
fn an_ax25_frame_for_an_address_no_station_sends_from_goes_to_every_other_port() {
    let raw = ui("NODES", "N7LEM", &[]);
    assert_eq!(hear(&mut lan(), VHF, &raw, Instant::now()), Onward::Each(vec![UHF, SHF]));
}

#[test]
fn a_frame_a_digipeater_repeated_teaches_where_the_digipeater_is_and_not_where_the_source_is() {
    let now = Instant::now();
    let mut lan = lan();
    hear(&mut lan, VHF, &ui("QST", "N7LEM", &[]), now);
    let repeated = ui("QST", "N7LEM", &[("K1MAL", true), ("VK3XX", true), ("W1AW", false)]);
    hear(&mut lan, UHF, &repeated, now);
    assert_eq!(hear(&mut lan, SHF, &ui("N7LEM", "KZ2X", &[]), now), Onward::Port(VHF));
    assert_eq!(hear(&mut lan, SHF, &ui("VK3XX", "KZ2X", &[]), now), Onward::Port(UHF));
    let to_the_first = hear(&mut lan, SHF, &ui("K1MAL", "KZ2X", &[]), now);
    assert_eq!(to_the_first, Onward::Each(vec![VHF, UHF]));
}

#[test]
fn an_address_is_one_station_in_ax25_and_another_in_arngll() {
    let now = Instant::now();
    let mut lan = lan();
    hear(&mut lan, UHF, &ui("QST", "KZ2X", &[]), now);
    assert_eq!(hear(&mut lan, VHF, &n7lem_to("KZ2X"), now), Onward::Each(vec![UHF, SHF]));
}

#[test]
fn a_repeated_frame_leaves_by_the_port_its_next_station_was_heard_on_or_by_every_port() {
    let now = Instant::now();
    let mut lan = lan();
    hear(&mut lan, UHF, &ui("QST", "KZ2X", &[]), now);
    let kz2x = Hop::Ax25(id("KZ2X"));
    assert_eq!(lan.leaves_by(kz2x, VHF, now), Onward::Port(UHF));
    assert_eq!(lan.leaves_by(Hop::Ax25(id("W1AW")), VHF, now), Onward::Each(vec![VHF, UHF, SHF]));
    assert_eq!(lan.leaves_by(kz2x, VHF, now + HOUR), Onward::Each(vec![VHF, UHF, SHF]));
}

fn lan_with_kz2x_bound_to_uhf() -> Ports<&'static str> {
    let address = Address::parse("KZ2X").unwrap();
    lan().binding([(Hop::Ax25(id("KZ2X")), UHF), (Hop::Arngll(address), UHF)])
}

#[test]
fn a_frame_for_a_bound_station_leaves_by_its_port_alone_though_it_was_never_heard() {
    let now = Instant::now();
    let mut lan = lan_with_kz2x_bound_to_uhf();
    assert_eq!(hear(&mut lan, VHF, &n7lem_to("KZ2X"), now), Onward::Port(UHF));
    assert_eq!(hear(&mut lan, VHF, &ui("KZ2X", "N7LEM", &[]), now), Onward::Port(UHF));
    assert_eq!(lan.leaves_by(Hop::Ax25(id("KZ2X")), VHF, now), Onward::Port(UHF));
    assert_eq!(hear(&mut lan, UHF, &n7lem_to("KZ2X"), now), Onward::Nowhere);
    assert_eq!(hear(&mut lan, VHF, &n7lem_to("W1AW"), now), Onward::Each(vec![UHF, SHF]));
}

#[test]
fn a_frame_from_a_bound_station_heard_on_another_port_does_not_move_it() {
    let now = Instant::now();
    let mut lan = lan_with_kz2x_bound_to_uhf();
    hear(&mut lan, SHF, &cq_from("KZ2X"), now);
    hear(&mut lan, SHF, &ui("QST", "KZ2X", &[]), now);
    assert_eq!(hear(&mut lan, VHF, &n7lem_to("KZ2X"), now), Onward::Port(UHF));
    assert_eq!(hear(&mut lan, VHF, &ui("KZ2X", "N7LEM", &[]), now), Onward::Port(UHF));
}

#[test]
fn a_bound_station_is_not_forgotten_after_an_hour_of_silence() {
    let start = Instant::now();
    let mut lan = lan_with_kz2x_bound_to_uhf();
    hear(&mut lan, UHF, &cq_from("KZ2X"), start);
    assert_eq!(hear(&mut lan, VHF, &n7lem_to("KZ2X"), start + 2 * HOUR), Onward::Port(UHF));
}

#[test]
fn a_bound_station_is_not_one_of_the_1024_remembered() {
    let start = Instant::now();
    let mut lan = lan_with_kz2x_bound_to_uhf();
    hear(&mut lan, UHF, &cq_from("K1MAL"), start);
    hear(&mut lan, UHF, &cq_from("KZ2X"), start);
    hear_others(&mut lan, 1022, start + SECOND);
    let later = start + 2 * SECOND;
    assert_eq!(hear(&mut lan, VHF, &n7lem_to("K1MAL"), later), Onward::Port(UHF));
    assert_eq!(hear(&mut lan, VHF, &n7lem_to("KZ2X"), later), Onward::Port(UHF));
}

#[test]
fn a_frame_for_a_station_bound_to_a_port_that_takes_no_part_goes_nowhere() {
    let now = Instant::now();
    let mut lan = lan_with_kz2x_bound_to_uhf();
    lan.set_taking_part(vec![VHF, SHF]);
    assert_eq!(hear(&mut lan, VHF, &n7lem_to("KZ2X"), now), Onward::Nowhere);
    assert_eq!(lan.leaves_by(Hop::Ax25(id("KZ2X")), VHF, now), Onward::Nowhere);
}

#[test]
fn a_frame_goes_only_to_the_ports_that_take_part() {
    let now = Instant::now();
    let mut lan = lan();
    hear(&mut lan, UHF, &cq_from("KZ2X"), now);
    lan.set_taking_part(vec![VHF, SHF]);
    assert_eq!(hear(&mut lan, VHF, &cq_from("N7LEM"), now), Onward::Each(vec![SHF]));
    assert_eq!(hear(&mut lan, VHF, &n7lem_to("KZ2X"), now), Onward::Nowhere);
    assert_eq!(hear(&mut lan, VHF, &n7lem_to("K1MAL"), now), Onward::Each(vec![SHF]));
}

#[test]
fn a_frame_heard_on_a_port_that_does_not_take_part_goes_nowhere_and_teaches() {
    let now = Instant::now();
    let mut lan = lan();
    lan.set_taking_part(vec![VHF, SHF]);
    assert_eq!(hear(&mut lan, UHF, &cq_from("KZ2X"), now), Onward::Nowhere);
    lan.set_taking_part(vec![VHF, UHF, SHF]);
    assert_eq!(hear(&mut lan, VHF, &n7lem_to("KZ2X"), now), Onward::Port(UHF));
}

#[test]
fn a_frame_for_every_station_goes_nowhere_when_no_other_port_takes_part() {
    let mut lan = lan();
    lan.set_taking_part(vec![VHF]);
    assert_eq!(hear(&mut lan, VHF, &cq_from("N7LEM"), Instant::now()), Onward::Nowhere);
}

#[test]
fn an_acknowledgment_is_awaited_only_for_a_frame_that_was_sent_on() {
    let now = Instant::now();
    let mut lan = lan();
    let raw = asking(ham("KZ2X"), "N7LEM", None);
    lan.set_taking_part(vec![VHF]);
    assert_eq!(hear(&mut lan, VHF, &raw, now), Onward::Nowhere);
    lan.set_taking_part(vec![VHF, UHF, SHF]);
    assert_eq!(hear(&mut lan, UHF, &ack("KZ2X", 0x8515), now), Onward::Nowhere);
}

#[test]
fn an_acknowledgment_does_not_go_to_a_port_that_no_longer_takes_part() {
    let now = Instant::now();
    let mut lan = lan();
    let raw = asking(ham("KZ2X"), "N7LEM", None);
    assert_eq!(hear(&mut lan, VHF, &raw, now), Onward::Each(vec![UHF, SHF]));
    lan.set_taking_part(vec![UHF, SHF]);
    assert_eq!(hear(&mut lan, UHF, &ack("KZ2X", 0x8515), now), Onward::Nowhere);
}

#[test]
fn a_repeated_frame_leaves_by_no_port_unless_the_port_it_arrived_on_takes_part() {
    let now = Instant::now();
    let mut lan = lan();
    let w1aw = Hop::Ax25(id("W1AW"));
    lan.set_taking_part(vec![UHF, SHF]);
    assert_eq!(lan.leaves_by(w1aw, VHF, now), Onward::Nowhere);
    assert_eq!(lan.leaves_by(w1aw, UHF, now), Onward::Each(vec![UHF, SHF]));
}

#[test]
fn a_station_is_forgotten_after_the_silence_that_was_set_last() {
    let now = Instant::now();
    let mut lan = lan();
    hear(&mut lan, UHF, &cq_from("KZ2X"), now);
    lan.forget_stations_after(5 * MINUTE);
    let just_before = now + 5 * MINUTE - SECOND;
    assert_eq!(hear(&mut lan, VHF, &n7lem_to("KZ2X"), just_before), Onward::Port(UHF));
    let after = now + 5 * MINUTE;
    assert_eq!(hear(&mut lan, VHF, &n7lem_to("KZ2X"), after), Onward::Each(vec![UHF, SHF]));
}

fn hear_kz2x(lan: &mut Ports<&'static str>, now: Instant) {
    hear(lan, UHF, &ui("QST", "KZ2X", &[]), now);
}

fn lan_where_kz2x_negotiated(opening: Opening, now: Instant) -> Ports<&'static str> {
    let mut lan = lan();
    hear_kz2x(&mut lan, now);
    lan.remember(id("KZ2X"), Lesson::Negotiated(opening), now);
    lan
}

#[test]
fn nothing_is_remembered_of_a_station_whose_links_taught_nothing() {
    let now = Instant::now();
    let mut lan = lan();
    hear_kz2x(&mut lan, now);
    assert_eq!(lan.remembered(id("KZ2X"), now), None);
}

#[test]
fn what_a_link_negotiated_is_remembered_for_an_hour_however_often_the_station_is_heard() {
    let start = Instant::now();
    let mut lan = lan_where_kz2x_negotiated(Opening::V20Plus, start);
    hear_kz2x(&mut lan, start + 30 * MINUTE);
    hear_kz2x(&mut lan, start + 59 * MINUTE);
    let before = start + HOUR - SECOND;
    assert_eq!(lan.remembered(id("KZ2X"), before), Some(Opening::V20Plus));
    assert_eq!(lan.remembered(id("KZ2X"), start + HOUR), None);
}

#[test]
fn what_a_link_negotiated_is_remembered_for_as_long_as_was_set_and_its_station_longer() {
    let start = Instant::now();
    let mut lan = lan_remembering_links_for(10 * MINUTE);
    hear_kz2x(&mut lan, start);
    lan.remember(id("KZ2X"), Lesson::Negotiated(Opening::V20Plus), start);
    assert_eq!(lan.remembered(id("KZ2X"), start + 9 * MINUTE), Some(Opening::V20Plus));
    let after = start + 10 * MINUTE;
    assert_eq!(lan.remembered(id("KZ2X"), after), None);
    assert_eq!(lan.leaves_by(Hop::Ax25(id("KZ2X")), VHF, after), Onward::Port(UHF));
}

#[test]
fn opening_by_what_is_remembered_does_not_start_its_hour_again() {
    let start = Instant::now();
    let mut lan = lan_where_kz2x_negotiated(Opening::V20, start);
    hear_kz2x(&mut lan, start + 59 * MINUTE);
    assert_eq!(lan.remembered(id("KZ2X"), start + 59 * MINUTE), Some(Opening::V20));
    assert_eq!(lan.remembered(id("KZ2X"), start + HOUR), None);
}

#[test]
fn a_correction_replaces_what_is_remembered_and_keeps_its_hour() {
    let start = Instant::now();
    let mut lan = lan_where_kz2x_negotiated(Opening::V22Minus, start);
    let later = start + 50 * MINUTE;
    hear_kz2x(&mut lan, later);
    lan.remember(id("KZ2X"), Lesson::Corrected(Opening::V20Plus), later);
    let before = start + HOUR - SECOND;
    assert_eq!(lan.remembered(id("KZ2X"), before), Some(Opening::V20Plus));
    assert_eq!(lan.remembered(id("KZ2X"), start + HOUR), None);
}

#[test]
fn a_correction_of_what_has_run_out_is_not_remembered() {
    let start = Instant::now();
    let mut lan = lan_where_kz2x_negotiated(Opening::V22Minus, start);
    let after = start + HOUR;
    hear_kz2x(&mut lan, after);
    lan.remember(id("KZ2X"), Lesson::Corrected(Opening::V20Plus), after);
    assert_eq!(lan.remembered(id("KZ2X"), after), None);
}

#[test]
fn a_link_that_negotiates_afresh_starts_the_hour_again() {
    let start = Instant::now();
    let mut lan = lan_where_kz2x_negotiated(Opening::V20, start);
    let again = start + HOUR;
    hear_kz2x(&mut lan, again);
    lan.remember(id("KZ2X"), Lesson::Negotiated(Opening::V22), again);
    let before = again + HOUR - SECOND;
    hear_kz2x(&mut lan, before);
    assert_eq!(lan.remembered(id("KZ2X"), before), Some(Opening::V22));
    assert_eq!(lan.remembered(id("KZ2X"), again + HOUR), None);
}

#[test]
fn what_a_call_teaches_is_remembered_for_an_hour() {
    let start = Instant::now();
    let mut lan = lan();
    hear_kz2x(&mut lan, start);
    lan.remember(id("KZ2X"), Lesson::Called(Opening::V22Minus), start);
    let before = start + HOUR - SECOND;
    hear_kz2x(&mut lan, before);
    assert_eq!(lan.remembered(id("KZ2X"), before), Some(Opening::V22Minus));
    assert_eq!(lan.remembered(id("KZ2X"), start + HOUR), None);
}

#[test]
fn what_a_call_teaches_neither_replaces_what_is_remembered_nor_starts_its_hour_again() {
    let start = Instant::now();
    let mut lan = lan_where_kz2x_negotiated(Opening::V20Plus, start);
    let later = start + 50 * MINUTE;
    hear_kz2x(&mut lan, later);
    lan.remember(id("KZ2X"), Lesson::Called(Opening::V22Minus), later);
    assert_eq!(lan.remembered(id("KZ2X"), later), Some(Opening::V20Plus));
    assert_eq!(lan.remembered(id("KZ2X"), start + HOUR), None);
}

#[test]
fn what_is_remembered_of_a_station_goes_when_the_station_falls_silent_before_the_hour_is_up() {
    let start = Instant::now();
    let mut lan = lan_where_kz2x_negotiated(Opening::V20Plus, start);
    lan.forget_stations_after(5 * MINUTE);
    let before = start + 5 * MINUTE - SECOND;
    assert_eq!(lan.remembered(id("KZ2X"), before), Some(Opening::V20Plus));
    assert_eq!(lan.remembered(id("KZ2X"), start + 5 * MINUTE), None);
}

#[test]
fn what_is_remembered_of_a_station_goes_when_the_station_makes_room_for_another() {
    let start = Instant::now();
    let mut lan = lan_where_kz2x_negotiated(Opening::V20Plus, start);
    hear_others(&mut lan, 1023, start + SECOND);
    assert_eq!(lan.remembered(id("KZ2X"), start + SECOND), Some(Opening::V20Plus));
    hear(&mut lan, SHF, &cq_from("VK2DOT"), start + 2 * SECOND);
    assert_eq!(lan.remembered(id("KZ2X"), start + 2 * SECOND), None);
}

#[test]
fn what_is_remembered_of_a_bound_station_goes_only_when_its_hour_is_up() {
    let start = Instant::now();
    let mut lan = lan_with_kz2x_bound_to_uhf();
    lan.forget_stations_after(5 * MINUTE);
    lan.remember(id("KZ2X"), Lesson::Negotiated(Opening::V20Plus), start);
    hear_others(&mut lan, 1025, start + SECOND);
    let before = start + HOUR - SECOND;
    assert_eq!(lan.remembered(id("KZ2X"), before), Some(Opening::V20Plus));
    assert_eq!(lan.remembered(id("KZ2X"), start + HOUR), None);
}

mod properties {
    use proptest::prelude::*;

    use super::*;

    const STATIONS: [&str; 4] = ["KZ2X", "N7LEM", "VK3XX", "W1AW"];

    #[derive(Debug, Clone)]
    struct Heard {
        raw: Vec<u8>,
        from: &'static str,
        silence: Duration,
    }

    fn station() -> impl Strategy<Value = &'static str> {
        prop::sample::select(STATIONS.to_vec())
    }

    fn relay() -> impl Strategy<Value = Option<(&'static str, Direction)>> {
        let direction = prop::sample::select(vec![Direction::Inbound, Direction::Outbound]);
        prop::option::of((station(), direction))
    }

    fn data() -> impl Strategy<Value = Vec<u8>> {
        let dst = prop_oneof![
            4 => station().prop_map(ham),
            1 => Just(HamAddr::BROADCAST),
        ];
        (dst, station(), relay(), any::<bool>()).prop_map(|(dst, src, relay, asks)| {
            if asks { asking(dst, src, relay) } else { arngll(dst, src, relay) }
        })
    }

    fn ax25() -> impl Strategy<Value = Vec<u8>> {
        let hops = prop::collection::vec(station(), 0..3);
        (station(), station(), hops, 0..3usize).prop_map(|(dst, src, hops, repeated)| {
            let hops: Vec<_> =
                hops.into_iter().enumerate().map(|(at, hop)| (hop, at < repeated)).collect();
            ui(dst, src, &hops)
        })
    }

    fn acknowledgment() -> impl Strategy<Value = Vec<u8>> {
        let answered = prop::sample::select(vec![0x8515, 0xa7e2]);
        (station(), answered).prop_map(|(from, acs)| ack(from, acs))
    }

    fn heard() -> impl Strategy<Value = Heard> {
        let raw = prop_oneof![3 => data(), 3 => ax25(), 1 => acknowledgment()];
        let from = prop::sample::select(vec![VHF, UHF, SHF]);
        let silence = prop_oneof![0u64..30, 3590u64..3610].prop_map(Duration::from_secs);
        (raw, from, silence).prop_map(|(raw, from, silence)| Heard { raw, from, silence })
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn no_frame_goes_back_to_the_port_it_arrived_on(
            frames in prop::collection::vec(heard(), 0..20),
        ) {
            let mut lan = lan();
            let mut now = Instant::now();
            for Heard { raw, from, silence } in frames {
                now += silence;
                match hear(&mut lan, from, &raw, now) {
                    Onward::Nowhere => {}
                    Onward::Port(port) => prop_assert_ne!(port, from),
                    Onward::Each(ports) => {
                        prop_assert_eq!(ports.len(), 2);
                        prop_assert!(!ports.contains(&from));
                    }
                }
            }
        }
    }
}

// SPDX-License-Identifier: ISC

use std::time::{Duration, Instant};

use protocol::arngll::Direction;
use protocol::hops::Hop;
use urf::arngll::testing::ham;
use urf::arngll::{Address, HamAddr};
use urf::station;

use super::{NotSent, Routes, Station, names_of, pattern};
use crate::broadcast_line::Broadcast;
use crate::testing::{DISC, I, SABM, SABME, ack, arngll, asking, frame, ui};

const SECOND: Duration = Duration::from_secs(1);
const MINUTE: Duration = Duration::from_secs(60);

const KW1U: &str = "192.0.2.1:10093";
const KW1U_7: &str = "192.0.2.2:10093";
const HB1BBS: &str = "192.0.2.3:93";
const UNNAMED: &str = "192.0.2.4:10093";

fn routes(named: &[(&str, &'static str)]) -> Routes<&'static str> {
    let named = named.iter().map(|&(station, address)| (station.parse().unwrap(), address));
    let names = ["nodes", "qst-0"].map(|name| pattern(name).unwrap()).to_vec();
    Routes::new(named, Broadcast { names, arngll: true })
}

fn inet() -> Routes<&'static str> {
    routes(&[("kw1u", KW1U), ("kw1u-7", KW1U_7), ("hb1bbs", HB1BBS), ("*", UNNAMED)])
}

type SentTo = Result<Vec<&'static str>, NotSent>;

fn nowhere(station: &str) -> SentTo {
    Err(NotSent::Unknown(Hop::Ax25(station.parse().unwrap())))
}

fn to(routes: &mut Routes<&'static str>, dst: &str) -> SentTo {
    to_at(routes, dst, Instant::now())
}

fn to_at(routes: &mut Routes<&'static str>, dst: &str, now: Instant) -> SentTo {
    routes.addresses_for(&ui(dst, "KZ2X", &[]), now)
}

const EVERY: [&str; 4] = [KW1U, KW1U_7, HB1BBS, UNNAMED];

#[test]
fn the_frames_of_these_tests_are_ax25() {
    assert_eq!(
        ui("KW1U-7", "KZ2X", &[("N7LEM", true)]),
        b"\x96\xae\x62\xaa\x40\x40\xee\
          \x96\xb4\x64\xb0\x40\x40\x60\
          \x9c\x6e\x98\x8a\x9a\x40\xe1\
          \x03\xf0hi"
    );
}

#[test]
fn a_route_named_with_an_address_is_for_that_address_and_a_callsign_for_every_other_ssid() {
    let mut routes = inet();
    assert_eq!(to(&mut routes, "KW1U-7"), Ok(vec![KW1U_7]));
    assert_eq!(to(&mut routes, "KW1U"), Ok(vec![KW1U]));
    assert_eq!(to(&mut routes, "KW1U-3"), Ok(vec![KW1U]));
    assert_eq!(to(&mut routes, "KW1U-15"), Ok(vec![KW1U]));
}

#[test]
fn the_order_of_the_routes_does_not_matter() {
    let mut routes = routes(&[("kw1u-7", KW1U_7), ("kw1u", KW1U)]);
    assert_eq!(to(&mut routes, "KW1U-7"), Ok(vec![KW1U_7]));
    assert_eq!(to(&mut routes, "KW1U-3"), Ok(vec![KW1U]));
}

#[test]
fn ssid_0_can_have_a_route_of_its_own() {
    let mut routes = routes(&[("kw1u", KW1U), ("kw1u-0", HB1BBS)]);
    assert_eq!(to(&mut routes, "KW1U"), Ok(vec![HB1BBS]));
    assert_eq!(to(&mut routes, "KW1U-1"), Ok(vec![KW1U]));
}

#[test]
fn a_frame_goes_to_the_first_digipeater_that_has_not_repeated_it() {
    let mut routes = inet();
    let mut next = |via| routes.addresses_for(&ui("N7LEM", "KZ2X", via), Instant::now());
    assert_eq!(next(&[("KW1U-7", false), ("HB1BBS", false)]), Ok(vec![KW1U_7]));
    assert_eq!(next(&[("KW1U-7", true), ("HB1BBS", false)]), Ok(vec![HB1BBS]));
}

#[test]
fn a_frame_that_every_digipeater_has_repeated_goes_to_its_destination() {
    let frame = ui("HB1BBS", "KZ2X", &[("KW1U-7", true), ("KW1U", true)]);
    assert_eq!(inet().addresses_for(&frame, Instant::now()), Ok(vec![HB1BBS]));
}

#[test]
fn a_ui_frame_for_a_name_on_the_broadcast_line_goes_to_every_address() {
    let mut routes = inet();
    assert_eq!(to(&mut routes, "NODES"), Ok(EVERY.to_vec()));
    assert_eq!(to(&mut routes, "QST"), Ok(EVERY.to_vec()));
}

#[test]
fn a_broadcast_goes_to_every_address_though_a_frame_came_from_its_name() {
    let mut routes = inet();
    routes.heard(&ui("KZ2X", "NODES", &[]), UNNAMED, Instant::now());
    assert_eq!(to(&mut routes, "NODES"), Ok(EVERY.to_vec()));
}

#[test]
fn a_broadcast_goes_to_every_address_though_a_route_has_its_name() {
    let mut routes = routes(&[("nodes", KW1U), ("kw1u-7", KW1U_7)]);
    assert_eq!(to(&mut routes, "NODES"), Ok(vec![KW1U, KW1U_7]));
}

#[test]
fn a_callsign_on_the_broadcast_line_is_every_ssid_and_an_address_is_that_one() {
    let mut routes = inet();
    assert_eq!(to(&mut routes, "NODES-7"), Ok(EVERY.to_vec()));
    assert_eq!(to(&mut routes, "QST-7"), nowhere("QST-7"));
}

#[test]
fn a_ui_frame_for_a_name_that_is_not_on_the_broadcast_line_is_not_sent() {
    let mut routes = inet();
    assert_eq!(to(&mut routes, "BEACON"), nowhere("BEACON"));
    assert_eq!(to(&mut routes, "N7LEM"), nowhere("N7LEM"));
}

#[test]
fn a_channel_with_no_broadcast_line_sends_nothing_to_every_address() {
    let mut routes = Routes::new([("kw1u".parse().unwrap(), KW1U)], Broadcast::default());
    assert_eq!(to(&mut routes, "NODES"), nowhere("NODES"));
}

fn connected_mode(dst: &str, rest: &[u8]) -> SentTo {
    inet().addresses_for(&frame(dst, "KZ2X-15", &[], rest), Instant::now())
}

#[test]
fn a_sabm_for_a_station_neither_named_nor_heard_is_not_sent() {
    assert_eq!(connected_mode("1RNHUB", SABM), nowhere("1RNHUB"));
}

#[test]
fn a_sabme_for_a_station_neither_named_nor_heard_is_not_sent() {
    assert_eq!(connected_mode("1RNHUB", SABME), nowhere("1RNHUB"));
}

#[test]
fn an_i_frame_for_a_station_neither_named_nor_heard_is_not_sent() {
    assert_eq!(connected_mode("1RNHUB", I), nowhere("1RNHUB"));
}

#[test]
fn a_disc_for_a_station_neither_named_nor_heard_is_not_sent() {
    assert_eq!(connected_mode("1RNHUB", DISC), nowhere("1RNHUB"));
}

#[test]
fn a_sabme_for_a_name_on_the_broadcast_line_is_not_sent() {
    assert_eq!(connected_mode("NODES", SABME), nowhere("NODES"));
}

#[test]
fn a_sabme_for_a_named_station_goes_to_its_route() {
    assert_eq!(connected_mode("KW1U-7", SABME), Ok(vec![KW1U_7]));
}

#[test]
fn a_sabme_for_a_learned_station_goes_where_it_was_heard() {
    let mut routes = inet();
    routes.heard(&ui("KZ2X", "N7LEM", &[]), HB1BBS, Instant::now());
    let sabme = frame("N7LEM", "KZ2X-15", &[], SABME);
    assert_eq!(routes.addresses_for(&sabme, Instant::now()), Ok(vec![HB1BBS]));
}

#[test]
fn a_broadcast_through_a_digipeater_that_has_not_repeated_it_is_for_the_digipeater() {
    let mut routes = inet();
    let mut next = |via| routes.addresses_for(&ui("NODES", "KZ2X", via), Instant::now());
    assert_eq!(next(&[("KW1U-7", false)]), Ok(vec![KW1U_7]));
    assert_eq!(next(&[("N7LEM", false)]), nowhere("N7LEM"));
    assert_eq!(next(&[("N7LEM", true)]), Ok(EVERY.to_vec()));
}

#[test]
fn a_frame_that_is_not_sent_says_which_station_is_not_known() {
    let refused = connected_mode("1RNHUB-3", SABME).unwrap_err();
    assert_eq!(refused.to_string(), "no route names 1RNHUB-3 and it has not been heard");
}

#[test]
fn an_address_that_several_routes_have_is_sent_one_copy() {
    let mut routes = routes(&[("kw1u", KW1U), ("hb1bbs", HB1BBS), ("n7lem", KW1U)]);
    assert_eq!(to(&mut routes, "NODES"), Ok(vec![KW1U, HB1BBS]));
    assert_eq!(to(&mut routes, "N7LEM"), Ok(vec![KW1U]));
}

#[test]
fn a_source_is_learned_at_the_address_its_frame_came_from() {
    let mut routes = inet();
    routes.heard(&ui("KZ2X", "N7LEM-1", &[]), UNNAMED, Instant::now());
    assert_eq!(to(&mut routes, "N7LEM-1"), Ok(vec![UNNAMED]));
    assert_eq!(to(&mut routes, "N7LEM"), nowhere("N7LEM"), "another SSID has not been heard");
}

#[test]
fn a_digipeater_is_learned_when_it_has_repeated_the_frame_and_not_before() {
    let mut routes = inet();
    let via = [("VK2DOT", true), ("W1AW", false)];
    routes.heard(&ui("KZ2X", "N7LEM", &via), HB1BBS, Instant::now());
    assert_eq!(to(&mut routes, "N7LEM"), Ok(vec![HB1BBS]));
    assert_eq!(to(&mut routes, "VK2DOT"), Ok(vec![HB1BBS]));
    assert_eq!(to(&mut routes, "W1AW"), nowhere("W1AW"));
    assert_eq!(to(&mut routes, "KZ2X"), nowhere("KZ2X"), "a destination has not been heard");
}

#[test]
fn a_learned_station_moves_when_it_is_heard_from_another_address() {
    let mut routes = inet();
    routes.heard(&ui("KZ2X", "N7LEM", &[]), UNNAMED, Instant::now());
    routes.heard(&ui("KZ2X", "N7LEM", &[]), HB1BBS, Instant::now());
    assert_eq!(to(&mut routes, "N7LEM"), Ok(vec![HB1BBS]));
}

#[test]
fn a_named_station_does_not_move() {
    let mut routes = inet();
    routes.heard(&ui("KZ2X", "KW1U-7", &[]), UNNAMED, Instant::now());
    routes.heard(&ui("KZ2X", "KW1U-3", &[]), UNNAMED, Instant::now());
    assert_eq!(to(&mut routes, "KW1U-7"), Ok(vec![KW1U_7]));
    assert_eq!(to(&mut routes, "KW1U-3"), Ok(vec![KW1U]));
}

#[test]
fn a_frame_of_neither_protocol_is_not_sent() {
    let refused = inet().addresses_for(b"\xff\xff\xff\xff\xff", Instant::now()).unwrap_err();
    assert_eq!(refused, NotSent::Unreadable);
    assert_eq!(
        refused.to_string(),
        "the frame is neither AX.25 nor ARNGLL, so the station it is for is not known"
    );
}

fn to_arngll(routes: &mut Routes<&'static str>, dst: &str) -> SentTo {
    routes.addresses_for(&arngll(ham(dst), "KZ2X", None), Instant::now())
}

fn no_arngll_station(address: &str) -> SentTo {
    Err(NotSent::Unknown(Hop::Arngll(Address::parse(address).unwrap())))
}

#[test]
fn an_arngll_station_is_learned_at_the_address_its_frame_came_from() {
    let mut routes = inet();
    assert_eq!(to_arngll(&mut routes, "N7LEM/1"), no_arngll_station("N7LEM/1"));
    routes.heard(&arngll(HamAddr::BROADCAST, "N7LEM/1", None), HB1BBS, Instant::now());
    assert_eq!(to_arngll(&mut routes, "N7LEM/1"), Ok(vec![HB1BBS]));
    assert_eq!(to_arngll(&mut routes, "N7LEM"), no_arngll_station("N7LEM"));
}

#[test]
fn an_arngll_relay_is_learned_when_it_has_sent_the_frame_and_not_before() {
    let mut routes = inet();
    let toward = arngll(ham("KZ2X"), "N7LEM", Some(("VK3XX", Direction::Inbound)));
    routes.heard(&toward, HB1BBS, Instant::now());
    assert_eq!(to_arngll(&mut routes, "N7LEM"), Ok(vec![HB1BBS]));
    assert_eq!(to_arngll(&mut routes, "VK3XX"), no_arngll_station("VK3XX"));
    let from = arngll(ham("KZ2X"), "N7LEM", Some(("VK3XX", Direction::Outbound)));
    routes.heard(&from, HB1BBS, Instant::now());
    assert_eq!(to_arngll(&mut routes, "VK3XX"), Ok(vec![HB1BBS]));
    assert_eq!(to_arngll(&mut routes, "KZ2X"), no_arngll_station("KZ2X"));
}

#[test]
fn an_arngll_station_that_acknowledges_is_learned() {
    let mut routes = inet();
    routes.heard(&ack("N7LEM", 0x1234), HB1BBS, Instant::now());
    assert_eq!(to_arngll(&mut routes, "N7LEM"), Ok(vec![HB1BBS]));
}

#[test]
fn a_learned_arngll_station_moves_and_is_forgotten_after_an_hour() {
    let start = Instant::now();
    let mut routes = inet();
    let beacon = arngll(HamAddr::BROADCAST, "N7LEM", None);
    routes.heard(&beacon, UNNAMED, start);
    routes.heard(&beacon, HB1BBS, start);
    let to_n7lem = arngll(ham("N7LEM"), "KZ2X", None);
    let last = start + 59 * MINUTE + 59 * SECOND;
    assert_eq!(routes.addresses_for(&to_n7lem, last), Ok(vec![HB1BBS]));
    assert_eq!(routes.addresses_for(&to_n7lem, start + 60 * MINUTE), no_arngll_station("N7LEM"));
}

#[test]
fn a_station_heard_in_one_protocol_is_not_known_in_the_other() {
    let mut routes = inet();
    routes.heard(&ui("KZ2X", "N7LEM", &[]), HB1BBS, Instant::now());
    assert_eq!(to_arngll(&mut routes, "N7LEM"), no_arngll_station("N7LEM"));
    routes.heard(&arngll(ham("KZ2X"), "VK2DOT", None), HB1BBS, Instant::now());
    assert_eq!(to(&mut routes, "VK2DOT"), nowhere("VK2DOT"));
}

#[test]
fn a_route_pins_no_arngll_station() {
    let mut routes = inet();
    assert_eq!(to_arngll(&mut routes, "KW1U"), no_arngll_station("KW1U"));
    routes.heard(&arngll(ham("KZ2X"), "KW1U", None), UNNAMED, Instant::now());
    assert_eq!(to_arngll(&mut routes, "KW1U"), Ok(vec![UNNAMED]));
    assert_eq!(to(&mut routes, "KW1U"), Ok(vec![KW1U]));
}

#[test]
fn an_arngll_group_frame_goes_to_every_address_that_the_line_allows() {
    let mut routes = inet();
    let beacon = arngll(HamAddr::BROADCAST, "KZ2X", None);
    assert_eq!(routes.addresses_for(&beacon, Instant::now()), Ok(EVERY.to_vec()));
}

const FROM_N7LEM: u16 = 0x8515;

fn acknowledging(routes: &mut Routes<&'static str>, checksum: u16, now: Instant) -> SentTo {
    routes.addresses_for(&ack("KZ2X", checksum), now)
}

#[test]
fn an_acknowledgment_goes_once_to_the_address_the_frame_it_answers_came_from() {
    let now = Instant::now();
    for allowed in [false, true] {
        let mut routes = Routes::new(
            [("kw1u".parse().unwrap(), KW1U), (Station::Any, UNNAMED)],
            Broadcast { names: vec![], arngll: allowed },
        );
        routes.heard(&asking(ham("KZ2X"), "N7LEM", None), HB1BBS, now);
        routes.heard(&arngll(HamAddr::BROADCAST, "N7LEM", None), UNNAMED, now);
        assert_eq!(acknowledging(&mut routes, FROM_N7LEM, now), Ok(vec![HB1BBS]));
        assert_eq!(
            acknowledging(&mut routes, FROM_N7LEM, now),
            Err(NotSent::Unasked(FROM_N7LEM)),
            "it is forgotten once used"
        );
    }
}

#[test]
fn an_acknowledgment_of_a_frame_that_was_not_heard_or_did_not_ask_is_not_sent() {
    let now = Instant::now();
    let mut routes = inet();
    routes.heard(&arngll(ham("KZ2X"), "N7LEM", None), HB1BBS, now);
    routes.heard(&asking(HamAddr::BROADCAST, "N7LEM", None), HB1BBS, now);
    let refused = acknowledging(&mut routes, FROM_N7LEM, now).unwrap_err();
    assert_eq!(refused, NotSent::Unasked(FROM_N7LEM));
    assert_eq!(
        refused.to_string(),
        "no frame has been heard that asks for the ARNGLL acknowledgment 8515"
    );
}

#[test]
fn a_relay_that_passes_an_acknowledgment_back_finds_the_sender_of_the_frame_it_relayed() {
    let now = Instant::now();
    let mut routes = inet();
    let toward_vk3xx = asking(ham("KZ2X"), "N7LEM", Some(("VK3XX", Direction::Inbound)));
    routes.heard(&toward_vk3xx, HB1BBS, now);
    assert_eq!(acknowledging(&mut routes, 0xa7e2, now), Ok(vec![HB1BBS]));
}

#[test]
fn a_frame_that_asks_again_from_another_address_is_acknowledged_there() {
    let now = Instant::now();
    let mut routes = inet();
    let asks = asking(ham("KZ2X"), "N7LEM", None);
    routes.heard(&asks, UNNAMED, now);
    routes.heard(&asks, HB1BBS, now + SECOND);
    assert_eq!(acknowledging(&mut routes, FROM_N7LEM, now + SECOND), Ok(vec![HB1BBS]));
}

#[test]
fn a_frame_that_asked_is_forgotten_after_an_hour() {
    let start = Instant::now();
    let asks = asking(ham("KZ2X"), "N7LEM", None);
    let unasked = Err(NotSent::Unasked(FROM_N7LEM));
    let last = start + 60 * MINUTE - SECOND;
    for (now, expected) in [(last, Ok(vec![HB1BBS])), (start + 60 * MINUTE, unasked)] {
        let mut routes = inet();
        routes.heard(&asks, HB1BBS, start);
        assert_eq!(acknowledging(&mut routes, FROM_N7LEM, now), expected);
    }
}

#[test]
fn a_frame_that_asked_is_forgotten_with_the_address_it_came_from() {
    let now = Instant::now();
    let mut routes = inet();
    routes.heard(&asking(ham("KZ2X"), "N7LEM", None), HB1BBS, now);
    routes.forget(HB1BBS);
    let unasked = Err(NotSent::Unasked(FROM_N7LEM));
    assert_eq!(acknowledging(&mut routes, FROM_N7LEM, now), unasked);
}

#[test]
fn an_arngll_frame_that_is_not_sent_says_which_station_is_not_known() {
    let refused = to_arngll(&mut inet(), "KW1U").unwrap_err();
    assert_eq!(refused.to_string(), "no route names ARNGLL station KW1U and it has not been heard");
}

#[test]
fn a_learned_station_is_known_for_an_hour() {
    let start = Instant::now();
    let mut routes = inet();
    routes.heard(&ui("KZ2X", "N7LEM", &[("VK2DOT", true)]), HB1BBS, start);
    let last = start + 59 * MINUTE + 59 * SECOND;
    assert_eq!(to_at(&mut routes, "N7LEM", last), Ok(vec![HB1BBS]));
    assert_eq!(to_at(&mut routes, "VK2DOT", last), Ok(vec![HB1BBS]));
    assert_eq!(to_at(&mut routes, "N7LEM", start + 60 * MINUTE), nowhere("N7LEM"));
    assert_eq!(to_at(&mut routes, "VK2DOT", start + 60 * MINUTE), nowhere("VK2DOT"));
}

#[test]
fn a_frame_from_a_learned_station_starts_its_hour_again() {
    let start = Instant::now();
    let mut routes = inet();
    routes.heard(&ui("KZ2X", "N7LEM", &[]), HB1BBS, start);
    routes.heard(&ui("KZ2X", "N7LEM", &[]), HB1BBS, start + 30 * MINUTE);
    let last = start + 89 * MINUTE + 59 * SECOND;
    assert_eq!(to_at(&mut routes, "N7LEM", last), Ok(vec![HB1BBS]));
    assert_eq!(to_at(&mut routes, "N7LEM", start + 90 * MINUTE), nowhere("N7LEM"));
}

#[test]
fn a_learned_station_that_moves_has_an_hour_at_its_new_address() {
    let start = Instant::now();
    let mut routes = inet();
    routes.heard(&ui("KZ2X", "N7LEM", &[]), UNNAMED, start);
    routes.heard(&ui("KZ2X", "N7LEM", &[]), HB1BBS, start + 30 * MINUTE);
    let last = start + 89 * MINUTE + 59 * SECOND;
    assert_eq!(to_at(&mut routes, "N7LEM", last), Ok(vec![HB1BBS]));
    assert_eq!(to_at(&mut routes, "N7LEM", start + 90 * MINUTE), nowhere("N7LEM"));
}

#[test]
fn a_named_station_is_known_after_any_time() {
    let start = Instant::now();
    let mut routes = inet();
    routes.heard(&ui("KZ2X", "KW1U-7", &[]), UNNAMED, start);
    let years_later = start + 10 * 365 * 24 * 60 * MINUTE;
    assert_eq!(to_at(&mut routes, "KW1U-7", years_later), Ok(vec![KW1U_7]));
    assert_eq!(to_at(&mut routes, "KW1U-3", years_later), Ok(vec![KW1U]));
}

fn numbered(n: u32) -> String {
    format!("W{}-{}", n / 16, n % 16)
}

#[test]
fn the_1025th_learned_station_takes_the_place_of_the_one_heard_longest_ago() {
    let start = Instant::now();
    let mut routes = inet();
    for n in 1..=1024 {
        routes.heard(&ui("KZ2X", &numbered(n), &[]), HB1BBS, start + n * SECOND);
    }
    let full = start + 1024 * SECOND;
    for n in 1..=1024 {
        assert_eq!(to_at(&mut routes, &numbered(n), full), Ok(vec![HB1BBS]), "station {n} of 1024");
    }

    let one_more = start + 1025 * SECOND;
    routes.heard(&ui("KZ2X", &numbered(1025), &[]), HB1BBS, one_more);
    assert_eq!(to_at(&mut routes, &numbered(1), one_more), nowhere(&numbered(1)));
    for n in 2..=1025 {
        assert_eq!(
            to_at(&mut routes, &numbered(n), one_more),
            Ok(vec![HB1BBS]),
            "station {n} of 1025"
        );
    }
}

fn misnamed(text: &str) -> station::Error {
    text.parse::<Station>().unwrap_err()
}

#[test]
fn a_route_is_named_for_a_callsign_or_an_address_or_no_station() {
    let named = |text: &str| text.parse::<Station>().unwrap();
    assert_eq!(named("kw1u"), named("KW1U"));
    assert_eq!(named("kw1u-7"), named("KW1U-7"));
    assert_ne!(named("kw1u"), named("kw1u-0"));
    assert_eq!(named("*"), Station::Any);
    assert_eq!(misnamed(""), station::Error::Empty);
    assert_eq!(misnamed("kw1u-16"), station::Error::SsidOutOfRange(16));
    assert_eq!(misnamed("kw1u-*"), station::Error::InvalidSsid("*".to_owned()));
    assert_eq!(misnamed("kw1u.net"), station::Error::TooLong("kw1u.net".to_owned()));
}

#[test]
fn an_ax25_station_is_named_by_its_address_and_then_its_callsign() {
    let names = names_of(Hop::Ax25("F6BVP-5".parse().unwrap()));
    assert_eq!(names, ["f6bvp-5", "f6bvp"].map(|name| pattern(name).unwrap()));
}

#[test]
fn no_route_name_is_an_arngll_stations() {
    assert_eq!(names_of(Hop::Arngll(Address::of(ham("F6BVP")).unwrap())), []);
}

#[test]
fn a_channel_has_a_route_at_an_address_only_under_the_name_it_is_given() {
    let routes = inet();
    let has = |name: &str, address| routes.has_route(name.parse().unwrap(), address);
    assert!(has("kw1u", KW1U));
    assert!(!has("kw1u", KW1U_7));
    assert!(has("kw1u-7", KW1U_7));
    assert!(!has("kw1u-3", KW1U));
    assert!(has("*", UNNAMED));
    assert!(!has("*", KW1U));
}

#[test]
fn a_route_that_names_no_station_is_not_where_an_unknown_stations_frames_go() {
    assert_eq!(to(&mut routes(&[("*", UNNAMED)]), "KY2D"), nowhere("KY2D"));
}

mod properties {
    use proptest::prelude::*;

    use super::*;

    const ADDRESSES: [&str; 3] = [KW1U, HB1BBS, UNNAMED];

    #[derive(Debug, Clone)]
    struct Heard {
        src: String,
        via: Vec<(String, bool)>,
        from: &'static str,
        at: Duration,
    }

    impl Heard {
        fn frame(&self) -> Vec<u8> {
            let via: Vec<(&str, bool)> =
                self.via.iter().map(|(id, repeated)| (id.as_str(), *repeated)).collect();
            ui("KZ2X", &self.src, &via)
        }
    }

    fn address() -> impl Strategy<Value = &'static str> {
        prop::sample::select(ADDRESSES.to_vec())
    }

    fn named_station() -> impl Strategy<Value = String> {
        (prop::sample::select(vec!["KW1U", "HB1BBS"]), 0u8..16)
            .prop_map(|(callsign, ssid)| format!("{callsign}-{ssid}"))
    }

    fn unnamed_station() -> impl Strategy<Value = String> {
        (prop::sample::select(vec!["N7LEM", "VK2DOT"]), 0u8..16)
            .prop_map(|(callsign, ssid)| format!("{callsign}-{ssid}"))
    }

    fn station() -> impl Strategy<Value = String> {
        prop_oneof![named_station(), unnamed_station()]
    }

    fn silence() -> impl Strategy<Value = Duration> {
        prop_oneof![0u64..60, 3590u64..3610, 0u64..7200].prop_map(Duration::from_secs)
    }

    fn heard() -> impl Strategy<Value = Vec<Heard>> {
        let via = prop::collection::vec((station(), any::<bool>()), 0..3);
        prop::collection::vec((silence(), station(), via, address()), 0..12).prop_map(|frames| {
            let mut at = Duration::ZERO;
            let heard = frames.into_iter().map(|(silence, src, via, from)| {
                at += silence;
                Heard { src, via, from, at }
            });
            heard.collect()
        })
    }

    fn after(heard: &[Heard], start: Instant) -> Routes<&'static str> {
        let mut routes =
            routes(&[("kw1u", KW1U), ("hb1bbs", HB1BBS), ("hb1bbs-7", KW1U), ("*", UNNAMED)]);
        for one in heard {
            routes.heard(&one.frame(), one.from, start + one.at);
        }
        routes
    }

    fn end_of(heard: &[Heard]) -> Duration {
        heard.last().map_or(Duration::ZERO, |last| last.at)
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn a_frame_for_a_named_station_goes_to_its_route_whatever_was_heard(
            heard in heard(),
            silence in silence(),
            dst in named_station(),
        ) {
            let expected = match dst.as_str() {
                "HB1BBS-7" => KW1U,
                other if other.starts_with("HB1BBS") => HB1BBS,
                _ => KW1U,
            };
            let start = Instant::now();
            let now = start + end_of(&heard) + silence;
            prop_assert_eq!(to_at(&mut after(&heard, start), &dst, now), Ok(vec![expected]));
        }

        #[test]
        fn a_frame_for_an_unnamed_station_goes_where_it_was_heard_in_the_last_hour_or_nowhere(
            heard in heard(),
            silence in silence(),
            dst in unnamed_station(),
        ) {
            let handled = |one: &&Heard| {
                one.src == dst || one.via.iter().any(|(id, repeated)| *repeated && *id == dst)
            };
            let asked = end_of(&heard) + silence;
            let expected = match heard.iter().rev().find(handled) {
                Some(last) if asked - last.at < Duration::from_secs(3600) => Ok(vec![last.from]),
                Some(_) | None => nowhere(&dst),
            };
            let start = Instant::now();
            prop_assert_eq!(to_at(&mut after(&heard, start), &dst, start + asked), expected);
        }

        #[test]
        fn a_frame_goes_to_more_than_one_address_only_if_it_is_ui_and_for_a_broadcast_name(
            dst in prop_oneof![station(), Just("NODES".to_owned()), Just("QST".to_owned())],
            rest in prop::collection::vec(any::<u8>(), 1..64),
        ) {
            const PF: u8 = 0x10;
            let is_ui = rest[0] & !PF == 0x03 && rest.len() > 1;
            let bytes = frame(&dst, "KZ2X", &[], &rest);
            let sent_to = after(&[], Instant::now()).addresses_for(&bytes, Instant::now());
            let is_broadcast = is_ui && matches!(dst.as_str(), "NODES" | "QST");
            if is_broadcast {
                prop_assert_eq!(sent_to, Ok(ADDRESSES.to_vec()));
            } else if let Ok(sent_to) = sent_to {
                prop_assert_eq!(sent_to.len(), 1);
            }
        }

        #[test]
        fn any_bytes_are_read_without_a_panic(bytes in prop::collection::vec(any::<u8>(), 0..64)) {
            let now = Instant::now();
            let mut routes = after(&[], now);
            routes.heard(&bytes, UNNAMED, now);
            let _ = routes.addresses_for(&bytes, now);
        }
    }
}

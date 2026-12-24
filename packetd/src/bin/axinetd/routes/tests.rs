// SPDX-License-Identifier: ISC

use std::time::Duration;

use tokio::time::Instant;
use urf::types::station;

use super::{Routes, Station};
use crate::testing::ui;

const SECOND: Duration = Duration::from_secs(1);
const MINUTE: Duration = Duration::from_secs(60);

const KW1U: &str = "192.0.2.1:10093";
const KW1U_7: &str = "192.0.2.2:10093";
const HB1BBS: &str = "192.0.2.3:93";
const UNNAMED: &str = "192.0.2.4:10093";

fn routes(named: &[(&str, &'static str)]) -> Routes<&'static str> {
    Routes::new(named.iter().map(|&(station, address)| (station.parse().unwrap(), address)))
}

fn inet() -> Routes<&'static str> {
    routes(&[("kw1u", KW1U), ("kw1u-7", KW1U_7), ("hb1bbs", HB1BBS), ("*", UNNAMED)])
}

fn to(routes: &mut Routes<&'static str>, dst: &str) -> Vec<&'static str> {
    to_at(routes, dst, Instant::now())
}

fn to_at(routes: &mut Routes<&'static str>, dst: &str, now: Instant) -> Vec<&'static str> {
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
    assert_eq!(to(&mut routes, "KW1U-7"), [KW1U_7]);
    assert_eq!(to(&mut routes, "KW1U"), [KW1U]);
    assert_eq!(to(&mut routes, "KW1U-3"), [KW1U]);
    assert_eq!(to(&mut routes, "KW1U-15"), [KW1U]);
}

#[test]
fn the_order_of_the_routes_does_not_matter() {
    let mut routes = routes(&[("kw1u-7", KW1U_7), ("kw1u", KW1U)]);
    assert_eq!(to(&mut routes, "KW1U-7"), [KW1U_7]);
    assert_eq!(to(&mut routes, "KW1U-3"), [KW1U]);
}

#[test]
fn ssid_0_can_have_a_route_of_its_own() {
    let mut routes = routes(&[("kw1u", KW1U), ("kw1u-0", HB1BBS)]);
    assert_eq!(to(&mut routes, "KW1U"), [HB1BBS]);
    assert_eq!(to(&mut routes, "KW1U-1"), [KW1U]);
}

#[test]
fn a_frame_goes_to_the_first_digipeater_that_has_not_repeated_it() {
    let mut routes = inet();
    let mut next = |via| routes.addresses_for(&ui("N7LEM", "KZ2X", via), Instant::now());
    assert_eq!(next(&[("KW1U-7", false), ("HB1BBS", false)]), [KW1U_7]);
    assert_eq!(next(&[("KW1U-7", true), ("HB1BBS", false)]), [HB1BBS]);
}

#[test]
fn a_frame_that_every_digipeater_has_repeated_goes_to_its_destination() {
    let frame = ui("HB1BBS", "KZ2X", &[("KW1U-7", true), ("KW1U", true)]);
    assert_eq!(inet().addresses_for(&frame, Instant::now()), [HB1BBS]);
}

#[test]
fn a_frame_for_a_station_neither_named_nor_heard_goes_to_every_address() {
    assert_eq!(to(&mut inet(), "NODES"), EVERY);
}

#[test]
fn an_address_that_several_routes_have_is_sent_one_copy() {
    let mut routes = routes(&[("kw1u", KW1U), ("hb1bbs", HB1BBS), ("n7lem", KW1U)]);
    assert_eq!(to(&mut routes, "NODES"), [KW1U, HB1BBS]);
    assert_eq!(to(&mut routes, "N7LEM"), [KW1U]);
}

#[test]
fn a_source_is_learned_at_the_address_its_frame_came_from() {
    let mut routes = inet();
    routes.heard(&ui("KZ2X", "N7LEM-1", &[]), UNNAMED, Instant::now());
    assert_eq!(to(&mut routes, "N7LEM-1"), [UNNAMED]);
    assert_eq!(to(&mut routes, "N7LEM"), EVERY, "another SSID has not been heard");
}

#[test]
fn a_digipeater_is_learned_when_it_has_repeated_the_frame_and_not_before() {
    let mut routes = inet();
    let via = [("VK2DOT", true), ("W1AW", false)];
    routes.heard(&ui("KZ2X", "N7LEM", &via), HB1BBS, Instant::now());
    assert_eq!(to(&mut routes, "N7LEM"), [HB1BBS]);
    assert_eq!(to(&mut routes, "VK2DOT"), [HB1BBS]);
    assert_eq!(to(&mut routes, "W1AW"), EVERY);
    assert_eq!(to(&mut routes, "KZ2X"), EVERY, "a destination has not been heard");
}

#[test]
fn a_learned_station_moves_when_it_is_heard_from_another_address() {
    let mut routes = inet();
    routes.heard(&ui("KZ2X", "N7LEM", &[]), UNNAMED, Instant::now());
    routes.heard(&ui("KZ2X", "N7LEM", &[]), HB1BBS, Instant::now());
    assert_eq!(to(&mut routes, "N7LEM"), [HB1BBS]);
}

#[test]
fn a_named_station_does_not_move() {
    let mut routes = inet();
    routes.heard(&ui("KZ2X", "KW1U-7", &[]), UNNAMED, Instant::now());
    routes.heard(&ui("KZ2X", "KW1U-3", &[]), UNNAMED, Instant::now());
    assert_eq!(to(&mut routes, "KW1U-7"), [KW1U_7]);
    assert_eq!(to(&mut routes, "KW1U-3"), [KW1U]);
}

#[test]
fn a_frame_that_is_not_ax25_goes_to_every_address_and_teaches_nothing() {
    let mut routes = inet();
    routes.heard(b"not an AX.25 frame", HB1BBS, Instant::now());
    assert_eq!(routes.addresses_for(b"not an AX.25 frame", Instant::now()), EVERY);
}

#[test]
fn a_learned_station_is_known_for_an_hour() {
    let start = Instant::now();
    let mut routes = inet();
    routes.heard(&ui("KZ2X", "N7LEM", &[("VK2DOT", true)]), HB1BBS, start);
    let last = start + 59 * MINUTE + 59 * SECOND;
    assert_eq!(to_at(&mut routes, "N7LEM", last), [HB1BBS]);
    assert_eq!(to_at(&mut routes, "VK2DOT", last), [HB1BBS]);
    assert_eq!(to_at(&mut routes, "N7LEM", start + 60 * MINUTE), EVERY);
    assert_eq!(to_at(&mut routes, "VK2DOT", start + 60 * MINUTE), EVERY);
}

#[test]
fn a_frame_from_a_learned_station_starts_its_hour_again() {
    let start = Instant::now();
    let mut routes = inet();
    routes.heard(&ui("KZ2X", "N7LEM", &[]), HB1BBS, start);
    routes.heard(&ui("KZ2X", "N7LEM", &[]), HB1BBS, start + 30 * MINUTE);
    let last = start + 89 * MINUTE + 59 * SECOND;
    assert_eq!(to_at(&mut routes, "N7LEM", last), [HB1BBS]);
    assert_eq!(to_at(&mut routes, "N7LEM", start + 90 * MINUTE), EVERY);
}

#[test]
fn a_learned_station_that_moves_has_an_hour_at_its_new_address() {
    let start = Instant::now();
    let mut routes = inet();
    routes.heard(&ui("KZ2X", "N7LEM", &[]), UNNAMED, start);
    routes.heard(&ui("KZ2X", "N7LEM", &[]), HB1BBS, start + 30 * MINUTE);
    let last = start + 89 * MINUTE + 59 * SECOND;
    assert_eq!(to_at(&mut routes, "N7LEM", last), [HB1BBS]);
    assert_eq!(to_at(&mut routes, "N7LEM", start + 90 * MINUTE), EVERY);
}

#[test]
fn a_named_station_is_known_after_any_time() {
    let start = Instant::now();
    let mut routes = inet();
    routes.heard(&ui("KZ2X", "KW1U-7", &[]), UNNAMED, start);
    let years_later = start + 10 * 365 * 24 * 60 * MINUTE;
    assert_eq!(to_at(&mut routes, "KW1U-7", years_later), [KW1U_7]);
    assert_eq!(to_at(&mut routes, "KW1U-3", years_later), [KW1U]);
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
        assert_eq!(to_at(&mut routes, &numbered(n), full), [HB1BBS], "station {n} of 1024");
    }

    let one_more = start + 1025 * SECOND;
    routes.heard(&ui("KZ2X", &numbered(1025), &[]), HB1BBS, one_more);
    assert_eq!(to_at(&mut routes, &numbered(1), one_more), EVERY);
    for n in 2..=1025 {
        assert_eq!(to_at(&mut routes, &numbered(n), one_more), [HB1BBS], "station {n} of 1025");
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
            prop_assert_eq!(to_at(&mut after(&heard, start), &dst, now), [expected]);
        }

        #[test]
        fn a_frame_for_an_unnamed_station_goes_where_it_was_heard_in_the_last_hour_or_everywhere(
            heard in heard(),
            silence in silence(),
            dst in unnamed_station(),
        ) {
            let handled = |one: &&Heard| {
                one.src == dst || one.via.iter().any(|(id, repeated)| *repeated && *id == dst)
            };
            let asked = end_of(&heard) + silence;
            let expected = match heard.iter().rev().find(handled) {
                Some(last) if asked - last.at < Duration::from_secs(3600) => vec![last.from],
                Some(_) | None => ADDRESSES.to_vec(),
            };
            let start = Instant::now();
            prop_assert_eq!(to_at(&mut after(&heard, start), &dst, start + asked), expected);
        }

        #[test]
        fn any_bytes_go_to_one_address_or_to_each_of_them_once(
            bytes in prop::collection::vec(any::<u8>(), 0..64),
        ) {
            let now = Instant::now();
            let mut routes = after(&[], now);
            routes.heard(&bytes, UNNAMED, now);
            let sent_to = routes.addresses_for(&bytes, now);
            prop_assert!(sent_to.len() == 1 || sent_to == ADDRESSES);
        }
    }
}

// SPDX-License-Identifier: ISC

use proptest::prelude::*;
use urf::ax25::codec::{Addressed, Frame};
use urf::station::testing::id;
use urf_protocol::ax25::Pid;

use super::*;
use crate::tests::fixtures::{heard, path, shown};
use crate::tests::strategy;

fn wide(hops: u8) -> Alias {
    Alias::new("WIDE", hops, Kind::Trace).unwrap()
}

#[test]
fn an_alias_is_named_in_uppercase_with_room_for_n() {
    assert_eq!(
        Alias::new("wide", 2, Kind::Trace).map(|a| a.passed(id("WIDE2-2"))),
        Ok(Some(id("WIDE2-1")))
    );
    assert_eq!(
        Alias::new("WIDEST", 2, Kind::Trace).unwrap_err().to_string(),
        "WIDEST leaves no room for n: an n-N alias is at most 5 characters"
    );
    assert_eq!(
        Alias::new("WI-DE", 2, Kind::Flood).unwrap_err().to_string(),
        "invalid character in callsign: -"
    );
    assert_eq!(Alias::new("", 2, Kind::Flood).unwrap_err().to_string(), "callsign is empty");
}

#[test]
fn an_alias_honors_one_to_seven_hops() {
    assert_eq!(Alias::new("WIDE", 0, Kind::Trace), Err(Error::Hops(0)));
    assert_eq!(Alias::new("WIDE", 8, Kind::Trace), Err(Error::Hops(8)));
    assert_eq!(Error::Hops(8).to_string(), "8 hops is out of range (1..=7)");
    assert_eq!(wide(1).passed(id("WIDE1-1")), Some(id("WIDE1")));
    assert_eq!(wide(7).passed(id("WIDE7-7")), Some(id("WIDE7-6")));
}

#[test]
fn a_hop_is_passed_with_one_hop_fewer_left() {
    assert_eq!(wide(2).passed(id("WIDE2-2")), Some(id("WIDE2-1")));
    assert_eq!(wide(2).passed(id("WIDE2-1")), Some(id("WIDE2")));
    assert_eq!(wide(2).passed(id("WIDE1-1")), Some(id("WIDE1")));
}

#[test]
fn a_hop_outside_one_to_n_to_the_alias_hops_is_not_passed() {
    for hop in [
        "WIDE3-3", "WIDE3-1", "WIDE2-3", "WIDE2", "WIDE0-0", "WIDE0-1", "WIDEX-1", "WIDE22-1",
        "WIDE-1", "WIDE", "TEMP2-2", "RELAY",
    ] {
        assert_eq!(wide(2).passed(id(hop)), None, "{hop}");
    }
}

#[test]
fn an_alias_names_itself_without_its_n() {
    assert_eq!(wide(2).name(), "WIDE".parse::<Callsign>().unwrap());
}

fn trace(name: &str, hops: u8) -> Alias {
    Alias::new(name, hops, Kind::Trace).unwrap()
}

fn flood(name: &str, hops: u8) -> Alias {
    Alias::new(name, hops, Kind::Flood).unwrap()
}

fn passed(via: &str, aliases: &[Alias]) -> Option<String> {
    let mut path = heard(via);
    repeat(&mut path, aliases, id("VK3XX-1")).then(|| shown(&path))
}

#[test]
fn a_trace_hop_is_passed_with_our_callsign_before_it() {
    let aliases = [trace("WIDE", 2)];
    assert_eq!(passed("WIDE2-2", &aliases).as_deref(), Some("VK3XX-1*,WIDE2-1"));
    assert_eq!(passed("W1AW*,WIDE2-1", &aliases).as_deref(), Some("W1AW*,VK3XX-1*,WIDE2*"));
    assert_eq!(passed("WIDE1-1,WIDE2-2", &aliases).as_deref(), Some("VK3XX-1*,WIDE1*,WIDE2-2"));
}

#[test]
fn a_trace_hop_in_a_full_path_is_only_counted_down() {
    let aliases = [trace("WIDE", 2)];
    assert_eq!(
        passed("A*,B*,C*,D*,E*,F*,G*,WIDE2-2", &aliases).as_deref(),
        Some("A*,B*,C*,D*,E*,F*,G*,WIDE2-1")
    );
    assert_eq!(
        passed("A*,B*,C*,D*,E*,F*,G*,WIDE2-1", &aliases).as_deref(),
        Some("A*,B*,C*,D*,E*,F*,G*,WIDE2*")
    );
    assert_eq!(
        passed("A*,B*,C*,D*,E*,F*,WIDE2-1", &aliases).as_deref(),
        Some("A*,B*,C*,D*,E*,F*,VK3XX-1*,WIDE2*")
    );
}

#[test]
fn a_flood_hop_is_counted_down_without_our_callsign() {
    let aliases = [flood("TEMP", 2)];
    assert_eq!(passed("TEMP2-2", &aliases).as_deref(), Some("TEMP2-1"));
    assert_eq!(passed("W1AW*,TEMP2-1,WIDE2-2", &aliases).as_deref(), Some("W1AW*,TEMP2*,WIDE2-2"));
}

#[test]
fn each_alias_is_passed_as_its_kind() {
    let aliases = [trace("WIDE", 2), flood("TEMP", 3)];
    assert_eq!(passed("WIDE2-2", &aliases).as_deref(), Some("VK3XX-1*,WIDE2-1"));
    assert_eq!(passed("TEMP3-3", &aliases).as_deref(), Some("TEMP3-2"));
}

#[test]
fn an_n_n_hop_not_next_or_not_within_the_hops_is_left_alone() {
    let aliases = [trace("WIDE", 2), flood("TEMP", 2)];
    for via in ["", "WIDE2-2*", "W1AW,WIDE2-2", "WIDE3-3", "WIDE2-3", "WIDE2", "TEMP3-1", "RELAY"] {
        assert_eq!(passed(via, &aliases), None, "{via}");
        let mut path = heard(via);
        repeat(&mut path, &aliases, id("VK3XX-1"));
        assert_eq!(path, heard(via), "{via} left as it was");
    }
}

#[test]
fn an_addressed_frame_is_passed_by_an_n_n_alias_with_the_rest_as_it_came() {
    let ui = Frame::ui(id("NJ7P"), id("N7LEM"), &[id("WIDE1-1")], Pid::NoLayer3, b"");
    let mut frame = Addressed::parse(&ui.encode()).unwrap();
    assert!(repeat(frame.path_mut(), &[trace("WIDE", 2)], id("VK3XX-1")));
    assert_eq!(shown(frame.path()), "VK3XX-1*,WIDE1*");
    assert_eq!(frame.encode()[28..], [0x03, 0xF0]);
}

#[test]
fn a_frame_was_transmitted_by_the_last_digipeater_that_says_so_or_else_its_source() {
    let heard = |hops: &[(&str, bool)]| {
        let hops: Vec<_> = hops.iter().map(|&(hop, repeated)| (id(hop), repeated)).collect();
        transmitter(&path(&hops))
    };
    assert_eq!(heard(&[]), Some(id("N7LEM")));
    assert_eq!(heard(&[("K1ABC", false)]), Some(id("N7LEM")));
    assert_eq!(heard(&[("K1ABC", true), ("K2ABC", false)]), Some(id("K1ABC")));
    assert_eq!(heard(&[("K1ABC", true), ("K2ABC", true)]), Some(id("K2ABC")));
    assert_eq!(heard(&[("K1ABC", true), ("WIDE2", true)]), Some(id("K1ABC")));
    assert_eq!(heard(&[("WIDE1", true), ("WIDE2-1", false)]), None);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(strategy::CASES))]

    #[test]
    fn an_n_n_hop_next_in_line_is_passed_by_the_rule_and_nothing_else_changes(
        repeated in prop::collection::vec(any::<station::Id>(), 0..=7),
        name in prop_oneof![Just("WIDE"), Just("WIDX"), Just("WID")],
        digit in 0u8..=9,
        left in any::<station::Ssid>(),
        after in prop::collection::vec(any::<station::Id>(), 0..=1),
        hops in 1u8..=MAX_HOPS,
        kind in prop_oneof![Just(Kind::Trace), Just(Kind::Flood)],
    ) {
        let ours = id("VK3XX-1");
        let call = format!("{name}{digit}").parse::<Callsign>().unwrap();
        let hop = station::Id::new(call, left);
        let after = &after[..after.len().min(7 - repeated.len())];
        let before_hop = repeated.iter().map(|&id| (id, true));
        let after_hop = after.iter().map(|&id| (id, false));
        let before_hops: Vec<_> =
            before_hop.clone().chain([(hop, false)]).chain(after_hop.clone()).collect();
        let before = path(&before_hops);
        let mut passed = before.clone();
        let alias = Alias::new("WIDE", hops, kind).unwrap();

        let answered = repeat(&mut passed, &[alias], ours);

        let left = u8::from(left);
        if name != "WIDE" || left == 0 || left > digit || digit > hops {
            prop_assert!(!answered);
            prop_assert_eq!(passed, before);
            return Ok(());
        }
        prop_assert!(answered);
        let counted = (hop.with_ssid(Ssid::from_repr(left - 1).unwrap()), left == 1);
        let traced = kind == Kind::Trace && before_hops.len() < 8;
        let inserted = traced.then_some((ours, true));
        let expected: Vec<_> =
            before_hop.chain(inserted).chain([counted]).chain(after_hop).collect();
        prop_assert_eq!(passed, path(&expected));
    }
}

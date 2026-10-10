// SPDX-License-Identifier: ISC

use super::*;

fn id(s: &str) -> station::Id {
    station::Id::try_from(s).unwrap()
}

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
        Alias::new("WIDEST", 2, Kind::Trace)
            .unwrap_err()
            .to_string(),
        "WIDEST leaves no room for n: an n-N alias is at most 5 characters"
    );
    assert_eq!(
        Alias::new("WI-DE", 2, Kind::Flood).unwrap_err().to_string(),
        "invalid character in callsign: -"
    );
    assert_eq!(
        Alias::new("", 2, Kind::Flood).unwrap_err().to_string(),
        "callsign is empty"
    );
}

#[test]
fn an_alias_honours_one_to_seven_hops() {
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
    assert_eq!(wide(2).name(), Callsign::new("WIDE").unwrap());
}

// SPDX-License-Identifier: ISC

use urf::types::station::testing::id;

use super::*;

const ONE: Number = Number(1);
const TWO: Number = Number(2);

const THREE: Number = Number(3);

fn on(port: u16, station: impl Into<Pattern>) -> Name {
    Name::Ax25 { port: port::num(port), station: station.into(), lists: Lists::Nothing }
}

fn under(pid: u8, name: Name) -> Name {
    let Name::Ax25 { port, station, .. } = name else { panic!("an AX.25 name") };
    Name::Ax25 { port, station, lists: Lists::Pid(pid) }
}

fn open(callsign: &str) -> Pattern {
    Pattern { callsign: id(callsign).callsign(), ssid: None }
}

#[test]
fn a_name_is_one_clients_at_a_time_and_refusing_takes_none_of_those_asked_for() {
    let mut names = Names::default();
    assert_eq!(names.hold(ONE, &[on(1, id("KZ2X-7"))]), Ok(()));
    assert_eq!(names.hold(TWO, &[on(2, id("KZ2X-7")), on(1, id("KZ2X-7"))]), Err(InUse));
    assert_eq!(names.hold(ONE, &[on(2, id("KZ2X-7"))]), Ok(()));
}

#[test]
fn an_open_ssid_leaves_each_ssid_for_another_client_to_name() {
    let mut names = Names::default();
    assert_eq!(names.hold(ONE, &[on(1, open("KZ2X"))]), Ok(()));
    assert_eq!(names.hold(TWO, &[on(1, id("KZ2X-7"))]), Ok(()));
    assert_eq!(names.hold(TWO, &[on(1, open("KZ2X"))]), Err(InUse));
}

#[test]
fn each_protocols_names_are_its_own() {
    let mut names = Names::default();
    assert_eq!(names.hold(ONE, &[on(1, id("KZ2X-7"))]), Ok(()));
    assert_eq!(names.hold(TWO, &[Name::Netrom(id("KZ2X-7").into())]), Ok(()));
}

#[test]
fn two_clients_hold_one_address_for_different_pids() {
    let mut names = Names::default();
    let seven = on(1, id("KZ2X-7"));
    assert_eq!(names.hold(ONE, &[seven]), Ok(()));
    assert_eq!(names.hold(TWO, &[under(0xCC, seven), under(0xCD, seven)]), Ok(()));
}

#[test]
fn a_second_client_asking_for_a_listed_pid_is_refused() {
    let mut names = Names::default();
    let seven = on(1, id("KZ2X-7"));
    names.hold(TWO, &[under(0xCC, seven), under(0xCD, seven)]).unwrap();
    assert_eq!(names.hold(THREE, &[under(0xCC, seven)]), Err(InUse));
    assert_eq!(names.hold(THREE, &[under(0xCE, seven)]), Ok(()));
}

#[test]
fn two_names_that_list_none_conflict() {
    let mut names = Names::default();
    let seven = on(1, id("KZ2X-7"));
    names.hold(ONE, &[seven]).unwrap();
    names.hold(TWO, &[under(0xCC, seven)]).unwrap();
    assert_eq!(names.hold(TWO, &[seven]), Err(InUse));
}

#[test]
fn the_holder_of_a_pid_is_who_lists_it_and_else_who_lists_none() {
    let mut names = Names::default();
    let seven = on(1, id("KZ2X-7"));
    names.hold(ONE, &[seven]).unwrap();
    names.hold(TWO, &[under(0xCC, seven)]).unwrap();
    assert!(names.held_by(TWO, under(0xCC, seven)));
    assert_eq!(names.free_for(ONE, under(0xCC, seven)), Err(InUse));
    assert!(names.held_by(ONE, under(0xCE, seven)));
    assert_eq!(names.free_for(TWO, under(0xCE, seven)), Err(InUse));
}

#[test]
fn a_pid_listed_on_any_ssid_comes_before_the_ssid_that_lists_none() {
    let mut names = Names::default();
    names.hold(ONE, &[on(1, id("KZ2X-7"))]).unwrap();
    names.hold(TWO, &[under(0xCC, on(1, open("KZ2X")))]).unwrap();
    assert!(names.held_by(TWO, under(0xCC, on(1, id("KZ2X-7")))));
}

#[test]
fn any_name_of_a_clients_at_an_address_holds_it_for_what_names_no_pid() {
    let mut names = Names::default();
    let seven = on(1, id("KZ2X-7"));
    names.hold(ONE, &[seven]).unwrap();
    names.hold(TWO, &[under(0xCC, seven)]).unwrap();
    assert!(names.holds_any(ONE, seven));
    assert!(names.holds_any(TWO, seven));
    assert!(!names.holds_any(THREE, seven));
}

#[test]
fn a_name_is_released_when_the_last_endpoint_holding_it_closes() {
    let mut names = Names::default();
    let name = [on(1, id("KZ2X-7"))];
    names.hold(ONE, &name).unwrap();
    names.hold(ONE, &name).unwrap();
    names.release(&name);
    assert_eq!(names.hold(TWO, &name), Err(InUse));
    names.release(&name);
    assert_eq!(names.hold(TWO, &name), Ok(()));
}

#[test]
fn two_clients_hold_one_rose_address_for_different_identifiers() {
    let mut names = Names::default();
    let address = urf::types::rose::Address::parse_str("2043651001").unwrap();
    let station = rose::Station { address, ax25: id("IP") };
    let rose = |identifier| Name::Rose { station, identifier };
    assert_eq!(names.hold(ONE, &[rose(None)]), Ok(()));
    assert_eq!(names.hold(TWO, &[rose(Some(0xCC))]), Ok(()));
    assert_eq!(names.hold(THREE, &[rose(Some(0xCC))]), Err(InUse));
    assert!(names.held_by(TWO, rose(Some(0xCC))));
    assert!(names.held_by(ONE, rose(Some(0xCD))));
}

#[test]
fn two_clients_hold_one_arngll_address_for_different_protocols() {
    let mut names = Names::default();
    let address = urf::types::arngll::testing::ham("KZ2X");
    let at = |protocol: Option<u32>| Name::Arngll {
        port: port::num(1),
        address,
        protocol: protocol.and_then(urf::types::arngll::Protocol::new),
    };
    assert_eq!(names.hold(ONE, &[at(None)]), Ok(()));
    assert_eq!(names.hold(TWO, &[at(Some(4))]), Ok(()));
    assert_eq!(names.hold(THREE, &[at(Some(4))]), Err(InUse));
    assert!(names.held_by(TWO, at(Some(4))));
    assert!(names.held_by(ONE, at(Some(5))));
}

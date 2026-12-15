// SPDX-License-Identifier: ISC

use urf::types::station::testing::id;

use super::*;

const ONE: Number = Number(1);
const TWO: Number = Number(2);

fn on(port: u16, station: impl Into<Pattern>) -> Name {
    Name::Ax25 { port: port::num(port), station: station.into() }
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

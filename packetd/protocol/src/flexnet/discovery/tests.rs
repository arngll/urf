// SPDX-License-Identifier: ISC

use urf::station::testing::id;

use super::*;

const VHF: u16 = 1;
const UHF: u16 = 2;
const NO_PORT: [u16; 0] = [];

fn on_vhf() -> Discovery<u16> {
    Discovery::new(id("KZ2X-3"), [VHF])
}

fn n7lem() -> Via<u16> {
    Via { id: id("N7LEM"), port: VHF }
}

fn found_at_100() -> Discovery<u16> {
    let mut discovery = on_vhf();
    assert!(discovery.heard(Ticks(100), n7lem(), Sender::New).is_some());
    discovery
}

fn announces_at(discovery: &mut Discovery<u16>, now: u32) -> Vec<u16> {
    discovery.announcements_due(Ticks(now), |_| true)
}

fn forgotten_at(discovery: &mut Discovery<u16>, now: u32) -> Vec<Via<u16>> {
    discovery.forget_silent(Ticks(now), |_| false)
}

fn role_toward(local: &str, remote: &str) -> Role {
    let mut discovery = Discovery::new(id(local), [VHF]);
    let from = Via { id: id(remote), port: VHF };
    discovery.heard(Ticks(0), from, Sender::New).expect("a new neighbor").role
}

#[test]
fn a_port_announces_at_the_start_and_again_after_3000_ticks() {
    let mut discovery = on_vhf();
    assert_eq!(announces_at(&mut discovery, 7), [VHF]);
    assert_eq!(announces_at(&mut discovery, 8), NO_PORT);
    assert_eq!(announces_at(&mut discovery, 3006), NO_PORT);
    assert_eq!(announces_at(&mut discovery, 3007), [VHF]);
    assert_eq!(announces_at(&mut discovery, 6006), NO_PORT);
    assert_eq!(announces_at(&mut discovery, 6007), [VHF]);
}

#[test]
fn a_node_with_no_port_that_finds_neighbors_never_announces() {
    let mut discovery = Discovery::<u16>::new(id("KZ2X-3"), []);
    for now in [0, 3000, 6000] {
        assert_eq!(announces_at(&mut discovery, now), NO_PORT);
    }
}

#[test]
fn a_port_that_cannot_send_announces_when_it_can_and_counts_3000_ticks_from_then() {
    let mut discovery = Discovery::new(id("KZ2X-3"), [VHF, UHF]);
    assert_eq!(discovery.announcements_due(Ticks(0), |port| port == UHF), [UHF]);
    assert_eq!(announces_at(&mut discovery, 40), [VHF]);
    assert_eq!(announces_at(&mut discovery, 3000), [UHF]);
    assert_eq!(announces_at(&mut discovery, 3040), [VHF]);
}

#[test]
fn an_announcement_from_the_node_itself_is_ignored() {
    let mut discovery = on_vhf();
    let ours = Via { id: id("KZ2X-5"), port: VHF };
    assert_eq!(discovery.heard(Ticks(100), ours, Sender::OurNode), None);
    assert!(!discovery.has_found(ours));
}

#[test]
fn an_announcement_from_a_neighbor_found_on_the_port_is_a_sign_of_it_and_nothing_more() {
    let mut discovery = found_at_100();
    assert_eq!(discovery.heard(Ticks(1000), n7lem(), Sender::FoundHere), None);
    assert_eq!(forgotten_at(&mut discovery, 2799), []);
    assert_eq!(forgotten_at(&mut discovery, 2800), [n7lem()]);
}

#[test]
fn an_announcement_from_any_other_neighbor_is_ignored() {
    let mut discovery = found_at_100();
    let on_uhf = Via { port: UHF, ..n7lem() };
    assert_eq!(discovery.heard(Ticks(1000), on_uhf, Sender::OtherNeighbor), None);
    assert!(!discovery.has_found(on_uhf));
    assert_eq!(forgotten_at(&mut discovery, 1900), [n7lem()]);
}

#[test]
fn an_announcement_from_a_new_station_is_ignored_when_there_is_no_room_for_it() {
    let mut discovery = on_vhf();
    assert_eq!(discovery.heard(Ticks(100), n7lem(), Sender::NewWithoutRoom), None);
    assert!(!discovery.has_found(n7lem()));
}

#[test]
fn a_new_station_has_room_as_the_20th_neighbor_and_not_as_the_21st() {
    assert_eq!(Sender::new_to_node_with(0), Sender::New);
    assert_eq!(Sender::new_to_node_with(19), Sender::New);
    assert_eq!(Sender::new_to_node_with(20), Sender::NewWithoutRoom);
}

#[test]
fn a_new_station_that_sorts_higher_is_called_3_ticks_after_its_announcement() {
    let mut discovery = on_vhf();
    let found = discovery.heard(Ticks(100), n7lem(), Sender::New);
    assert_eq!(found, Some(Found { role: Role::Active, first_call: Ticks(103) }));
    assert!(discovery.has_found(n7lem()));
}

#[test]
fn a_new_station_that_sorts_lower_is_waited_for() {
    assert_eq!(role_toward("KZ2X-3", "DB0FHN"), Role::Passive);
}

#[test]
fn addresses_sort_by_the_callsign_filled_with_spaces_and_then_by_the_ssid_as_a_number() {
    for (lower, higher) in
        [("DB0AB", "DB0ABC"), ("DB0AB-15", "DB0ABC"), ("KZ2X-2", "KZ2X-10"), ("KZ2X-15", "N7LEM")]
    {
        assert_eq!(role_toward(lower, higher), Role::Active, "{lower} calls {higher}");
        assert_eq!(role_toward(higher, lower), Role::Passive, "{higher} waits for {lower}");
    }
}

#[test]
fn a_neighbor_with_no_link_that_does_not_announce_itself_is_forgotten_after_1800_ticks() {
    let mut discovery = found_at_100();
    assert_eq!(forgotten_at(&mut discovery, 1899), []);
    assert!(discovery.has_found(n7lem()));
    assert_eq!(forgotten_at(&mut discovery, 1900), [n7lem()]);
    assert!(!discovery.has_found(n7lem()));
    assert_eq!(forgotten_at(&mut discovery, 1901), []);
}

#[test]
fn a_neighbor_whose_link_is_up_is_never_forgotten_and_its_1800_ticks_begin_when_it_is_not() {
    let mut discovery = found_at_100();
    for now in [1000, 5000, 1_000_000] {
        assert_eq!(discovery.forget_silent(Ticks(now), |neighbor| neighbor == n7lem()), []);
    }
    assert_eq!(forgotten_at(&mut discovery, 1_001_799), []);
    assert_eq!(forgotten_at(&mut discovery, 1_001_800), [n7lem()]);
}

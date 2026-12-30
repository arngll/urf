// SPDX-License-Identifier: ISC

use std::net::Ipv4Addr;
use std::time::Duration;

use protocol::hops::Hop;

use super::*;
use crate::routes::{NotSent, pattern};
use crate::testing::ui;

const HOUR: Duration = Duration::from_secs(60 * 60);
const UDP0: usize = 0;
const UDP1: usize = 1;

const KW1U: Address = Address::Peer(0);

fn stranger(socket: usize, last: u8) -> Address {
    Address::Stranger { socket, at: at(last) }
}

fn at(last: u8) -> SocketAddr {
    (Ipv4Addr::new(192, 0, 2, last), 10093).into()
}

fn stations() -> Stations {
    Stations::new([("kw1u".parse().unwrap(), 0)], nodes(), [UDP0, UDP1])
}

fn nodes() -> Broadcast {
    Broadcast { names: vec![pattern("nodes").unwrap()], arngll: false }
}

fn unknown(station: &str) -> Result<Vec<Address>, NotSent> {
    Err(NotSent::Unknown(Hop::Ax25(station.parse().unwrap())))
}

fn from(src: &str) -> Vec<u8> {
    ui("KZ2X", src, &[])
}

fn to(dst: &str) -> Vec<u8> {
    ui(dst, "KZ2X", &[])
}

#[test]
fn a_stranger_is_sent_the_frames_of_the_stations_there_and_the_broadcasts() {
    let now = Instant::now();
    let mut stations = stations();
    stations.heard_stranger(UDP0, at(1), Some(&from("N7LEM")), now);
    assert_eq!(stations.addresses_for(&to("N7LEM"), now), Ok(vec![stranger(UDP0, 1)]));
    assert_eq!(stations.addresses_for(&to("NODES"), now), Ok(vec![KW1U, stranger(UDP0, 1)]));
    assert_eq!(stations.addresses_for(&to("KW1U"), now), Ok(vec![KW1U]));
}

#[test]
fn a_datagram_that_is_no_frame_makes_no_stranger_known_and_keeps_a_known_one() {
    let start = Instant::now();
    let mut stations = stations();
    stations.heard_stranger(UDP0, at(1), None, start);
    assert_eq!(stations.addresses_for(&to("NODES"), start), Ok(vec![KW1U]));

    stations.heard_stranger(UDP0, at(1), Some(&from("N7LEM")), start);
    stations.heard_stranger(UDP0, at(1), None, start + HOUR / 2);
    assert_eq!(
        stations.addresses_for(&to("NODES"), start + HOUR),
        Ok(vec![KW1U, stranger(UDP0, 1)])
    );
}

#[test]
fn a_silent_station_is_forgotten_though_datagrams_that_are_no_frames_keep_its_stranger() {
    let start = Instant::now();
    let mut stations = stations();
    stations.heard_stranger(UDP0, at(1), Some(&from("N7LEM")), start);
    stations.heard_stranger(UDP0, at(1), None, start + HOUR / 2);
    let known = start + HOUR - Duration::from_secs(1);
    assert_eq!(stations.addresses_for(&to("N7LEM"), known), Ok(vec![stranger(UDP0, 1)]));
    assert_eq!(stations.addresses_for(&to("N7LEM"), start + HOUR), unknown("N7LEM"));
}

#[test]
fn a_forgotten_strangers_stations_are_forgotten_with_it() {
    let start = Instant::now();
    let mut stations = stations();
    stations.heard_stranger(UDP0, at(1), Some(&from("N7LEM")), start);
    assert_eq!(stations.addresses_for(&to("N7LEM"), start + HOUR), unknown("N7LEM"));
    assert_eq!(stations.addresses_for(&to("NODES"), start + HOUR), Ok(vec![KW1U]));
}

#[test]
fn a_station_that_moves_from_a_stranger_to_a_peer_outlives_the_stranger() {
    let start = Instant::now();
    let routes = [("kw1u".parse().unwrap(), 0), ("hb1bbs".parse().unwrap(), 1)];
    let mut stations = Stations::new(routes, nodes(), [UDP0]);
    stations.heard_stranger(UDP0, at(1), Some(&from("N7LEM")), start);
    stations.heard(&from("N7LEM"), 0, start + HOUR / 2);
    assert_eq!(stations.addresses_for(&to("N7LEM"), start + HOUR), Ok(vec![KW1U]));
}

#[test]
fn a_stranger_cannot_take_a_named_stations_frames() {
    let now = Instant::now();
    let mut stations = stations();
    stations.heard_stranger(UDP0, at(1), Some(&from("KW1U")), now);
    assert_eq!(stations.addresses_for(&to("KW1U"), now), Ok(vec![KW1U]));
}

#[test]
fn an_address_and_another_port_of_it_are_two_strangers() {
    let now = Instant::now();
    let mut stations = stations();
    let another_port = SocketAddr::from((Ipv4Addr::new(192, 0, 2, 1), 10094));
    stations.heard_stranger(UDP0, at(1), Some(&from("N7LEM")), now);
    stations.heard_stranger(UDP0, another_port, Some(&from("VK2DOT")), now);
    let other = Address::Stranger { socket: UDP0, at: another_port };
    assert_eq!(stations.addresses_for(&to("N7LEM"), now), Ok(vec![stranger(UDP0, 1)]));
    assert_eq!(stations.addresses_for(&to("VK2DOT"), now), Ok(vec![other]));
}

#[test]
fn each_socket_keeps_sixty_four_strangers_of_its_own() {
    let now = Instant::now();
    let mut stations = stations();
    stations.heard_stranger(UDP1, at(200), Some(&from("VK2DOT")), now);
    for n in 1..=65 {
        let heard = now + Duration::from_secs(n.into());
        stations.heard_stranger(UDP0, at(n), Some(&from("N7LEM")), heard);
    }
    let expected: Vec<Address> = [KW1U, stranger(UDP1, 200)]
        .into_iter()
        .chain((2..=65).map(|n| stranger(UDP0, n)))
        .collect();
    assert_eq!(stations.addresses_for(&to("NODES"), now + Duration::from_secs(66)), Ok(expected));
}

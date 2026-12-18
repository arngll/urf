// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use bytes::Bytes;
use urf::types::station;
use urf::types::station::testing::id;

use super::*;

const HERE: Ipv4Addr = Ipv4Addr::new(44, 0, 1, 1);
const OURS: &[Ipv4Addr] = &[HERE];
const ONE: Ipv4Addr = Ipv4Addr::new(44, 0, 1, 9);
const TWO: Ipv4Addr = Ipv4Addr::new(44, 0, 1, 10);

fn packet(to: Ipv4Addr) -> Bytes {
    let mut bytes = vec![0x45, 0, 0, 0x1D, 0, 1, 0, 0, 0x40, 0x11, 0, 0, 44, 0, 1, 1];
    bytes.extend_from_slice(&to.octets());
    bytes.extend_from_slice(&[0x30, 0x39, 0x00, 0x35, 0x00, 0x09, 0x00, 0x00, b'x']);
    Bytes::from(bytes)
}

fn unreachable(to: Ipv4Addr) -> Action<station::Id> {
    Action::Write(urf::codec::ip::host_unreachable(HERE, &packet(to)).unwrap())
}

fn hosts() -> Hosts<station::Id> {
    Hosts::new(BTreeMap::from([(ONE, id("K1ABC-4")), (TWO, id("K1ABC-4"))]))
}

#[test]
fn a_packet_for_a_host_goes_to_its_node() {
    assert_eq!(
        hosts().packet(Instant::now(), OURS, ONE, packet(ONE)),
        vec![Action::Send { to: id("K1ABC-4"), packet: packet(ONE) }]
    );
}

#[test]
fn a_next_hop_that_is_no_host_is_unreachable_at_once() {
    let mut hosts = hosts();
    let other = Ipv4Addr::new(44, 0, 1, 8);
    assert_eq!(hosts.packet(Instant::now(), OURS, other, packet(other)), vec![unreachable(other)]);
    assert_eq!(hosts.deadline(), None);
}

#[test]
fn a_node_with_no_route_makes_every_host_at_it_unreachable_for_a_minute() {
    let (mut hosts, t0) = (hosts(), Instant::now());
    let secs = Duration::from_secs;
    assert_eq!(hosts.no_route(t0, OURS, &id("K1ABC-4"), &packet(ONE)), vec![unreachable(ONE)]);
    assert_eq!(hosts.packet(t0 + secs(30), OURS, TWO, packet(TWO)), vec![unreachable(TWO)]);
    assert_eq!(hosts.deadline(), Some(t0 + secs(60)));
    hosts.tick(t0 + secs(60));
    assert_eq!(hosts.deadline(), None);
    assert_eq!(
        hosts.packet(t0 + secs(61), OURS, TWO, packet(TWO)),
        vec![Action::Send { to: id("K1ABC-4"), packet: packet(TWO) }]
    );
}

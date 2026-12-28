// SPDX-License-Identifier: ISC

use std::collections::BTreeSet;
use std::net::Ipv4Addr;
use std::time::Duration;

use bytes::Bytes;
use packet_api::v1;
use urf::netrom;
use urf::netrom::wire::{ClientFamily, Families};
use urf::packet::calls::{Bind, Netrom};
use urf::packet::double::{Double, Recorder, serve_at};
use urf::station::testing::id;
use urf::station::wire::Identity;

use super::*;

async fn side() -> (Side, Recorder) {
    let (double, recorder) = Double::recording();
    let node = netrom::wire::Node { id: id("N7LEM"), alias: None, addresses: BTreeSet::new() };
    recorder.identity_as(Identity { netrom: Some(node), ..Identity::default() });
    let address = serve_at(double).await;
    let handle =
        urf::packet::Handle::register(urf::dial::dial(&address).await.unwrap()).await.unwrap();
    (Side::bind(handle, id("N7LEM")).await.unwrap(), recorder)
}

fn ipv4(to: Ipv4Addr, length: usize) -> Bytes {
    let mut bytes = vec![0x45, 0, 0, 0x1D, 0, 1, 0, 0, 0x40, 0x11, 0, 0, 44, 0, 1, 1];
    bytes.extend_from_slice(&to.octets());
    bytes.resize(length, b'x');
    Bytes::from(bytes)
}

fn datagram(to: &str, info: Bytes) -> v1::SendPktRequest {
    let send = netrom::wire::Send {
        source: id("N7LEM"),
        destination: id(to),
        family: ClientFamily::IP,
        info,
    };
    v1::SendPktRequest { packet: Some(v1::send_pkt_request::Packet::Netrom(send.into())) }
}

async fn next(side: &mut Side) -> Heard {
    tokio::time::timeout(Duration::from_secs(5), side.next()).await.unwrap().unwrap()
}

#[tokio::test]
async fn the_interface_binds_its_node_for_family_0x0c() {
    let (_side, recorder) = side().await;
    let families = Families::new([ClientFamily::IP]).unwrap();
    let name = netrom::wire::Name::Datagrams { node: id("N7LEM"), families };
    let bind = Bind::<Netrom> { name, backlog: None, answer_time: None };
    let bound = v1::BindRequest { protocol: Some(v1::bind_request::Protocol::Netrom(bind.into())) };
    assert_eq!(recorder.binds(), vec![bound]);
}

#[tokio::test]
async fn a_packet_goes_as_one_datagram_to_its_hosts_node() {
    let (side, recorder) = side().await;
    let packet = ipv4(Ipv4Addr::new(44, 0, 1, 9), 236);
    assert_eq!(side.send(id("K1ABC-4"), packet.clone()).await, Ok(()));
    assert_eq!(recorder.sent(), vec![datagram("K1ABC-4", packet)]);
}

#[tokio::test]
async fn a_node_with_no_route_is_refused_as_no_route() {
    let (side, recorder) = side().await;
    recorder.no_route_to(vec![id("K1ABC-4")]);
    let packet = ipv4(Ipv4Addr::new(44, 0, 1, 9), 40);
    assert_eq!(side.send(id("K1ABC-4"), packet).await, Err(Refused::NoRoute));
}

#[tokio::test]
async fn a_packet_too_long_for_the_first_hop_is_refused_as_too_long() {
    let (side, recorder) = side().await;
    recorder.refuses_longer_than(158);
    let of = |length| ipv4(Ipv4Addr::new(44, 0, 1, 9), length);
    assert_eq!(side.send(id("K1ABC-4"), of(159)).await, Err(Refused::TooLong { largest: 158 }));
    assert_eq!(side.send(id("K1ABC-4"), of(158)).await, Ok(()));
}

#[tokio::test]
async fn what_netrom_cannot_carry_is_refused_and_sends_nothing() {
    let (side, recorder) = side().await;
    let long = ipv4(Ipv4Addr::new(44, 0, 1, 9), 237);
    assert_eq!(side.send(id("K1ABC-4"), long).await, Err(Refused::TooLong { largest: 236 }));
    let ipv6 = Bytes::from_static(&[0x60, 0, 0, 0]);
    assert_eq!(side.send(id("K1ABC-4"), ipv6).await, Err(Refused::NotIpv4));
    assert_eq!(recorder.sent(), vec![]);
}

fn heard(info: Bytes) -> netrom::wire::Received {
    netrom::wire::Received {
        at: jiff::Timestamp::UNIX_EPOCH,
        source: id("K1ABC-4"),
        destination: id("N7LEM"),
        family: ClientFamily::IP,
        info,
    }
}

#[tokio::test]
async fn a_datagram_heard_is_a_packet_for_the_device_and_one_not_ipv4_unreadable() {
    let (mut side, recorder) = side().await;
    recorder.netrom_hears(0, heard(Bytes::from_static(&[0x60, 0, 0, 0])));
    assert_eq!(next(&mut side).await, Heard::Unreadable);
    let packet = ipv4(Ipv4Addr::new(44, 0, 1, 1), 40);
    recorder.netrom_hears(0, heard(packet.clone()));
    assert_eq!(next(&mut side).await, Heard::Packet { from: id("K1ABC-4"), packet });
}

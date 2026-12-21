// SPDX-License-Identifier: ISC

use urf::types::netrom::routing::Quality;
use urf::types::rose::Address;
use urf::wire::netrom::NeighborSettings;
use urf::wire::rose::{Route, RouteEntry};
use urf::wire::station::{Neighbor, NeighborOptions, NeighborRemove, RouteRemove, Routes};

use super::*;

const SIOCADDRT: u64 = 0x890b;
const SIOCDELRT: u64 = 0x890c;
const SIOCRSCLRRT: u64 = 0x89e4;
const NETROM_NEIGH: i32 = 0;
const NETROM_NODE: i32 = 1;
const FAR: [u8; 5] = [0x31, 0x00, 0x76, 0x54, 0x32];

fn routes(digipeaters: &[[u8; 7]]) -> Vec<u8> {
    let mut octets = [&KZ2X_1[..], &N0CALL, &[digipeaters.len() as u8]].concat();
    octets.extend(digipeaters.iter().flatten());
    octets.resize(71, 0);
    octets
}

fn nr_route(kind: i32, quality: u32) -> Vec<u8> {
    let mut device = [0; 16];
    device[..3].copy_from_slice(b"ax0");
    let mut octets = [
        &kind.to_le_bytes()[..],
        &N0CALL,
        &device,
        &[0],
        &quality.to_le_bytes(),
        &[0; 7],
        &[0; 7],
        &[0, 0],
        &0_u32.to_le_bytes(),
        &1_u32.to_le_bytes(),
        &G4KLX,
    ]
    .concat();
    octets.resize(112, 0);
    octets
}

fn rose_route() -> Vec<u8> {
    let mut device = [0; 16];
    device[..3].copy_from_slice(b"ax0");
    let mut octets =
        [&FAR[..], &[0], &6_u16.to_le_bytes(), &G4KLX, &device, &[1], &N0CALL].concat();
    octets.resize(88, 0);
    octets
}

fn ioctl(request: u64, argument: Vec<u8>) -> Call {
    Call::Ioctl { request, argument }
}

fn vhf() -> port::Name {
    port::Name::parse("vhf").unwrap()
}

fn neighbor(address: &str, via: &[&str]) -> Neighbor {
    let via = Digipeaters::new(via.iter().map(|hop| id(hop)).collect()).unwrap();
    Neighbor {
        port: vhf(),
        address: id(address),
        via,
        mode: None,
        netrom: None,
        options: NeighborOptions::default(),
    }
}

fn added(neighbor: Neighbor) -> v1::NeighborAddRequest {
    v1::NeighborAddRequest { neighbor: Some(neighbor.into()) }
}

fn route_to_far() -> Route {
    Route {
        prefix: Address::from_bytes(FAR).unwrap(),
        digits: urf::wire::Bounded::new(6).unwrap(),
        neighbor: id("G4KLX"),
        port: vhf(),
    }
}

async fn with_neighbor_table() -> (Lsockemud, Recorder) {
    let (lsockemud, recorder) = recorded().await;
    recorder.neighbors_as(Vec::new());
    (lsockemud, recorder)
}

#[tokio::test]
async fn siocaddrt_and_siocdelrt_on_an_ax25_socket_add_and_remove_a_neighbor_at_packetd() {
    let (lsockemud, recorder) = with_neighbor_table().await;
    for (kind, protocol) in [(SOCK_SEQPACKET, 0), (SOCK_DGRAM, 0), (SOCK_RAW, 0xf0)] {
        let (socket, _) = lsockemud.made(AF_AX25, kind, protocol).await;
        let reply = lsockemud.call(&socket, ioctl(SIOCADDRT, routes(&[G4KLX]))).await;
        assert_eq!(reply, done(&[]), "{kind}");
        assert_eq!(lsockemud.call(&socket, ioctl(SIOCDELRT, routes(&[]))).await, done(&[]));
    }
    let neighbor = added(neighbor("N0CALL", &["G4KLX"]));
    assert_eq!(recorder.neighbors_added(), [neighbor.clone(), neighbor.clone(), neighbor]);
    let removed: v1::NeighborRemoveRequest =
        NeighborRemove { port: vhf(), address: id("N0CALL") }.into();
    assert_eq!(recorder.neighbors_removed(), [removed.clone(), removed.clone(), removed]);
}

#[tokio::test]
async fn siocaddrt_for_a_netrom_neighbor_adds_it_with_its_quality_and_a_node_is_eopnotsupp() {
    let (lsockemud, recorder) = with_neighbor_table().await;
    let (socket, _) = lsockemud.made(AF_NETROM, SOCK_SEQPACKET, 0).await;
    let neighbor_added = ioctl(SIOCADDRT, nr_route(NETROM_NEIGH, 192));
    assert_eq!(lsockemud.call(&socket, neighbor_added).await, done(&[]));
    let node = ioctl(SIOCADDRT, nr_route(NETROM_NODE, 192));
    assert_eq!(lsockemud.call(&socket, node).await, failed(libc::EOPNOTSUPP));
    let settings = NeighborSettings { quality: Quality::new(192), inp3: false };
    let expected = Neighbor { netrom: Some(settings), ..neighbor("N0CALL", &["G4KLX"]) };
    assert_eq!(recorder.neighbors_added(), [added(expected)]);
}

#[tokio::test]
async fn siocaddrt_on_a_rose_socket_adds_the_neighbor_and_the_route_and_siocrsclrrt_removes_it() {
    let (lsockemud, recorder) = with_neighbor_table().await;
    recorder.routes_as(Routes::default());
    let (socket, _) = lsockemud.made(AF_ROSE, SOCK_SEQPACKET, 0).await;
    assert_eq!(lsockemud.call(&socket, ioctl(SIOCADDRT, rose_route())).await, done(&[]));
    assert_eq!(recorder.neighbors_added(), [added(neighbor("G4KLX", &["N0CALL"]))]);
    let route_added = v1::RouteAddRequest { rose: Some(RouteEntry::from(route_to_far()).into()) };
    assert_eq!(recorder.routes_added(), [route_added]);
    assert_eq!(lsockemud.call(&socket, ioctl(SIOCRSCLRRT, Vec::new())).await, done(&[]));
    let route_removed: v1::RouteRemoveRequest = RouteRemove::Rose(route_to_far()).into();
    assert_eq!(recorder.routes_removed(), [route_removed]);
    let deleted = lsockemud.call(&socket, ioctl(SIOCDELRT, rose_route())).await;
    assert_eq!(deleted, failed(libc::EINVAL));
}

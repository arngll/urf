// SPDX-License-Identifier: ISC

use std::net::Ipv4Addr;

use bytes::Bytes;
use proptest::prelude::*;
use urf_protocol::ax25::Pid;
use urf_protocol::netrom::Opcode;

use super::Layer3;
use crate::codec::netrom::frame::Frame;
use crate::codec::netrom::header::{NetworkHeader, TransportHeader};
use crate::codec::netrom::nodes::{Nodes, NodesEntry};
use crate::codec::rose::packet::{Lci, Packet, PacketBody};
use crate::codec::strategy;
use crate::types::netrom::Alias;
use crate::types::netrom::routing::Quality;
use crate::types::station::testing::id;
use crate::types::{arp, ip};

#[test]
fn a_net_rom_frame_is_a_circuits_or_a_nodes_broadcast_by_its_first_byte() {
    let network = NetworkHeader::new(id("G8BPQ").into(), id("W1AW").into(), 7);
    let transport = TransportHeader::new(1, 2, 3, 5, Opcode::Information);
    let frame = Frame::new(network, &transport, b"data");
    assert_eq!(Layer3::read(Pid::NetRom, &frame.encode()), Some(Layer3::Netrom(frame)));
    let nodes = Nodes {
        alias: Alias::new("#SEA").unwrap(),
        entries: vec![NodesEntry {
            destination: id("VK2DOT"),
            alias: Alias::new("VK2NOD").unwrap(),
            best_neighbor: id("G8BPQ"),
            quality: Quality::new(180),
        }],
    };
    assert_eq!(Layer3::read(Pid::NetRom, &nodes.encode()), Some(Layer3::Nodes(nodes)));
}

#[test]
fn a_rose_packet_is_read_under_its_pid() {
    let data = PacketBody::Diagnostic { code: 9 };
    let packet = Packet { lci: Lci::try_from(5).unwrap(), body: data };
    assert_eq!(Layer3::read(Pid::X25Plp, &packet.encode()), Some(Layer3::Rose(packet)));
}

#[test]
fn an_ip_datagram_and_an_arp_packet_are_read_to_their_headers() {
    let datagram =
        [0x45, 0, 0, 40, 0, 0, 0, 0, 64, 6, 0, 0, 44, 88, 1, 1, 44, 88, 2, 2, 0, 23, 4, 210];
    let header = ip::Header {
        src: Ipv4Addr::new(44, 88, 1, 1),
        dst: Ipv4Addr::new(44, 88, 2, 2),
        protocol: 6,
        length: 40,
        ports: Some(ip::Ports { src: 23, dst: 1234 }),
    };
    assert_eq!(Layer3::read(Pid::ArpaInternet, &datagram), Some(Layer3::Ip(header)));
    let mut request = vec![0, 3, 0, 0xCC, 7, 4, 0, 1];
    request.extend([0xAE, 0x62, 0x82, 0xAE, 0x40, 0x40, 0x60, 44, 88, 1, 1]);
    request.extend([0, 0, 0, 0, 0, 0, 0, 44, 88, 2, 2]);
    let packet = arp::Packet {
        operation: arp::Operation::Request,
        sender_hardware: id("W1AW"),
        sender: Ipv4Addr::new(44, 88, 1, 1),
        target_hardware: None,
        target: Ipv4Addr::new(44, 88, 2, 2),
    };
    assert_eq!(Layer3::read(Pid::ArpaAddress, &request), Some(Layer3::Arp(packet)));
}

#[test]
fn text_and_what_does_not_parse_have_no_layer_3() {
    assert_eq!(Layer3::read(Pid::NoLayer3, b"hello"), None);
    for pid in [Pid::NetRom, Pid::X25Plp, Pid::ArpaInternet, Pid::ArpaAddress] {
        assert_eq!(Layer3::read(pid, &Bytes::new()), None, "{pid:?}");
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(strategy::CASES))]

    #[test]
    fn any_bytes_under_any_pid_are_read_or_are_not(
        pid in any::<u8>(),
        bytes in prop::collection::vec(any::<u8>(), 0..300),
    ) {
        let _ = format!("{:?}", Layer3::read(Pid::from(pid), &bytes));
    }
}

// SPDX-License-Identifier: ISC

use bytes::Bytes;
use proptest::prelude::*;
use urf_protocol::netrom::Opcode;
use urf_protocol::seq::{Mod8, Seq};

use crate::netrom::Alias;
use crate::netrom::codec::frame::Frame;
use crate::netrom::codec::header::{
    CircuitT1, ConnectRequestInfo, NetworkHeader, NodeAddress, TransportHeader,
};
use crate::netrom::codec::nodes::{Nodes, NodesEntry};
use crate::netrom::routing::Quality;
use crate::rose::codec::facility::{Facilities, Failed, MAX_DIGIS, Party};
use crate::rose::codec::packet::{
    Cause, InterruptData, Lci, Packet, PacketBody, ResetCause, RestartCause,
};
use crate::rose::testing::rose_address;
use crate::station;

/// A node's address in a NET/ROM header.
pub(crate) fn node_address() -> impl Strategy<Value = NodeAddress> {
    any::<station::Id>().prop_map(NodeAddress::from)
}

/// An origin, a destination and a time to live.
pub(crate) fn network_header() -> impl Strategy<Value = NetworkHeader> {
    (node_address(), node_address(), any::<u8>())
        .prop_map(|(origin, destination, ttl)| NetworkHeader::new(origin, destination, ttl))
}

fn opcode() -> impl Strategy<Value = Opcode> {
    prop::sample::select(vec![
        Opcode::Datagram,
        Opcode::ConnectRequest,
        Opcode::ConnectAck,
        Opcode::DisconnectRequest,
        Opcode::DisconnectAck,
        Opcode::Information,
        Opcode::InformationAck,
    ])
}

/// Any circuit, sequence numbers, opcode and flags.
pub(crate) fn transport_header() -> impl Strategy<Value = TransportHeader> {
    (any::<[u8; 4]>(), opcode(), any::<[bool; 3]>()).prop_map(
        |([index, id, tx, rx], opcode, [more, nak, choke])| {
            TransportHeader::new(index, id, tx, rx, opcode).with_flags(more, nak, choke)
        },
    )
}

/// A connect request's window, user and node, and the T1 a BPQ node
/// adds, or none.
pub(crate) fn connect_request() -> impl Strategy<Value = ConnectRequestInfo> {
    (
        any::<u8>(),
        any::<station::Id>(),
        any::<station::Id>(),
        proptest::option::of(
            (0..=0x0FFFu16)
                .prop_map(|seconds| CircuitT1::new(seconds).expect("twelve bits of seconds")),
        ),
    )
        .prop_map(|(window, user, node, t1)| ConnectRequestInfo { window, user, node, t1 })
}

/// A NET/ROM frame: both headers and any payload.
pub(crate) fn netrom_frame() -> impl Strategy<Value = Frame> {
    (network_header(), transport_header(), prop::collection::vec(any::<u8>(), 0..236))
        .prop_map(|(network, transport, info)| Frame::new(network, &transport, &info))
}

/// A NODES destination.
pub(crate) fn nodes_entry() -> impl Strategy<Value = NodesEntry> {
    (any::<station::Id>(), any::<Alias>(), any::<station::Id>(), any::<u8>()).prop_map(
        |(destination, alias, best_neighbor, quality)| NodesEntry {
            destination,
            alias,
            best_neighbor,
            quality: Quality::new(quality),
        },
    )
}

/// A NODES broadcast.
pub(crate) fn nodes() -> impl Strategy<Value = Nodes> {
    (any::<Alias>(), prop::collection::vec(nodes_entry(), 0..12))
        .prop_map(|(alias, entries)| Nodes { alias, entries })
}

fn lci() -> impl Strategy<Value = Lci> {
    (0u16..=0x0FFF).prop_map(|value| Lci::try_from(value).expect("twelve bits"))
}

fn three_bits() -> impl Strategy<Value = Seq<Mod8>> {
    (0u8..8).prop_map(|value| Seq::wrapping(value, Mod8))
}

/// Any packet body, as the parser gives one back.
fn packet_body() -> impl Strategy<Value = PacketBody> {
    let bytes = || prop::collection::vec(any::<u8>(), 0..64).prop_map(Bytes::from);
    prop_oneof![
        (rose_address(), rose_address(), bytes()).prop_map(|(dest, src, facilities)| {
            PacketBody::CallRequest { dest, src, facilities }
        }),
        Just(PacketBody::CallAccepted),
        (any::<u8>(), any::<u8>(), bytes()).prop_map(|(cause, diagnostic, facilities)| {
            PacketBody::ClearRequest { cause: Cause::from(cause), diagnostic, facilities }
        }),
        Just(PacketBody::ClearConfirmation),
        (any::<u8>(), any::<u8>()).prop_map(|(cause, diagnostic)| PacketBody::ResetRequest {
            cause: ResetCause::from(cause),
            diagnostic,
        }),
        Just(PacketBody::ResetConfirmation),
        (any::<u8>(), any::<u8>()).prop_map(|(cause, diagnostic)| PacketBody::RestartRequest {
            cause: RestartCause::from(cause),
            diagnostic,
        }),
        Just(PacketBody::RestartConfirmation),
        (any::<u8>(), bytes())
            .prop_map(|(code, explanation)| PacketBody::Diagnostic { code, explanation }),
        prop::collection::vec(any::<u8>(), 1..=32).prop_map(|data| PacketBody::Interrupt {
            data: InterruptData::new(Bytes::from(data)).expect("one to thirty-two octets"),
        }),
        Just(PacketBody::InterruptConfirmation),
        (three_bits(), three_bits(), any::<bool>(), any::<bool>(), bytes())
            .prop_map(|(ns, nr, q, more, data)| PacketBody::Data { ns, nr, q, more, data }),
        three_bits().prop_map(|nr| PacketBody::Rr { nr }),
        three_bits().prop_map(|nr| PacketBody::Rnr { nr }),
        three_bits().prop_map(|nr| PacketBody::Rej { nr }),
    ]
}

/// A packet on any logical channel.
pub(crate) fn rose_packet() -> impl Strategy<Value = Packet> {
    (lci(), packet_body()).prop_map(|(lci, body)| Packet { lci, body })
}

fn party() -> impl Strategy<Value = Party> {
    let digis = prop::collection::vec(any::<station::Id>(), 0..=MAX_DIGIS);
    (rose_address(), prop::option::of(any::<station::Id>()), digis)
        .prop_map(|(address, call, digis)| Party { address, call, digis })
}

/// Facilities naming both parties, and perhaps a random number and a
/// failed station.
pub(crate) fn facilities() -> impl Strategy<Value = Facilities> {
    (
        party(),
        party(),
        prop::option::of(any::<u16>()),
        prop::option::of((any::<station::Id>(), rose_address())),
    )
        .prop_map(|(called, calling, rand, failed)| Facilities {
            called,
            calling,
            rand,
            failed: failed.map(|(call, address)| Failed { call, address }),
        })
}

pub(crate) fn sealed(src: &str, dst: &str, hop_limit: u8, message: &[u8]) -> Vec<u8> {
    let at = |text: &str| text.parse::<std::net::Ipv6Addr>().unwrap();
    let (src, dst) = (at(src).octets(), at(dst).octets());
    let length = u32::try_from(message.len()).unwrap().to_be_bytes();
    let mut summed = [&src[..], &dst[..], &length[..], &[0, 0, 0, 58], message].concat();
    if summed.len() % 2 == 1 {
        summed.push(0);
    }
    let mut sum: u32 = summed.chunks(2).map(|w| u32::from(w[0]) << 8 | u32::from(w[1])).sum();
    while sum > 0xFFFF {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    let mut message = message.to_vec();
    message[2..4].copy_from_slice(&(!(sum as u16)).to_be_bytes());
    let payload = u16::try_from(message.len()).unwrap().to_be_bytes();
    [&[0x60, 0, 0, 0, payload[0], payload[1], 58, hop_limit][..], &src, &dst, &message].concat()
}

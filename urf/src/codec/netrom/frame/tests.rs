// SPDX-License-Identifier: ISC

use super::*;
use crate::codec::netrom::header::{Family, NodeAddress};
use crate::types::station;
use urf_protocol::netrom::Opcode;

fn node(call: &str) -> NodeAddress {
    NodeAddress::from(station::Id::try_from(call).unwrap())
}

#[test]
fn a_frame_splits_at_fifteen_and_five_and_roundtrips() {
    let transport = TransportHeader::new(1, 2, 3, 4, Opcode::Information);
    let frame =
        Frame::new(NetworkHeader::new(node("N7LEM"), node("NJ7P"), 7), &transport, b"hello");
    let bytes = frame.encode();
    assert_eq!(bytes.len(), 25);
    assert_eq!(&bytes[15..20], &transport.encode());
    assert_eq!(&bytes[20..], b"hello");
    assert_eq!(Frame::parse(&bytes).unwrap(), frame);
    assert_eq!(frame.info(), b"hello");
    assert_eq!(frame.transport(), Ok((transport, Bytes::from_static(b"hello"))));
    assert_eq!(Frame::parse(&bytes[..19]), Err(Error::TooShort(19)));
}

#[test]
fn forwarding_takes_a_hop_and_stops_at_none_left() {
    let at = |ttl: u8| {
        Frame::new(
            NetworkHeader::new(node("N7LEM"), node("NJ7P"), ttl),
            &TransportHeader::datagram(Family::NRR, 0, 0),
            b"",
        )
    };
    assert_eq!(at(7).forwarded().map(|f| f.network.ttl()), Some(6));
    assert_eq!(at(2).forwarded().map(|f| f.network.ttl()), Some(1));
    assert_eq!(at(1).forwarded(), None, "the last hop was this one");
    assert_eq!(at(0).forwarded(), None);
}

#[test]
fn layer_three_carries_a_transport_it_does_not_read_byte_for_byte() {
    let mut bytes = NetworkHeader::new(node("N7LEM"), node("W1AW"), 5).encode().to_vec();
    bytes.extend_from_slice(&[5, 9, 0x57, 0x00, 0x08, 0xde, 0xad]);
    let frame = Frame::parse(&bytes).expect("a layer-3 frame");
    assert_eq!(frame.network.ttl(), 5);
    assert_eq!(frame.encode(), bytes);
    assert_eq!(frame.info(), &[0xde, 0xad]);
    assert_eq!(frame.transport(), Err(Error::ServiceByNumber { service: 0x57 }));
    let forwarded = frame.forwarded().expect("hops left");
    bytes[14] = 4;
    assert_eq!(forwarded.encode(), bytes);
    bytes[13] &= !0x01;
    let forwarded = Frame::parse(&bytes).expect("a layer-3 frame").forwarded().expect("hops left");
    bytes[13] |= 0x01;
    bytes[14] = 3;
    assert_eq!(forwarded.encode(), bytes);
    bytes[19] = 0x0f;
    assert_eq!(
        Frame::parse(&bytes).expect("a layer-3 frame").transport(),
        Err(Error::UnknownOpcode(0x0f))
    );
}

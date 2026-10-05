// SPDX-License-Identifier: ISC

use super::*;
use crate::netrom::header::{Family, NodeAddress, Opcode};
use crate::station;

fn node(call: &str) -> NodeAddress {
    NodeAddress::from(station::Id::try_from(call).unwrap())
}

#[test]
fn a_frame_splits_at_fifteen_and_five_and_roundtrips() {
    let frame = Frame {
        network: NetworkHeader::new(node("N7LEM"), node("NJ7P"), 7),
        transport: TransportHeader::new(1, 2, 3, 4, Opcode::Information),
        info: Bytes::from_static(b"hello"),
    };
    let bytes = frame.encode();
    assert_eq!(bytes.len(), 25);
    assert_eq!(&bytes[20..], b"hello");
    assert_eq!(Frame::parse(&bytes).unwrap(), frame);
    assert_eq!(Frame::parse(&bytes[..19]), Err(Error::TooShort(19)));
}

#[test]
fn forwarding_takes_a_hop_and_stops_at_none_left() {
    let at = |ttl: u8| Frame {
        network: NetworkHeader::new(node("N7LEM"), node("NJ7P"), ttl),
        transport: TransportHeader::datagram(Family::NRR, 0, 0),
        info: Bytes::new(),
    };
    assert_eq!(at(7).forwarded().map(|f| f.network.ttl()), Some(6));
    assert_eq!(at(2).forwarded().map(|f| f.network.ttl()), Some(1));
    assert_eq!(at(1).forwarded(), None, "the last hop was this one");
    assert_eq!(at(0).forwarded(), None);
}

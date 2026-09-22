// SPDX-License-Identifier: MIT

//! A NET/ROM frame as it sits in an AX.25 I-frame under PID 0xCF: the
//! network header, the transport header, and what follows.
//!
//! Forwarding is the network header's business: a hop decrements the
//! time to live, and a frame that has none left is not forwarded.

use bytes::Bytes;

use super::header::{Error, NetworkHeader, TransportHeader};

/// A NET/ROM frame, split at 15 + 5 bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    /// The network header: origin, destination, time to live.
    pub network: NetworkHeader,
    /// The transport header: the circuit and the opcode.
    pub transport: TransportHeader,
    /// Everything after the headers: a connect request's information,
    /// a circuit's data, a datagram's body.
    pub info: Bytes,
}

impl Frame {
    /// The bytes of an I-frame's information field, as a frame.
    pub fn parse(payload: &[u8]) -> Result<Self, Error> {
        let too_short = || Error::TooShort(payload.len());
        let (network, rest) = payload.split_first_chunk::<15>().ok_or_else(too_short)?;
        let (transport, info) = rest.split_first_chunk::<5>().ok_or_else(too_short)?;
        Ok(Self {
            network: NetworkHeader::parse(network)?,
            transport: TransportHeader::parse(transport)?,
            info: Bytes::copy_from_slice(info),
        })
    }

    /// The frame as an I-frame's information field.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(20 + self.info.len());
        out.extend_from_slice(&self.network.encode());
        out.extend_from_slice(&self.transport.encode());
        out.extend_from_slice(&self.info);
        out
    }

    /// The frame as the next hop should get it, one hop older; `None`
    /// when it has no hops left and is not forwarded.
    pub fn forwarded(mut self) -> Option<Self> {
        let ttl = self.network.ttl().checked_sub(1)?;
        if ttl == 0 {
            return None;
        }
        self.network = NetworkHeader::new(self.network.origin(), self.network.destination(), ttl);
        Some(self)
    }
}

#[cfg(test)]
mod tests {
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
}

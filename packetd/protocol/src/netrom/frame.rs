// SPDX-License-Identifier: MIT

//! A NET/ROM frame as it sits in an AX.25 I-frame under PID 0xCF: the
//! network header, the transport header, and what follows.
//!
//! Forwarding is the network header's business: a hop decrements the
//! time to live, and a frame that has none left is not forwarded.

use bytes::Bytes;
use winnow::prelude::*;
use winnow::token;

use super::header::{Error, NetworkHeader, TransportHeader};
use crate::wire::Input;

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
        (NetworkHeader::parser, TransportHeader::parser, token::rest)
            .map(|(network, transport, info)| Self {
                network,
                transport,
                info: Bytes::copy_from_slice(info),
            })
            .parse_next(&mut Input::new(payload))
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
mod tests;

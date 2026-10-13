// SPDX-License-Identifier: ISC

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
    payload: Bytes,
}

const TRANSPORT_HEADER_LEN: usize = 5;

impl Frame {
    pub fn new(network: NetworkHeader, transport: &TransportHeader, info: &[u8]) -> Self {
        let mut payload = Vec::with_capacity(TRANSPORT_HEADER_LEN + info.len());
        payload.extend_from_slice(&transport.encode());
        payload.extend_from_slice(info);
        Self {
            network,
            payload: Bytes::from(payload),
        }
    }

    /// The bytes of an I-frame's information field, as a frame.
    pub fn parse(payload: &[u8]) -> Result<Self, Error> {
        (
            NetworkHeader::parser,
            (token::take(TRANSPORT_HEADER_LEN), token::rest).take(),
        )
            .map(|(network, payload)| Self {
                network,
                payload: Bytes::copy_from_slice(payload),
            })
            .parse_next(&mut Input::new(payload))
    }

    pub fn transport(&self) -> Result<(TransportHeader, Bytes), Error> {
        let header = TransportHeader::parse(&self.payload)?;
        Ok((header, self.payload.slice(TRANSPORT_HEADER_LEN..)))
    }

    pub fn info(&self) -> &[u8] {
        &self.payload[TRANSPORT_HEADER_LEN..]
    }

    /// The frame as an I-frame's information field.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(15 + self.payload.len());
        out.extend_from_slice(&self.network.encode());
        out.extend_from_slice(&self.payload);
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

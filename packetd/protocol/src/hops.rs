// SPDX-License-Identifier: ISC

use std::fmt;

use urf::arngll::{Address, HamAddr};
use urf::station::Id;

use crate::LinkFrame;
use crate::arngll::Direction;
use crate::arngll::relay::Ack;
use crate::ax25::n_n;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Hop {
    Ax25(Id),
    Arngll(Address),
}

impl fmt::Display for Hop {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ax25(id) => id.fmt(f),
            Self::Arngll(address) => write!(f, "ARNGLL station {address}"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    Station(Hop),
    Group(HamAddr),
    SenderOf(u16),
}

impl LinkFrame {
    pub fn next_hop(&self) -> Next {
        let info = match self {
            Self::Ax25(frame) => return Next::Station(Hop::Ax25(frame.path().next_hop())),
            Self::Arngll(info, _) => info,
        };
        if let Some(ack) = Ack::heard(info) {
            return Next::SenderOf(ack.acs);
        }
        let next = match info.relay() {
            Some((relay, Direction::Inbound)) => relay,
            Some((_, Direction::Outbound)) | None => info.dst(),
        };
        Address::of(next).map_or(Next::Group(next), |address| Next::Station(Hop::Arngll(address)))
    }

    pub fn sent_by(&self) -> Option<Hop> {
        match self {
            Self::Ax25(frame) => n_n::transmitter(frame.path()).map(Hop::Ax25),
            Self::Arngll(info, _) => {
                let sender = match info.relay() {
                    Some((relay, Direction::Outbound)) => relay,
                    Some((_, Direction::Inbound)) | None => info.src(),
                };
                Address::of(sender).map(Hop::Arngll)
            }
        }
    }

    pub fn handled_by(&self) -> Vec<Hop> {
        match self {
            Self::Ax25(frame) => {
                let path = frame.path();
                let repeaters = path.hops().filter(|&(_, repeated)| repeated).map(|(id, _)| id);
                std::iter::once(*path.src_id()).chain(repeaters).map(Hop::Ax25).collect()
            }
            Self::Arngll(info, _) => {
                let relay = match info.relay() {
                    Some((relay, Direction::Outbound)) => Some(relay),
                    Some((_, Direction::Inbound)) | None => None,
                };
                std::iter::once(info.src())
                    .chain(relay)
                    .filter_map(Address::of)
                    .map(Hop::Arngll)
                    .collect()
            }
        }
    }

    pub fn asks_for(&self, raw: &[u8]) -> Option<u16> {
        match self {
            Self::Ax25(_) => None,
            Self::Arngll(info, _) => Ack::to_await(info, raw).map(|ack| ack.acs),
        }
    }
}

#[cfg(test)]
mod tests;

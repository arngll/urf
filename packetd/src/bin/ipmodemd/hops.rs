// SPDX-License-Identifier: ISC

use std::fmt;

use protocol::LinkFrame;
use protocol::arngll::Direction;
use protocol::arngll::relay::Ack;
use urf::arngll;
use urf::station::{Id, Pattern};
use urf_protocol::ax25::UnnumberedKind;

use super::routes::NotSent;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Hop {
    Ax25(Id),
    Arngll(arngll::Address),
}

impl Hop {
    pub(crate) fn route_names(self) -> Option<[Pattern; 2]> {
        match self {
            Self::Ax25(id) => Some([id.into(), Pattern { callsign: id.callsign(), ssid: None }]),
            Self::Arngll(_) => None,
        }
    }
}

impl fmt::Display for Hop {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ax25(id) => id.fmt(f),
            Self::Arngll(address) => write!(f, "ARNGLL station {address}"),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Broadcast {
    pub(crate) names: Vec<Pattern>,
    pub(crate) arngll: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum To {
    Next(Hop),
    Every,
    SenderOf(u16),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Frame<'a> {
    raw: &'a [u8],
    link: LinkFrame,
}

impl<'a> Frame<'a> {
    pub(crate) fn parse(raw: &'a [u8]) -> Option<Self> {
        protocol::classify(raw).ok().map(|link| Self { raw, link })
    }

    pub(crate) fn asks_for(&self) -> Option<u16> {
        match &self.link {
            LinkFrame::Ax25(_) => None,
            LinkFrame::Arngll(info, _) => Ack::to_await(info, self.raw).map(|ack| ack.acs),
        }
    }

    pub(crate) fn handled_by(&self) -> Vec<Hop> {
        match &self.link {
            LinkFrame::Ax25(frame) => {
                let path = frame.path();
                let repeaters = path.hops().filter(|&(_, repeated)| repeated).map(|(id, _)| id);
                std::iter::once(*path.src_id()).chain(repeaters).map(Hop::Ax25).collect()
            }
            LinkFrame::Arngll(info, _) => {
                let relay = match info.relay() {
                    Some((relay, Direction::Outbound)) => Some(relay),
                    Some((_, Direction::Inbound)) | None => None,
                };
                std::iter::once(info.src())
                    .chain(relay)
                    .filter_map(arngll::Address::of)
                    .map(Hop::Arngll)
                    .collect()
            }
        }
    }

    pub(crate) fn goes_to(&self, broadcast: &Broadcast) -> Result<To, NotSent> {
        match &self.link {
            LinkFrame::Ax25(frame) => {
                let next = frame.path().next_hop();
                let is_ui = frame.unnumbered() == Some(UnnumberedKind::Ui);
                if is_ui && broadcast.names.iter().any(|name| name.matches(&next)) {
                    return Ok(To::Every);
                }
                Ok(To::Next(Hop::Ax25(next)))
            }
            LinkFrame::Arngll(info, _) => {
                if let Some(ack) = Ack::heard(info) {
                    return Ok(To::SenderOf(ack.acs));
                }
                let next = match info.relay() {
                    Some((relay, Direction::Inbound)) => relay,
                    Some((_, Direction::Outbound)) | None => info.dst(),
                };
                match arngll::Address::of(next) {
                    Some(address) => Ok(To::Next(Hop::Arngll(address))),
                    None if broadcast.arngll => Ok(To::Every),
                    None => Err(NotSent::Group(next)),
                }
            }
        }
    }
}

#[cfg(test)]
#[path = "hops/tests.rs"]
mod tests;

// SPDX-License-Identifier: ISC

use std::collections::HashMap;
use std::fmt;
use std::str::FromStr;
use std::time::Instant;

use protocol::heard;
use protocol::hops::Hop;
use urf::arngll::HamAddr;
use urf::station::{self, Callsign, Id, Pattern};

use super::broadcast_line::{Broadcast, To};

const MOST_LEARNED: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Station {
    Any,
    Named(Pattern),
}

impl FromStr for Station {
    type Err = station::Error;

    fn from_str(text: &str) -> Result<Self, station::Error> {
        if text == "*" {
            return Ok(Self::Any);
        }
        pattern(text).map(Self::Named)
    }
}

pub(crate) fn pattern(text: &str) -> Result<Pattern, station::Error> {
    if text.contains('-') {
        return Ok(text.parse::<Id>()?.into());
    }
    Ok(Pattern { callsign: text.parse::<Callsign>()?, ssid: None })
}

pub(crate) fn names_of(hop: Hop) -> Vec<Pattern> {
    match hop {
        Hop::Ax25(id) => vec![id.into(), Pattern { callsign: id.callsign(), ssid: None }],
        Hop::Arngll(_) => Vec::new(),
    }
}

impl fmt::Display for Station {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Any => f.write_str("*"),
            Self::Named(Pattern { callsign, ssid: None }) => callsign.fmt(f),
            Self::Named(Pattern { callsign, ssid: Some(ssid) }) => {
                write!(f, "{callsign}-{}", u8::from(*ssid))
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(crate) enum NotSent {
    #[error("no route names {0} and it has not been heard")]
    Unknown(Hop),
    #[error("the frame is neither AX.25 nor ARNGLL, so the station it is for is not known")]
    Unreadable,
    #[error(
        "the frame is for the ARNGLL group {0}, and the channel's broadcast line does not say \
         arngll=#true"
    )]
    Group(HamAddr),
    #[error("no frame has been heard that asks for the ARNGLL acknowledgment {0:04X}")]
    Unasked(u16),
}

#[derive(Debug)]
pub(crate) struct Routes<A> {
    routes: HashMap<Station, A>,
    broadcast: Broadcast,
    learned: heard::Table<Hop, A>,
    asked: heard::Table<u16, A>,
    addresses: Vec<A>,
}

impl<A: Copy + Eq> Routes<A> {
    pub(crate) fn new(
        routes: impl IntoIterator<Item = (Station, A)>,
        broadcast: Broadcast,
    ) -> Self {
        let mut this = Self {
            routes: HashMap::new(),
            broadcast,
            learned: heard::Table::holding(MOST_LEARNED),
            asked: heard::Table::holding(MOST_LEARNED),
            addresses: Vec::new(),
        };
        for (station, address) in routes {
            this.routes.insert(station, address);
            this.add(address);
        }
        this
    }

    pub(crate) fn has_route(&self, station: Station, address: A) -> bool {
        self.routes.get(&station) == Some(&address)
    }

    pub(crate) fn add(&mut self, address: A) {
        if !self.addresses.contains(&address) {
            self.addresses.push(address);
        }
    }

    pub(crate) fn forget(&mut self, address: A) {
        self.addresses.retain(|known| *known != address);
        self.learned.forget_value(&address);
        self.asked.forget_value(&address);
    }

    pub(crate) fn heard(&mut self, raw: &[u8], from: A, now: Instant) {
        self.forget_silent(now);
        let Ok(frame) = protocol::classify(raw) else { return };
        if let Some(acknowledgment) = frame.asks_for(raw) {
            self.asked.heard(acknowledgment, from, now);
        }
        for hop in frame.handled_by() {
            if self.named(hop).is_none() {
                self.learned.heard(hop, from, now);
            }
        }
    }

    pub(crate) fn addresses_for(&mut self, frame: &[u8], now: Instant) -> Result<Vec<A>, NotSent> {
        self.forget_silent(now);
        let frame = protocol::classify(frame).map_err(|_| NotSent::Unreadable)?;
        let next = match self.broadcast.goes_to(&frame)? {
            To::Every => return Ok(self.addresses.clone()),
            To::SenderOf(acknowledged) => {
                let sender = self.asked.take(&acknowledged);
                return sender.map(|at| vec![at]).ok_or(NotSent::Unasked(acknowledged));
            }
            To::Next(next) => next,
        };
        self.named(next)
            .or_else(|| self.learned.get(&next).copied())
            .map(|address| vec![address])
            .ok_or(NotSent::Unknown(next))
    }

    fn forget_silent(&mut self, now: Instant) {
        self.learned.forget_silent(now);
        self.asked.forget_silent(now);
    }

    fn named(&self, hop: Hop) -> Option<A> {
        let mut names = names_of(hop).into_iter().map(Station::Named);
        names.find_map(|name| self.routes.get(&name)).copied()
    }
}

#[cfg(test)]
#[path = "routes/tests.rs"]
mod tests;

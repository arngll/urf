// SPDX-License-Identifier: ISC

use std::collections::HashMap;
use std::fmt;
use std::str::FromStr;

use tokio::time::Instant;
use urf::ax25::codec::Addressed;
use urf::station::{self, Callsign, Id, Pattern};

use super::heard;

const MOST_LEARNED: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
        if text.contains('-') {
            return Ok(Self::Named(text.parse::<Id>()?.into()));
        }
        Ok(Self::Named(Pattern { callsign: text.parse::<Callsign>()?, ssid: None }))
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

#[derive(Debug)]
pub(crate) struct Routes<A> {
    named: HashMap<Pattern, A>,
    learned: heard::Table<Id, A>,
    addresses: Vec<A>,
}

impl<A: Copy + Eq> Routes<A> {
    pub(crate) fn new(routes: impl IntoIterator<Item = (Station, A)>) -> Self {
        let learned = heard::Table::holding(MOST_LEARNED);
        let mut this = Self { named: HashMap::new(), learned, addresses: Vec::new() };
        for (station, address) in routes {
            if let Station::Named(pattern) = station {
                this.named.insert(pattern, address);
            }
            this.add(address);
        }
        this
    }

    pub(crate) fn add(&mut self, address: A) {
        if !self.addresses.contains(&address) {
            self.addresses.push(address);
        }
    }

    pub(crate) fn forget(&mut self, address: A) {
        self.addresses.retain(|known| *known != address);
        self.learned.forget_value(&address);
    }

    pub(crate) fn heard(&mut self, frame: &[u8], from: A, now: Instant) {
        self.learned.forget_silent(now);
        let Ok(frame) = Addressed::parse(frame) else { return };
        let path = frame.path();
        let repeaters = path.hops().filter(|&(_, repeated)| repeated).map(|(id, _)| id);
        for id in std::iter::once(*path.src_id()).chain(repeaters) {
            if self.named(id).is_none() {
                self.learned.heard(id, from, now);
            }
        }
    }

    pub(crate) fn addresses_for(&mut self, frame: &[u8], now: Instant) -> Vec<A> {
        self.learned.forget_silent(now);
        let next = Addressed::parse(frame).ok().map(|frame| frame.path().next_hop());
        let known = next.and_then(|id| self.named(id).or_else(|| self.learned.get(&id).copied()));
        match known {
            Some(address) => vec![address],
            None => self.addresses.clone(),
        }
    }

    fn named(&self, id: Id) -> Option<A> {
        let every_ssid = Pattern { callsign: id.callsign(), ssid: None };
        self.named.get(&id.into()).or_else(|| self.named.get(&every_ssid)).copied()
    }
}

#[cfg(test)]
#[path = "routes/tests.rs"]
mod tests;

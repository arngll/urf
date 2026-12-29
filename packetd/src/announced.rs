// SPDX-License-Identifier: ISC

use std::collections::HashMap;
use std::time::{Duration, Instant};

use protocol::arngll::beacon::PhyMtu;
use urf::arngll::HamAddr;

pub(crate) const HOLDS_FOR: Duration = Duration::from_secs(60 * 60);
pub(crate) const MOST_STATIONS: usize = 64;

#[derive(Debug, Default)]
pub(crate) struct Mtus {
    by_station: HashMap<HamAddr, (PhyMtu, Instant)>,
}

impl Mtus {
    pub(crate) fn heard(&mut self, from: HamAddr, mtu: Option<PhyMtu>, now: Instant) {
        self.lapse(now);
        self.by_station.remove(&from);
        if let Some(mtu) = mtu
            && self.by_station.len() < MOST_STATIONS
        {
            self.by_station.insert(from, (mtu, now));
        }
    }

    pub(crate) fn lapse(&mut self, now: Instant) {
        self.by_station.retain(|_, (_, heard)| now.duration_since(*heard) < HOLDS_FOR);
    }

    pub(crate) fn smallest(&self) -> Option<PhyMtu> {
        self.by_station.values().map(|(mtu, _)| *mtu).min()
    }
}

#[cfg(test)]
mod tests;

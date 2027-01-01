// SPDX-License-Identifier: ISC

use std::fmt;

use crate::station::{Callsign, Id, SsidRange};

pub mod codec;
#[cfg(feature = "packet-api")]
pub mod wire;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rules {
    Strict,
    Relaxed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Addresses {
    pub callsign: Callsign,
    pub ssids: SsidRange,
}

impl Addresses {
    pub fn lowest(self) -> Id {
        Id::new(self.callsign, self.ssids.lowest())
    }

    pub fn contains(self, address: Id) -> bool {
        address.callsign() == self.callsign && self.ssids.contains(address.ssid())
    }
}

impl fmt::Display for Addresses {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [lowest, highest] = [self.ssids.lowest(), self.ssids.highest()].map(u8::from);
        write!(f, "{} {lowest}-{highest}", self.callsign)
    }
}

// SPDX-License-Identifier: ISC

use crate::callsign::Callsign;
use crate::station;

pub const MAX_HOPS: u8 = 7;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Trace,
    Flood,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Alias {
    name: Callsign,
    hops: u8,
    kind: Kind,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Name(#[from] station::ParseError),
    #[error("{0} leaves no room for n: an n-N alias is at most 5 characters")]
    TooLong(String),
    #[error("{0} hops is out of range (1..={MAX_HOPS})")]
    Hops(u8),
}

impl Alias {
    pub fn new(name: &str, hops: u8, kind: Kind) -> Result<Self, Error> {
        let _ = (name, hops, kind);
        todo!()
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }

    pub fn passed(&self, hop: station::Id) -> Option<station::Id> {
        let _ = (hop, self.name, self.hops);
        todo!()
    }
}

#[cfg(test)]
mod tests;

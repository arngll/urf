// SPDX-License-Identifier: ISC

use urf::types::station::Callsign;
use urf::types::station::{self, Ssid};

pub const MAX_HOPS: u8 = 7;

const MAX_NAME: usize = 5;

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
    Name(#[from] station::Error),
    #[error("{0} leaves no room for n: an n-N alias is at most 5 characters")]
    TooLong(String),
    #[error("{0} hops is out of range (1..={MAX_HOPS})")]
    Hops(u8),
}

impl Alias {
    pub fn new(name: &str, hops: u8, kind: Kind) -> Result<Self, Error> {
        let name = Callsign::new(name)?;
        if name.len() > MAX_NAME {
            return Err(Error::TooLong(name.to_string()));
        }
        if !(1..=MAX_HOPS).contains(&hops) {
            return Err(Error::Hops(hops));
        }
        Ok(Self { name, hops, kind })
    }

    pub fn name(&self) -> Callsign {
        self.name
    }

    pub(crate) fn kind(&self) -> Kind {
        self.kind
    }

    pub(crate) fn passed(&self, hop: station::Id) -> Option<station::Id> {
        let call = hop.callsign();
        let (&digit, name) = call.as_bytes().split_last()?;
        let n = digit.checked_sub(b'0')?;
        let left = u8::from(hop.ssid());
        if name != self.name.as_bytes() || !(1..=n).contains(&left) || n > self.hops {
            return None;
        }
        Some(hop.with_ssid(Ssid::from_repr(left - 1)?))
    }
}

pub(crate) fn is_alias_shaped(hop: station::Id) -> bool {
    hop.callsign()
        .as_bytes()
        .last()
        .is_some_and(u8::is_ascii_digit)
}

#[cfg(test)]
mod tests;

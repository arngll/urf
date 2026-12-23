// SPDX-License-Identifier: ISC

use urf::codec::ax25::{MAX_DIGIPEATERS, Path};
use urf::codec::station::WireId;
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
    hop.callsign().as_bytes().last().is_some_and(u8::is_ascii_digit)
}

pub fn repeat(path: &mut Path, aliases: &[Alias], ours: station::Id) -> bool {
    let digipeaters = path.digipeaters_mut();
    let Some(at) = digipeaters.iter().position(|d| !d.c_or_h) else {
        return false;
    };
    let hop = digipeaters[at];
    let Some((alias, passed)) =
        aliases.iter().find_map(|alias| Some((alias, alias.passed(hop.id)?)))
    else {
        return false;
    };
    digipeaters[at] = WireId { id: passed, c_or_h: passed.ssid() == Ssid::S0, ..hop };
    if alias.kind() == Kind::Trace && digipeaters.len() < MAX_DIGIPEATERS {
        digipeaters.insert(at, WireId::new(ours, true));
    }
    true
}

pub fn transmitter(path: &Path) -> Option<station::Id> {
    if !path.digipeated() {
        return Some(*path.src_id());
    }
    let repeaters = path.hops().filter(|&(hop, repeated)| repeated && !is_alias_shaped(hop));
    repeaters.map(|(hop, _)| hop).last()
}

#[cfg(test)]
mod tests;

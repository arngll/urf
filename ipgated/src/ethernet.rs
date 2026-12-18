// SPDX-License-Identifier: ISC

#![cfg_attr(not(test), expect(dead_code))]

use std::collections::BTreeMap;

use urf::types::arngll::{self, Eui48, HamAddr};
use urf::types::{rose, station};

const ASSIGNED: u8 = 0x06;
const GROUP_BIT: u8 = 0x01;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Address(pub(crate) [u8; 6]);

impl Address {
    pub(crate) const BROADCAST: Self = Self([0xFF; 6]);

    pub(crate) fn is_group(self) -> bool {
        self.0[0] & GROUP_BIT != 0
    }
}

pub(crate) trait Station: Copy + Ord {
    fn form(self) -> Option<Eui48>;
    fn from_form(form: Eui48) -> Option<Self>;
}

impl Station for station::Id {
    fn form(self) -> Option<Eui48> {
        HamAddr::try_from_callsign(&self.to_string()).ok()?.eui48()
    }

    fn from_form(form: Eui48) -> Option<Self> {
        let id = Self::parse(&form.ham_addr()?.to_callsign()).ok()?;
        (id.form() == Some(form)).then_some(id)
    }
}

impl Station for arngll::Address {
    fn form(self) -> Option<Eui48> {
        self.ham_addr().eui48()
    }

    fn from_form(form: Eui48) -> Option<Self> {
        form.ham_addr().and_then(Self::of)
    }
}

impl Station for rose::Address {
    fn form(self) -> Option<Eui48> {
        None
    }

    fn from_form(_form: Eui48) -> Option<Self> {
        None
    }
}

#[derive(Debug)]
pub(crate) struct Addresses<S> {
    given: BTreeMap<S, Address>,
    named: BTreeMap<Address, S>,
    next: u32,
}

impl<S> Default for Addresses<S> {
    fn default() -> Self {
        Self { given: BTreeMap::new(), named: BTreeMap::new(), next: 0 }
    }
}

impl<S: Station> Addresses<S> {
    pub(crate) fn of(&mut self, station: S) -> Address {
        if let Some(form) = station.form() {
            return Address(form.octets());
        }
        if let Some(&given) = self.given.get(&station) {
            return given;
        }
        self.next += 1;
        let [_, high, middle, low] = self.next.to_be_bytes();
        let address = Address([ASSIGNED, 0, 0, high, middle, low]);
        self.given.insert(station, address);
        self.named.insert(address, station);
        address
    }

    pub(crate) fn station(&self, address: Address) -> Option<S> {
        if let Some(&station) = self.named.get(&address) {
            return Some(station);
        }
        S::from_form(Eui48::from(address.0))
    }
}

pub(crate) fn own(link: &crate::config::Link) -> Address {
    match link {
        crate::config::Link::Ax25(ax25) => Addresses::default().of(ax25.id),
        crate::config::Link::Netrom(netrom) => Addresses::default().of(netrom.id),
        crate::config::Link::Rose(rose) => Addresses::default().of(rose.address),
        crate::config::Link::Arngll(arngll) => Addresses::default().of(arngll.address),
    }
}

#[cfg(test)]
mod tests;

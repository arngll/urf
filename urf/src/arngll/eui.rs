// SPDX-License-Identifier: ISC

use super::ham_addr::{HamAddr, Kind};

const MARK: u8 = 0b010;
const MARK_BITS: u8 = 0b111;
const PADDING: [u8; 2] = [0xFF, 0xFE];
const SHORT_MOST: usize = 9;
const LONG_MOST: usize = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Eui48([u8; 6]);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Eui64([u8; 8]);

impl Eui48 {
    pub fn octets(self) -> [u8; 6] {
        self.0
    }

    pub fn ham_addr(self) -> Option<HamAddr> {
        let [first, a0, a1, b0, b1, c0] = self.0;
        let c1 = unmarked(first)?;
        let packed = HamAddr::from_chunks([be(a0, a1), be(b0, b1), be(c0, c1), 0]);
        let address = unpacked(packed, SHORT_MOST)?;
        (address.eui48() == Some(self)).then_some(address)
    }
}

impl Eui64 {
    pub fn octets(self) -> [u8; 8] {
        self.0
    }

    pub fn ham_addr(self) -> Option<HamAddr> {
        let [first, a0, a1, b0, b1, c0, c1, d0] = self.0;
        if [b0, b1] == PADDING {
            return Eui48([first, a0, a1, c0, c1, d0]).ham_addr();
        }
        let d1 = unmarked(first)?;
        let packed = HamAddr::from_chunks([be(a0, a1), be(b0, b1), be(c0, c1), be(d0, d1)]);
        let address = unpacked(packed, LONG_MOST)?;
        (address.eui64() == Some(self)).then_some(address)
    }
}

impl From<[u8; 6]> for Eui48 {
    fn from(octets: [u8; 6]) -> Self {
        Self(octets)
    }
}

impl From<[u8; 8]> for Eui64 {
    fn from(octets: [u8; 8]) -> Self {
        Self(octets)
    }
}

impl From<Eui48> for Eui64 {
    fn from(short: Eui48) -> Self {
        let [a, b, c, d, e, f] = short.0;
        let [y, z] = PADDING;
        Self([a, b, c, y, z, d, e, f])
    }
}

impl HamAddr {
    pub fn eui48(&self) -> Option<Eui48> {
        let [a, b, c, _] = self.packed(SHORT_MOST)?.chunks();
        let ([a0, a1], [b0, b1], [c0, c1]) = (a.to_be_bytes(), b.to_be_bytes(), c.to_be_bytes());
        Some(Eui48([c1 | MARK, a0, a1, b0, b1, c0]))
    }

    pub fn eui64(&self) -> Option<Eui64> {
        if let Some(short) = self.eui48() {
            return Some(short.into());
        }
        let [a, b, c, d] = self.packed(LONG_MOST)?.chunks();
        let [[a0, a1], [b0, b1], [c0, c1], [d0, d1]] = [a, b, c, d].map(u16::to_be_bytes);
        Some(Eui64([d1 | MARK, a0, a1, b0, b1, c0, c1, d0]))
    }

    fn packed(&self, most: usize) -> Option<Self> {
        if self.kind() != Kind::Station {
            return None;
        }
        let mut callsign = self.to_callsign();
        if callsign.len() == most {
            let last = callsign.pop()?;
            callsign.push(packed_digit(last)?);
        }
        (callsign.len() <= most).then(|| Self::try_from_callsign(&callsign).ok()).flatten()
    }
}

fn unpacked(packed: HamAddr, most: usize) -> Option<HamAddr> {
    let mut callsign = packed.to_callsign();
    if callsign.len() == most {
        let last = callsign.pop()?;
        callsign.push(unpacked_digit(last)?);
    }
    HamAddr::try_from_callsign(&callsign).ok()
}

fn packed_digit(last: char) -> Option<char> {
    match last {
        '1' => Some('H'),
        '2' => Some('P'),
        '3' => Some('X'),
        '4' => Some('5'),
        _ => None,
    }
}

fn unpacked_digit(last: char) -> Option<char> {
    match last {
        'H' => Some('1'),
        'P' => Some('2'),
        'X' => Some('3'),
        '5' => Some('4'),
        _ => None,
    }
}

fn unmarked(first: u8) -> Option<u8> {
    (first & MARK_BITS == MARK).then_some(first & !MARK_BITS)
}

fn be(high: u8, low: u8) -> u16 {
    u16::from_be_bytes([high, low])
}

#[cfg(test)]
mod tests;

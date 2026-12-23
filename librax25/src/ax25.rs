// SPDX-License-Identifier: ISC

use std::fmt::{self, Write as _};
use std::mem::offset_of;

use libc::{c_int, sa_family_t};

#[cfg(test)]
mod tests;

pub(crate) const MAX_DIGIPEATERS: usize = 8;

const LONGEST_CALLSIGN: usize = 6;
const LARGEST_SSID: u8 = 15;
const SSID: usize = 6;
const SSID_BITS: u8 = 0x1e;
const REPEATED: u8 = 0x80;
const NO_CALLSIGN: [u8; LONGEST_CALLSIGN] = [b' '; LONGEST_CALLSIGN];
const ZEROED: [u8; LONGEST_CALLSIGN] = [0; LONGEST_CALLSIGN];
const SHIFTED_SPACE: u8 = b' ' << 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(transparent)]
pub(crate) struct Address(pub(crate) [u8; 7]);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Difference {
    None,
    Callsign,
    Ssid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NotAnAddress {
    NoCallsign,
    LongCallsign,
    Ssid,
    Character(u8),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Path {
    destination: Address,
    digipeaters: Vec<Address>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NotAPath {
    NoDestination,
    Word { word: Vec<u8>, why: NotAnAddress },
}

#[repr(C)]
pub(crate) struct FullSockaddr {
    pub(crate) family: sa_family_t,
    pub(crate) call: Address,
    pub(crate) ndigis: c_int,
    pub(crate) digipeaters: [Address; MAX_DIGIPEATERS],
}

const _: () = {
    assert!(size_of::<Address>() == 7);
    assert!(align_of::<Address>() == 1);
    assert!(size_of::<FullSockaddr>() == 72);
    assert!(offset_of!(FullSockaddr, family) == 0);
    assert!(offset_of!(FullSockaddr, call) == 2);
    assert!(offset_of!(FullSockaddr, ndigis) == 12);
    assert!(offset_of!(FullSockaddr, digipeaters) == 16);
};

impl Address {
    pub(crate) const NULL: Self = Self([
        SHIFTED_SPACE,
        SHIFTED_SPACE,
        SHIFTED_SPACE,
        SHIFTED_SPACE,
        SHIFTED_SPACE,
        SHIFTED_SPACE,
        0,
    ]);
    pub(crate) const LONGEST_TEXT: usize = "KZ2YAB-15".len();

    pub(crate) fn parse(text: &[u8]) -> Result<Self, NotAnAddress> {
        let (callsign, rest) = split_while(text, |octet| octet.is_ascii_alphanumeric());
        if callsign.len() > LONGEST_CALLSIGN {
            return Err(NotAnAddress::LongCallsign);
        }
        let (ssid, rest) = match rest.strip_prefix(b"-") {
            Some(_) if callsign.is_empty() => return Err(NotAnAddress::NoCallsign),
            Some(rest) => parse_ssid(rest)?,
            None => (0, rest),
        };
        let (repeated, rest) = match rest.strip_prefix(b"*") {
            Some(rest) => (REPEATED, rest),
            None => (0, rest),
        };
        if let Some(&octet) = rest.iter().find(|&&octet| !is_space(octet)) {
            return Err(NotAnAddress::Character(octet));
        }
        let mut address = Self::NULL;
        for (slot, octet) in address.0.iter_mut().zip(callsign) {
            *slot = octet.to_ascii_uppercase() << 1;
        }
        address.0[SSID] = ssid << 1 | repeated;
        Ok(address)
    }

    pub(crate) fn is_valid(self) -> bool {
        self.callsign().into_iter().all(|octet| matches!(octet, b' ' | b'0'..=b'9' | b'A'..=b'Z'))
    }

    pub(crate) fn has_callsign(self) -> bool {
        self.callsign() != NO_CALLSIGN
    }

    pub(crate) fn is_null(self) -> bool {
        self.ssid() == 0 && matches!(self.callsign(), NO_CALLSIGN | ZEROED)
    }

    pub(crate) fn difference(self, other: Self) -> Difference {
        if self.callsign() != other.callsign() {
            Difference::Callsign
        } else if self.ssid() != other.ssid() {
            Difference::Ssid
        } else {
            Difference::None
        }
    }

    fn callsign(self) -> [u8; LONGEST_CALLSIGN] {
        let [a, b, c, d, e, f, _] = self.0;
        [a, b, c, d, e, f].map(|octet| octet >> 1)
    }

    pub(crate) fn ssid(self) -> u8 {
        (self.0[SSID] & SSID_BITS) >> 1
    }
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for octet in self.callsign() {
            match octet {
                0 => return Ok(()),
                b' ' => {}
                octet => f.write_char(char::from(octet))?,
            }
        }
        match self.ssid() {
            0 => Ok(()),
            ssid => write!(f, "-{ssid}"),
        }
    }
}

impl fmt::Display for NotAnAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoCallsign => f.write_str("it has no callsign before the SSID"),
            Self::LongCallsign => {
                write!(f, "its callsign is longer than {LONGEST_CALLSIGN} characters")
            }
            Self::Ssid => write!(f, "its SSID is not a number from 0 to {LARGEST_SSID}"),
            Self::Character(octet) => {
                write!(f, "'{}' is not allowed there", octet.escape_ascii())
            }
        }
    }
}

impl Path {
    pub(crate) fn parse(text: &[u8]) -> Result<Self, NotAPath> {
        let mut words = text.split(|&octet| is_space(octet)).filter(|word| !word.is_empty());
        match words.next() {
            Some(destination) => Self::from_words(std::iter::once(destination).chain(words)),
            None => Ok(Self { destination: Address::NULL, digipeaters: Vec::new() }),
        }
    }

    pub(crate) fn from_words<'a>(
        words: impl IntoIterator<Item = &'a [u8]>,
    ) -> Result<Self, NotAPath> {
        let mut words = words.into_iter();
        let destination = parse_word(words.next().ok_or(NotAPath::NoDestination)?)?;
        let digipeaters = words
            .skip_while(|word| is_via(word))
            .take(MAX_DIGIPEATERS)
            .map(parse_word)
            .collect::<Result<_, _>>()?;
        Ok(Self { destination, digipeaters })
    }

    pub(crate) fn destination(&self) -> Address {
        self.destination
    }

    pub(crate) fn digipeaters(&self) -> &[Address] {
        &self.digipeaters
    }
}

impl fmt::Display for NotAPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoDestination => f.write_str("no destination was given"),
            Self::Word { word, why } => {
                write!(f, "\"{}\" is not an AX.25 address: {why}", word.escape_ascii())
            }
        }
    }
}

pub(crate) fn is_space(octet: u8) -> bool {
    matches!(octet, b' ' | b'\t'..=b'\r')
}

fn split_while(text: &[u8], accept: impl Fn(&u8) -> bool) -> (&[u8], &[u8]) {
    let end = text.iter().position(|octet| !accept(octet)).unwrap_or(text.len());
    text.split_at(end)
}

fn parse_ssid(text: &[u8]) -> Result<(u8, &[u8]), NotAnAddress> {
    let (digits, rest) = split_while(text, u8::is_ascii_digit);
    let ssid = std::str::from_utf8(digits).ok().and_then(|digits| digits.parse().ok());
    match ssid {
        Some(ssid) if ssid <= LARGEST_SSID => Ok((ssid, rest)),
        _ => Err(NotAnAddress::Ssid),
    }
}

fn parse_word(word: &[u8]) -> Result<Address, NotAPath> {
    Address::parse(word).map_err(|why| NotAPath::Word { word: word.to_vec(), why })
}

fn is_via(word: &[u8]) -> bool {
    word.eq_ignore_ascii_case(b"V") || word.eq_ignore_ascii_case(b"VIA")
}

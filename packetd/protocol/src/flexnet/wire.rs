// SPDX-License-Identifier: ISC

use std::num::NonZeroU32;
use std::ops::{Add, Sub};

use bitfield_struct::bitfield;
use winnow::ascii::digit1;
use winnow::binary;
use winnow::combinator::{eof, opt, repeat_till, seq, terminated};
use winnow::error::ParserError;
use winnow::prelude::*;
use winnow::token::one_of;

use urf::codec::{self, Input};
use urf::station::{Callsign, Ssid};

const HELLO: u8 = b'0';
const LINK_TIME: u8 = b'1';
const PROBE: u8 = b'2';
const ROUTES: u8 = b'3';
const CEILING: u8 = b'4';

const DIGIT_LEN: usize = 1;

const PROBE_SPACES: usize = 199;

const FULL: usize = 202;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    Hello(Hello),
    LinkTime(Ticks),
    Probe,
    Routes(Routes),
    Ceiling(Ceiling),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("unknown FlexNet message: first octet 0x{0:02X}")]
    Unknown(u8),
    #[error("FlexNet message cannot be read at octet {at}")]
    Malformed { at: usize },
}

impl<'a> ParserError<Input<'a>> for Error {
    type Inner = Self;

    fn from_input(input: &Input<'a>) -> Self {
        Self::Malformed { at: codec::at(input) }
    }

    fn into_inner(self) -> Result<Self, Self> {
        Ok(self)
    }
}

impl Message {
    pub fn parse(information: &[u8]) -> Result<Self, Error> {
        let input = &mut Input::new(information);
        match binary::u8.parse_next(input)? {
            HELLO => hello.map(Self::Hello).parse_next(input),
            LINK_TIME => terminated(number.map(Ticks), end).map(Self::LinkTime).parse_next(input),
            PROBE => Ok(Self::Probe),
            ROUTES => routes.map(Self::Routes).parse_next(input),
            CEILING => terminated(ceiling, end).map(Self::Ceiling).parse_next(input),
            other => Err(Error::Unknown(other)),
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        match self {
            Self::Hello(Hello { highest, flags }) => {
                out.extend([HELLO, ssid_octet(*highest), b' ', b' ', flags.into_bits()]);
            }
            Self::LinkTime(Ticks(mean)) => {
                out.push(LINK_TIME);
                out.extend(mean.to_string().bytes());
            }
            Self::Probe => {
                out.push(PROBE);
                out.extend([b' '; PROBE_SPACES]);
            }
            Self::Routes(Routes { entries, suffix }) => {
                out.push(ROUTES);
                out.extend(entries.iter().flat_map(Entry::encode));
                out.extend(suffix.map(|suffix| suffix as u8));
            }
            Self::Ceiling(Ceiling { highest_cost, resend }) => {
                out.push(CEILING);
                out.extend(highest_cost.to_string().bytes());
                out.push(if *resend { b'!' } else { b' ' });
            }
        }
        out.push(b'\r');
        out
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hello {
    pub highest: Ssid,
    pub flags: Flags,
}

#[bitfield(u8)]
#[derive(PartialEq, Eq)]
pub struct Flags {
    pub compression: bool,
    pub extended: bool,
    #[bits(6, default = 0x08)]
    __: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Ticks(pub u32);

impl Add for Ticks {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self(self.0 + other.0)
    }
}

impl Sub for Ticks {
    type Output = Self;

    fn sub(self, other: Self) -> Self {
        Self(self.0 - other.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ceiling {
    pub highest_cost: u32,
    pub resend: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Routes {
    entries: Vec<Entry>,
    suffix: Option<Suffix>,
}

impl Routes {
    pub fn pack(entries: impl IntoIterator<Item = Entry>, suffix: Option<Suffix>) -> Vec<Self> {
        let mut messages = Vec::new();
        let mut filling = Self { entries: Vec::new(), suffix };
        for entry in entries {
            if filling.is_full() {
                let entries = std::mem::take(&mut filling.entries);
                messages.push(Self { entries, suffix: None });
            }
            filling.entries.push(entry);
        }
        if !filling.entries.is_empty() || suffix.is_some() {
            messages.push(filling);
        }
        messages
    }

    pub fn is_full(&self) -> bool {
        let entries: usize = self.entries.iter().map(|entry| entry.encode().len()).sum();
        DIGIT_LEN + entries > FULL
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn suffix(&self) -> Option<Suffix> {
        self.suffix
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::FromRepr)]
#[repr(u8)]
pub enum Suffix {
    AskForTurn = b'+',
    GiveTurn = b'-',
    Resume = b':',
    Pause = b';',
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    pub callsign: Callsign,
    pub ssids: SsidRange,
    pub announcement: Announcement,
}

impl Entry {
    fn encode(&self) -> Vec<u8> {
        let Self { callsign, ssids, announcement } = self;
        let mut out = format!("{callsign:<6}").into_bytes();
        out.extend([ssid_octet(ssids.lowest), ssid_octet(ssids.highest)]);
        let cost = match announcement {
            Announcement::Cost(cost) => cost.get(),
            Announcement::Withdrawal => 0,
        };
        out.extend(format!("{cost} ").bytes());
        out
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Announcement {
    Cost(NonZeroU32),
    Withdrawal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SsidRange {
    lowest: Ssid,
    highest: Ssid,
}

impl SsidRange {
    pub fn new(lowest: Ssid, highest: Ssid) -> Option<Self> {
        (lowest <= highest).then_some(Self { lowest, highest })
    }

    pub fn lowest(self) -> Ssid {
        self.lowest
    }

    pub fn highest(self) -> Ssid {
        self.highest
    }
}

impl From<Ssid> for SsidRange {
    fn from(only: Ssid) -> Self {
        Self { lowest: only, highest: only }
    }
}

fn hello(input: &mut Input<'_>) -> Result<Hello, Error> {
    seq! {Hello {
        highest: binary::u8.verify_map(ssid),
        _: (b' ', b' '),
        flags: binary::u8.map(Flags::from_bits),
    }}
    .parse_next(input)
}

fn ceiling(input: &mut Input<'_>) -> Result<Ceiling, Error> {
    seq! {Ceiling {
        highest_cost: number,
        resend: one_of(*b" !").map(|ending| ending == b'!'),
    }}
    .parse_next(input)
}

fn routes(input: &mut Input<'_>) -> Result<Routes, Error> {
    let suffix = opt(binary::u8.verify_map(Suffix::from_repr));
    let (entries, suffix): (Vec<Option<Entry>>, _) =
        repeat_till(0.., entry, terminated(suffix, end)).parse_next(input)?;
    Ok(Routes { entries: entries.into_iter().flatten().collect(), suffix })
}

fn entry(input: &mut Input<'_>) -> Result<Option<Entry>, Error> {
    let padded = codec::array::<6, _>.parse_next(input)?;
    let [lowest, highest] = codec::array(input)?;
    let cost = terminated(number, b' ').parse_next(input)?;

    let callsign = unpadded(&padded);
    let ssids = ssid(lowest)
        .zip(ssid(highest))
        .and_then(|(lowest, highest)| SsidRange::new(lowest, highest));
    let announcement = NonZeroU32::new(cost).map_or(Announcement::Withdrawal, Announcement::Cost);
    Ok(callsign.zip(ssids).map(|(callsign, ssids)| Entry { callsign, ssids, announcement }))
}

fn unpadded(padded: &[u8]) -> Option<Callsign> {
    let last = padded.iter().rposition(|&octet| octet != b' ')?;
    Callsign::from_ascii(&padded[..=last]).ok()
}

fn number(input: &mut Input<'_>) -> Result<u32, Error> {
    digit1.parse_to().parse_next(input)
}

fn end(input: &mut Input<'_>) -> Result<(), Error> {
    (b'\r', eof).void().parse_next(input)
}

fn ssid(octet: u8) -> Option<Ssid> {
    octet.checked_sub(b'0').and_then(Ssid::from_repr)
}

fn ssid_octet(ssid: Ssid) -> u8 {
    b'0' + u8::from(ssid)
}

#[cfg(test)]
mod tests;

// SPDX-License-Identifier: ISC

use std::num::NonZeroU32;
use std::ops::{Add, Sub};
use std::sync::LazyLock;

use bitfield_struct::bitfield;
use winnow::ascii::digit1;
use winnow::binary;
use winnow::combinator::{alt, eof, opt, repeat, repeat_till, seq, terminated};
use winnow::error::ParserError;
use winnow::prelude::*;
use winnow::token::{one_of, rest, take_till, take_while};

use crate::codec::{self, Input};
use crate::flexnet::Rules;
use crate::station::{self, Callsign, Ssid, SsidRange};

pub static FLXNET: LazyLock<station::Id> = LazyLock::new(|| "FLXNET".parse().expect("a callsign"));

const HELLO: u8 = b'0';
const LINK_TIME: u8 = b'1';
const PROBE: u8 = b'2';
const ROUTES: u8 = b'3';
const CEILING: u8 = b'4';

const DIGIT_LEN: usize = 1;

const PROBE_SPACES: usize = 199;

const FULL: usize = 202;

const ENTRY_ADDRESSES_LEN: usize = 8;

const LONGEST_LINK_TIME: Ticks = Ticks(4095);
const HIGHEST_COST: u32 = 10_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    Hello(Hello),
    HelloWithoutFlags(Ssid),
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
        Self::parse_under(Rules::Strict, information)
    }

    pub fn parse_under(rules: Rules, information: &[u8]) -> Result<Self, Error> {
        let input = &mut Input::new(information);
        let message = match binary::u8.parse_next(input)? {
            HELLO => hello(rules, input)?,
            LINK_TIME => {
                terminated(number(rules).map(Ticks), end).map(Self::LinkTime).parse_next(input)?
            }
            PROBE => Self::Probe,
            ROUTES => routes(rules, input).map(Self::Routes)?,
            CEILING => terminated(ceiling(rules), end).map(Self::Ceiling).parse_next(input)?,
            other => return Err(Error::Unknown(other)),
        };
        Ok(match rules {
            Rules::Strict => message,
            Rules::Relaxed => message.limited(),
        })
    }

    fn limited(self) -> Self {
        match self {
            Self::LinkTime(mean) => Self::LinkTime(mean.min(LONGEST_LINK_TIME)),
            Self::Ceiling(Ceiling { highest_cost, resend }) => {
                Self::Ceiling(Ceiling { highest_cost: highest_cost.min(HIGHEST_COST), resend })
            }
            Self::Routes(Routes { entries, suffix }) => {
                let entries = entries.into_iter().map(Entry::limited).collect();
                Self::Routes(Routes { entries, suffix })
            }
            Self::Hello(_) | Self::HelloWithoutFlags(_) | Self::Probe => self,
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        match self {
            Self::Hello(Hello { highest, flags }) => {
                out.extend([HELLO, ssid_octet(*highest), b' ', b' ', flags.into_bits()]);
            }
            Self::HelloWithoutFlags(highest) => {
                out.extend([HELLO, ssid_octet(*highest), b'%', b'!']);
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
    fn limited(self) -> Self {
        match self.announcement {
            Announcement::Cost(cost) if cost.get() > HIGHEST_COST => {
                Self { announcement: Announcement::Withdrawal, ..self }
            }
            Announcement::Cost(_) | Announcement::Withdrawal => self,
        }
    }

    fn encode(&self) -> Vec<u8> {
        let Self { callsign, ssids, announcement } = self;
        let mut out = format!("{callsign:<6}").into_bytes();
        out.extend([ssid_octet(ssids.lowest()), ssid_octet(ssids.highest())]);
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

fn hello(rules: Rules, input: &mut Input<'_>) -> Result<Message, Error> {
    match rules {
        Rules::Strict => flexnet_hello.parse_next(input),
        Rules::Relaxed => alt((any_hello, flexnet_hello)).parse_next(input),
    }
}

fn flexnet_hello(input: &mut Input<'_>) -> Result<Message, Error> {
    seq! {Hello {
        highest: binary::u8.verify_map(ssid),
        _: (b' ', b' '),
        flags: binary::u8.map(Flags::from_bits),
    }}
    .map(Message::Hello)
    .parse_next(input)
}

fn any_hello(input: &mut Input<'_>) -> Result<Message, Error> {
    let highest = binary::u8.verify_map(ssid).parse_next(input)?;
    let rest: &[u8] = terminated(take_till(0.., b'\r'), b'\r').parse_next(input)?;
    Ok(match rest {
        [_, _, flags, ..] => Message::Hello(Hello { highest, flags: Flags::from_bits(*flags) }),
        _ => Message::HelloWithoutFlags(highest),
    })
}

fn ceiling(rules: Rules) -> impl FnMut(&mut Input<'_>) -> Result<Ceiling, Error> {
    move |input| {
        let highest_cost = number(rules).parse_next(input)?;
        let mut ending = one_of(*b" !");
        let ending = match rules {
            Rules::Strict => ending.parse_next(input)?,
            Rules::Relaxed => opt(ending).parse_next(input)?.unwrap_or(b' '),
        };
        Ok(Ceiling { highest_cost, resend: ending == b'!' })
    }
}

fn routes(rules: Rules, input: &mut Input<'_>) -> Result<Routes, Error> {
    let (entries, suffix) = match rules {
        Rules::Strict => entries_and_suffix(input)?,
        Rules::Relaxed => readable_entries_and_suffix(input)?,
    };
    Ok(Routes { entries: entries.into_iter().flatten().collect(), suffix })
}

fn entries_and_suffix(
    input: &mut Input<'_>,
) -> Result<(Vec<Option<Entry>>, Option<Suffix>), Error> {
    let suffix = opt(binary::u8.verify_map(Suffix::from_repr));
    repeat_till(0.., entry(Rules::Strict), terminated(suffix, end)).parse_next(input)
}

fn readable_entries_and_suffix(
    input: &mut Input<'_>,
) -> Result<(Vec<Option<Entry>>, Option<Suffix>), Error> {
    let contents = rest.verify_map(|rest: &[u8]| rest.strip_suffix(b"\r")).parse_next(input)?;
    let suffix = contents.last().and_then(|&last| Suffix::from_repr(last));
    let entries = match suffix {
        Some(_) => &contents[..contents.len() - 1],
        None => contents,
    };
    let entries = repeat(0.., alt((entry(Rules::Relaxed), unreadable_entry)))
        .parse_next(&mut Input::new(entries))?;
    Ok((entries, suffix))
}

fn unreadable_entry(input: &mut Input<'_>) -> Result<Option<Entry>, Error> {
    let addresses = take_while(1..=ENTRY_ADDRESSES_LEN, |_: u8| true);
    (addresses, take_till(0.., b' '), opt(b' ')).value(None).parse_next(input)
}

fn entry(rules: Rules) -> impl FnMut(&mut Input<'_>) -> Result<Option<Entry>, Error> {
    move |input| {
        let padded = codec::array::<6, _>.parse_next(input)?;
        let [lowest, highest] = codec::array(input)?;
        let cost = terminated(number(rules), b' ').parse_next(input)?;

        let callsign = unpadded(&padded);
        let ssids = ssid(lowest)
            .zip(ssid(highest))
            .and_then(|(lowest, highest)| SsidRange::new(lowest, highest));
        let announcement =
            NonZeroU32::new(cost).map_or(Announcement::Withdrawal, Announcement::Cost);
        Ok(callsign.zip(ssids).map(|(callsign, ssids)| Entry { callsign, ssids, announcement }))
    }
}

fn unpadded(padded: &[u8]) -> Option<Callsign> {
    let last = padded.iter().rposition(|&octet| octet != b' ')?;
    Callsign::from_ascii(&padded[..=last]).ok()
}

fn number(rules: Rules) -> impl FnMut(&mut Input<'_>) -> Result<u32, Error> {
    move |input| match rules {
        Rules::Strict => digit1.parse_to().parse_next(input),
        Rules::Relaxed => alt((digit1.parse_to(), digit1.value(u32::MAX))).parse_next(input),
    }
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
mod property_tests;
#[cfg(test)]
mod tests;

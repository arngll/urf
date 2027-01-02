// SPDX-License-Identifier: ISC

use bytes::{BufMut, Bytes, BytesMut};
use jiff::civil;
use winnow::binary;
use winnow::error::ParserError;
use winnow::prelude::*;
use winnow::token::take;

use crate::codec::{self, Input};

const SOH: u8 = 0x01;
const STX: u8 = 0x02;
const ETX: u8 = 0x03;
const EOT: u8 = 0x04;
const ENQ: u8 = 0x05;
const ACK: u8 = 0x06;
const DLE: u8 = 0x10;
const NAK: u8 = 0x15;
const CAN: u8 = 0x18;
const NUL: u8 = 0x00;

const SEND_INIT: u8 = 0x01;
const RECEIVE_INIT: u8 = 0x02;

const RECEIVE_READY: u8 = 0x01;
const RECEIVE_FILE: u8 = 0x02;
const ACK_END_OF_FILE: u8 = 0x03;
const ACK_END_OF_TRANSFER: u8 = 0x04;
const ACK_CANCEL: u8 = 0x05;
const RECEIVE_CHECKED: u8 = ACK;

const ONLY: u8 = 0x01;

const RESUME: &[u8] = b"R";
const CHECKED: &[u8] = b"C";

const DATE_AND_TIME_DIGITS: usize = 8;
const LONGEST_SIZE: usize = 20;
const LONGEST_NAME: usize = u8::MAX as usize - (1 + LONGEST_SIZE + 1 + DATE_AND_TIME_DIGITS + 1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Blocks {
    Plain,
    Checked,
}

#[derive(Debug, Clone, PartialEq, Eq, strum::Display)]
pub enum Packet {
    #[strum(serialize = "SI")]
    SendInit,
    #[strum(serialize = "RI")]
    ReceiveInit(Text),
    #[strum(serialize = "RR")]
    ReceiveReady,
    #[strum(serialize = "RF")]
    ReceiveFile,
    #[strum(serialize = "RT")]
    ReceiveChecked,
    #[strum(serialize = "HD")]
    Header(Header),
    #[strum(serialize = "DT")]
    Data(Block),
    #[strum(serialize = "EF")]
    EndOfFile,
    #[strum(serialize = "AF")]
    AckEndOfFile,
    #[strum(serialize = "ET")]
    EndOfTransfer,
    #[strum(serialize = "AT")]
    AckEndOfTransfer,
    #[strum(serialize = "NR")]
    NotReady(Text),
    #[strum(serialize = "RE")]
    Resume(Resume),
    #[strum(serialize = "CN")]
    Cancel(Text),
    #[strum(serialize = "CA")]
    AckCancel,
    #[strum(serialize = "TX")]
    Text(Text),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parsed {
    pub packet: Result<Packet, Unreadable>,
    pub length: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Unreadable {
    #[error("0x{0:02X} is not part of a YAPP packet")]
    Unknown(u8),
    #[error("the header names no file or gives no size")]
    Header,
    #[error("the checksum of a block is wrong")]
    Checksum,
}

enum Stopped {
    Short,
    Unreadable(Unreadable),
}

impl From<Unreadable> for Stopped {
    fn from(why: Unreadable) -> Self {
        Self::Unreadable(why)
    }
}

impl<'a> ParserError<Input<'a>> for Stopped {
    type Inner = Self;

    fn from_input(_: &Input<'a>) -> Self {
        Self::Short
    }

    fn into_inner(self) -> Result<Self, Self> {
        Ok(self)
    }
}

impl Packet {
    pub fn parse(octets: &[u8], blocks: Blocks) -> Option<Parsed> {
        let input = &mut Input::new(octets);
        let packet = match packet(input, blocks) {
            Ok(packet) => Ok(packet),
            Err(Stopped::Unreadable(why)) => Err(why),
            Err(Stopped::Short) => return None,
        };
        Some(Parsed { packet, length: codec::at(input) })
    }

    pub fn encode(&self, blocks: Blocks) -> Bytes {
        match self {
            Self::SendInit => Bytes::from_static(&[ENQ, SEND_INIT]),
            Self::ReceiveInit(files) => counted(&[ENQ, RECEIVE_INIT], files.octets()),
            Self::ReceiveReady => Bytes::from_static(&[ACK, RECEIVE_READY]),
            Self::ReceiveFile => Bytes::from_static(&[ACK, RECEIVE_FILE]),
            Self::ReceiveChecked => Bytes::from_static(&[ACK, RECEIVE_CHECKED]),
            Self::Header(header) => counted(&[SOH], &header.encode()),
            Self::Data(block) => block.encode(blocks),
            Self::EndOfFile => Bytes::from_static(&[ETX, ONLY]),
            Self::AckEndOfFile => Bytes::from_static(&[ACK, ACK_END_OF_FILE]),
            Self::EndOfTransfer => Bytes::from_static(&[EOT, ONLY]),
            Self::AckEndOfTransfer => Bytes::from_static(&[ACK, ACK_END_OF_TRANSFER]),
            Self::NotReady(why) => counted(&[NAK], why.octets()),
            Self::Resume(resume) => counted(&[NAK], &resume.encode()),
            Self::Cancel(why) => counted(&[CAN], why.octets()),
            Self::AckCancel => Bytes::from_static(&[ACK, ACK_CANCEL]),
            Self::Text(text) => counted(&[DLE], text.octets()),
        }
    }
}

fn counted(begins: &[u8], carries: &[u8]) -> Bytes {
    let length = u8::try_from(carries.len()).expect("a packet carries at most 255 octets");
    let mut out = BytesMut::with_capacity(begins.len() + 1 + carries.len());
    out.put_slice(begins);
    out.put_u8(length);
    out.put_slice(carries);
    out.freeze()
}

fn packet(input: &mut Input<'_>, blocks: Blocks) -> Result<Packet, Stopped> {
    Ok(match octet(input)? {
        SOH => Packet::Header(Header::parse(carried(input)?)?),
        STX => Packet::Data(block(input, blocks)?),
        ETX => only(input, Packet::EndOfFile)?,
        EOT => only(input, Packet::EndOfTransfer)?,
        ENQ => match octet(input)? {
            SEND_INIT => Packet::SendInit,
            RECEIVE_INIT => Packet::ReceiveInit(Text::new(carried(input)?)),
            other => return Err(Unreadable::Unknown(other).into()),
        },
        ACK => acknowledgment(octet(input)?)?,
        DLE => Packet::Text(Text::new(carried(input)?)),
        NAK => not_ready_or_resume(carried(input)?),
        CAN => Packet::Cancel(Text::new(carried(input)?)),
        other => return Err(Unreadable::Unknown(other).into()),
    })
}

fn octet(input: &mut Input<'_>) -> Result<u8, Stopped> {
    binary::u8.parse_next(input)
}

fn carried<'a>(input: &mut Input<'a>) -> Result<&'a [u8], Stopped> {
    binary::length_take(binary::u8).parse_next(input)
}

fn only(input: &mut Input<'_>, packet: Packet) -> Result<Packet, Stopped> {
    match octet(input)? {
        ONLY => Ok(packet),
        other => Err(Unreadable::Unknown(other).into()),
    }
}

fn acknowledgment(of: u8) -> Result<Packet, Unreadable> {
    Ok(match of {
        RECEIVE_READY => Packet::ReceiveReady,
        RECEIVE_FILE => Packet::ReceiveFile,
        RECEIVE_CHECKED => Packet::ReceiveChecked,
        ACK_END_OF_FILE => Packet::AckEndOfFile,
        ACK_END_OF_TRANSFER => Packet::AckEndOfTransfer,
        ACK_CANCEL => Packet::AckCancel,
        other => return Err(Unreadable::Unknown(other)),
    })
}

fn taken<'a>(input: &mut Input<'a>, length: BlockLength) -> Result<&'a [u8], Stopped> {
    take(length.octets()).parse_next(input)
}

fn block(input: &mut Input<'_>, blocks: Blocks) -> Result<Block, Stopped> {
    let length = BlockLength(octet(input)?);
    let octets = taken(input, length)?;
    let block = Block { length, octets: Bytes::copy_from_slice(octets) };
    match blocks {
        Blocks::Checked if octet(input)? != block.checksum() => Err(Unreadable::Checksum.into()),
        Blocks::Checked | Blocks::Plain => Ok(block),
    }
}

fn not_ready_or_resume(carried: &[u8]) -> Packet {
    match Resume::parse(carried) {
        Some(resume) => Packet::Resume(resume),
        None => Packet::NotReady(Text::new(carried)),
    }
}

fn number(digits: &[u8]) -> Option<u64> {
    let digits = digits.trim_ascii();
    if !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(digits).ok()?.parse().ok()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Text(Bytes);

impl Text {
    pub fn new(text: impl AsRef<[u8]>) -> Self {
        let text = text.as_ref();
        let text = &text[..text.len().min(u8::MAX.into())];
        let before_nul = text.split(|octet| *octet == NUL).next().unwrap_or_default();
        Self(Bytes::copy_from_slice(before_nul))
    }

    pub fn octets(&self) -> &[u8] {
        &self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockLength(u8);

impl BlockLength {
    pub const MOST: Self = Self(0);

    pub fn new(octets: usize) -> Option<Self> {
        match octets {
            256 => Some(Self::MOST),
            1..=255 => u8::try_from(octets).ok().map(Self),
            _ => None,
        }
    }

    pub fn octets(self) -> usize {
        if self == Self::MOST { 256 } else { self.0.into() }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    length: BlockLength,
    octets: Bytes,
}

impl Block {
    pub fn new(octets: Bytes) -> Option<Self> {
        BlockLength::new(octets.len()).map(|length| Self { length, octets })
    }

    pub fn octets(&self) -> &Bytes {
        &self.octets
    }

    fn checksum(&self) -> u8 {
        self.octets.iter().fold(0, |sum, octet| sum.wrapping_add(*octet))
    }

    fn encode(&self, blocks: Blocks) -> Bytes {
        let BlockLength(length) = self.length;
        let mut out = BytesMut::with_capacity(3 + self.octets.len());
        out.put_slice(&[STX, length]);
        out.put_slice(&self.octets);
        if blocks == Blocks::Checked {
            out.put_u8(self.checksum());
        }
        out.freeze()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Name(Bytes);

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error(
    "a file's name has at most {LONGEST_NAME} octets in a YAPP header, and none of them is NUL"
)]
pub struct NotAName;

impl Name {
    pub fn new(name: &[u8]) -> Result<Self, NotAName> {
        if name.len() > LONGEST_NAME || name.contains(&NUL) {
            return Err(NotAName);
        }
        Ok(Self(Bytes::copy_from_slice(name)))
    }

    pub fn octets(&self) -> &[u8] {
        &self.0
    }

    pub fn last_component(&self) -> &[u8] {
        let mut components = self.0.rsplit(|octet| matches!(octet, b'/' | b'\\'));
        components.next().unwrap_or_default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Modified {
    pub date: u16,
    pub time: u16,
}

impl From<civil::DateTime> for Modified {
    fn from(at: civil::DateTime) -> Self {
        let at = at.clamp(civil::datetime(1980, 1, 1, 0, 0, 0, 0), civil::DateTime::MAX);
        let since_1980 = at.year().abs_diff(1980).min(127);
        let (month, day) = (at.month().unsigned_abs(), at.day().unsigned_abs());
        let (hour, minute) = (at.hour().unsigned_abs(), at.minute().unsigned_abs());
        let two_seconds = at.second().unsigned_abs() / 2;
        Self {
            date: since_1980 << 9 | u16::from(month) << 5 | u16::from(day),
            time: u16::from(hour) << 11 | u16::from(minute) << 5 | u16::from(two_seconds),
        }
    }
}

impl Modified {
    fn parse(digits: &[u8]) -> Option<Self> {
        if digits.len() != DATE_AND_TIME_DIGITS || !digits.iter().all(u8::is_ascii_hexdigit) {
            return None;
        }
        let (date, time) = std::str::from_utf8(digits).ok()?.split_at(DATE_AND_TIME_DIGITS / 2);
        Some(Self {
            date: u16::from_str_radix(date, 16).ok()?,
            time: u16::from_str_radix(time, 16).ok()?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    pub name: Name,
    pub size: u64,
    pub modified: Option<Modified>,
}

impl Header {
    fn parse(carried: &[u8]) -> Result<Self, Unreadable> {
        let mut fields = carried.split(|octet| *octet == NUL);
        let name = fields.next().unwrap_or_default();
        let size = fields.next().and_then(number).ok_or(Unreadable::Header)?;
        let modified = fields.next().and_then(Modified::parse);
        Ok(Self { name: Name::new(name).map_err(|_| Unreadable::Header)?, size, modified })
    }

    fn encode(&self) -> Vec<u8> {
        let Self { name, size, modified } = self;
        let mut out = name.octets().to_vec();
        out.push(NUL);
        out.extend(size.to_string().bytes());
        out.push(NUL);
        if let Some(Modified { date, time }) = modified {
            out.extend(format!("{date:04X}{time:04X}").bytes());
            out.push(NUL);
        }
        out
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Resume {
    pub from: u64,
    pub blocks: Blocks,
}

impl Resume {
    fn parse(carried: &[u8]) -> Option<Self> {
        let mut fields = carried.split(|octet| *octet == NUL);
        if fields.next() != Some(RESUME) {
            return None;
        }
        let from = fields.next().and_then(number)?;
        let checked = fields.next() == Some(CHECKED);
        Some(Self { from, blocks: if checked { Blocks::Checked } else { Blocks::Plain } })
    }

    fn encode(self) -> Vec<u8> {
        let mut out = RESUME.to_vec();
        out.push(NUL);
        out.extend(self.from.to_string().bytes());
        out.push(NUL);
        if self.blocks == Blocks::Checked {
            out.extend(CHECKED);
            out.push(NUL);
        }
        out
    }
}

#[cfg(test)]
mod tests;

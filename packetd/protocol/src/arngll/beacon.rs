// SPDX-License-Identifier: ISC

//! What beacon frames and MAC command frames say.
//!
//! A beacon announces a station and its network: the network
//! protocol number, then the beacon parameters, encoded as CoAP
//! options are (RFC 7252 section 3.1) but with ARNGLL's own numbers,
//! and, when the beacon answers a request that had a nonce, a zero
//! byte and that nonce.  A MAC command is one byte naming it and its
//! own payload: a beacon request, with an optional nonce of at most
//! eight bytes, or a signal report request or response.
//!
//! The specification's example bytes disagree with its tables (a
//! beacon request numbered 7, a network name under 2): the tables
//! are followed here, and what is not understood is kept as it came.
//!
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md)

use bitflags::bitflags;
use winnow::combinator::{dispatch, empty};
use winnow::error::{FromExternalError, ParserError};
use winnow::prelude::*;
use winnow::{binary, token};

use urf::codec::Input;

use super::hello::Hello;

/// A beacon's payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Beacon {
    /// The network protocol number: 1 multi-protocol, 4 IPv4, 5 IPv6,
    /// 6 AR-6LoWPAN, 7 CoAP, 90 to 92 experimental text, voice and
    /// AX.25.  At most 2^21 - 1, three bytes of the variable integer.
    pub protocol: u32,
    /// The beacon parameters, in the order they came.
    pub params: Vec<Param>,
    /// The nonce of the request this answers, when it had one.
    pub nonce: Option<Nonce>,
}

/// A beacon parameter: the even numbers the specification defines,
/// and any other kept as bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Param {
    /// 2: what the station can do.
    Caps(Caps),
    /// 4: the network's name, UTF-8, at most 16 bytes.
    NetworkName(NetworkName),
    /// 6: the sender's temporary short address.
    Tsa(u16),
    /// 8: the physical layer's most transmissible unit, at least 127.
    PhyMtu(PhyMtu),
    /// Any other number, or a defined one with a value of the wrong
    /// shape, as it came.
    Other {
        /// The parameter number.
        number: u16,
        /// The value as it came.
        value: Vec<u8>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkName(String);

impl NetworkName {
    const LONGEST: usize = 16;

    pub fn new(name: &str) -> Option<Self> {
        (name.len() <= Self::LONGEST).then(|| Self(name.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct PhyMtu(u16);

impl PhyMtu {
    const LEAST: u16 = 127;

    pub fn new(octets: u16) -> Option<Self> {
        (octets >= Self::LEAST).then_some(Self(octets))
    }

    pub fn get(self) -> u16 {
        self.0
    }
}

bitflags! {
    /// What a station can do, the Caps parameter's flags; bits the
    /// specification has not defined are kept as they came.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
    pub struct Caps: u8 {
        /// Bit 0: it relays.
        const RELAY = 0x01;
        /// Bit 1: it coordinates the network.
        const COORDINATOR = 0x02;
    }
}

/// A beacon request's nonce: one to eight bytes, echoed in the beacon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Nonce(Vec<u8>);

impl Nonce {
    /// A nonce of `bytes`, which is 1 to 8 of them.
    pub fn new(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.is_empty() || bytes.len() > 8 {
            return Err(Error::NonceLength(bytes.len()));
        }
        Ok(Self(bytes.to_vec()))
    }

    /// The bytes.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

/// A MAC command frame's payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MacCommand {
    /// 1: send a beacon, echoing the nonce if there is one.
    BeaconRequest {
        /// The nonce the beacon is to echo, if the request carries one.
        nonce: Option<Nonce>,
    },
    /// 2: report how this frame was received.
    SignalReportRequest,
    /// 3: how the request was received.
    SignalReportResponse(SignalReport),
    Hello(Hello),
    /// A command this implementation does not know, as it came.
    Other {
        /// The command number.
        number: u8,
        /// The payload as it came.
        payload: Vec<u8>,
    },
}

/// A signal report, dBm where signed; -128 and 0 mean unknown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SignalReport {
    /// Received signal strength, dBm.
    pub rssi: i8,
    /// The noise floor, dBm.
    pub noise_floor: i8,
    /// Link quality indicator, 0 to 255.
    pub lqi: u8,
    /// The power the reported frame was sent at, dBm.
    pub tx_power: i8,
}

/// Why bytes are not a beacon or a MAC command.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// The payload ended inside a field.
    #[error("payload ends inside a field")]
    Truncated,
    /// The protocol number took more than three bytes.
    #[error("protocol number longer than three bytes")]
    ProtocolTooLong,
    /// A parameter's number or length extension was the reserved 15.
    #[error("parameter with a reserved extension")]
    BadOption,
    /// A nonce of this many bytes, which is not 1 to 8.
    #[error("a nonce is 1 to 8 bytes, not {0}")]
    NonceLength(usize),
    /// A MAC command with no command byte.
    #[error("MAC command frame with no command")]
    NoCommand,
    #[error("a hello is 13 octets, not {0}")]
    HelloLength(usize),
    #[error("a hello whose root is not the address of a station")]
    HelloRoot,
}

impl<'a> ParserError<Input<'a>> for Error {
    type Inner = Self;

    /// Reached only when a byte of a field is wanted and none is left.
    fn from_input(_: &Input<'a>) -> Self {
        Self::Truncated
    }

    fn into_inner(self) -> Result<Self, Self> {
        Ok(self)
    }
}

impl<'a> FromExternalError<Input<'a>, Error> for Error {
    fn from_external_error(_: &Input<'a>, error: Error) -> Self {
        error
    }
}

/// The most a protocol number can be: three bytes of seven bits.
pub const MAX_PROTOCOL: u32 = urf::arngll::Protocol::MOST;

const CAPS: u16 = 2;
const NETWORK_NAME: u16 = 4;
const TSA: u16 = 6;
const PHY_MTU: u16 = 8;

impl Beacon {
    /// The bytes of a beacon frame's payload.
    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        Self::parser(&mut Input::new(bytes))
    }

    /// The protocol number, then parameters while bytes remain, each
    /// a header nibble pair with its extensions and a value of the
    /// length said; a zero header is the nonce marker, and the rest
    /// is the nonce.
    fn parser(input: &mut Input<'_>) -> Result<Self, Error> {
        let protocol = varint(input)?;
        let mut params = Vec::new();
        let mut number: u16 = 0;
        let mut nonce = None;
        while !input.is_empty() {
            let head = binary::u8.parse_next(input)?;
            if head == 0 {
                nonce = Some(Nonce::new(token::rest.parse_next(input)?)?);
                break;
            }
            let delta = extended(u16::from(head >> 4), input)?;
            let length = extended(u16::from(head & 0x0F), input)?;
            number = number.wrapping_add(delta);
            let value = token::take(usize::from(length)).parse_next(input)?;
            params.push(Param::of(number, value));
        }
        Ok(Self { protocol, params, nonce })
    }

    /// The payload bytes of this beacon.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        put_varint(&mut out, self.protocol.min(MAX_PROTOCOL));
        let mut last: u16 = 0;
        for param in &self.params {
            let (number, value) = param.wire();
            let delta = number.wrapping_sub(last);
            last = number;
            let (delta_nibble, delta_ext) = nibble(delta);
            let (length_nibble, length_ext) =
                nibble(u16::try_from(value.len()).unwrap_or(u16::MAX));
            out.push((delta_nibble << 4) | length_nibble);
            out.extend(delta_ext);
            out.extend(length_ext);
            out.extend(&value);
        }
        if let Some(nonce) = &self.nonce {
            out.push(0);
            out.extend(nonce.as_bytes());
        }
        out
    }
}

impl Param {
    /// The parameter `number` with `value`, as the tables define it
    /// when the value has the shape they say, and as it came otherwise.
    fn of(number: u16, value: &[u8]) -> Self {
        match (number, value) {
            (CAPS, [flags]) => Self::Caps(Caps::from_bits_retain(*flags)),
            (NETWORK_NAME, text) => {
                match std::str::from_utf8(text).ok().and_then(NetworkName::new) {
                    Some(name) => Self::NetworkName(name),
                    None => Self::Other { number, value: value.to_vec() },
                }
            }
            (TSA, bytes) if bytes.len() <= 2 => Self::Tsa(be_u16(bytes)),
            (PHY_MTU, bytes) if bytes.len() <= 2 => match PhyMtu::new(be_u16(bytes)) {
                Some(mtu) => Self::PhyMtu(mtu),
                None => Self::Other { number, value: value.to_vec() },
            },
            _ => Self::Other { number, value: value.to_vec() },
        }
    }

    /// The number and value bytes of this parameter.
    fn wire(&self) -> (u16, Vec<u8>) {
        match self {
            Self::Caps(caps) => (CAPS, vec![caps.bits()]),
            Self::NetworkName(name) => (NETWORK_NAME, name.as_str().as_bytes().to_vec()),
            Self::Tsa(tsa) => (TSA, uint(*tsa)),
            Self::PhyMtu(mtu) => (PHY_MTU, uint(mtu.get())),
            Self::Other { number, value } => (*number, value.clone()),
        }
    }
}

impl MacCommand {
    /// The bytes of a MAC command frame's payload.
    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        Self::parser(&mut Input::new(bytes))
    }

    /// The command byte, then what the command carries: a beacon
    /// request its nonce if any, a signal report its four bytes, an
    /// unknown command its payload as it came.
    fn parser(input: &mut Input<'_>) -> Result<Self, Error> {
        dispatch! {binary::u8.map_err(|_: Error| Error::NoCommand);
            1 => token::rest.try_map(|nonce: &[u8]| {
                let nonce = if nonce.is_empty() {
                    None
                } else {
                    Some(Nonce::new(nonce)?)
                };
                Ok::<_, Error>(Self::BeaconRequest { nonce })
            }),
            2 => empty.value(Self::SignalReportRequest),
            3 => (binary::i8, binary::i8, binary::u8, binary::i8).map(
                |(rssi, noise_floor, lqi, tx_power)| {
                    Self::SignalReportResponse(SignalReport {
                        rssi,
                        noise_floor,
                        lqi,
                        tx_power,
                    })
                },
            ),
            Hello::COMMAND => token::rest.try_map(Hello::parse).map(Self::Hello),
            number => token::rest.map(|payload: &[u8]| Self::Other {
                number,
                payload: payload.to_vec(),
            }),
        }
        .parse_next(input)
    }

    /// The payload bytes of this command.
    pub fn encode(&self) -> Vec<u8> {
        match self {
            Self::BeaconRequest { nonce } => {
                let mut out = vec![1];
                if let Some(nonce) = nonce {
                    out.extend(nonce.as_bytes());
                }
                out
            }
            Self::SignalReportRequest => vec![2],
            Self::SignalReportResponse(report) => vec![
                3,
                report.rssi.cast_unsigned(),
                report.noise_floor.cast_unsigned(),
                report.lqi,
                report.tx_power.cast_unsigned(),
            ],
            Self::Hello(hello) => {
                let mut out = vec![Hello::COMMAND];
                out.extend(hello.encode());
                out
            }
            Self::Other { number, payload } => {
                let mut out = vec![*number];
                out.extend(payload);
                out
            }
        }
    }
}

/// An EXI unsigned integer: seven bits a byte, low bits first, the
/// high bit saying another byte follows; at most three bytes here.
fn varint(input: &mut Input<'_>) -> Result<u32, Error> {
    let mut value: u32 = 0;
    for shift in [0, 7, 14] {
        let byte = binary::u8.parse_next(input)?;
        value |= u32::from(byte & 0x7F) << shift;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err(Error::ProtocolTooLong)
}

pub fn with_protocol(protocol: u32, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 3);
    put_varint(&mut out, protocol);
    out.extend_from_slice(payload);
    out
}

pub fn leading_protocol(payload: &[u8]) -> Option<(u32, &[u8])> {
    let mut input = Input::new(payload);
    let protocol = varint(&mut input).ok()?;
    Some((protocol, *input))
}

fn put_varint(out: &mut Vec<u8>, mut value: u32) {
    loop {
        let byte = (value & 0x7F) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

/// A CoAP option nibble and its extension: 13 means one more byte
/// (the value less 13), 14 two more (less 269), 15 is reserved.
fn extended(nibble: u16, input: &mut Input<'_>) -> Result<u16, Error> {
    match nibble {
        0..=12 => Ok(nibble),
        13 => Ok(u16::from(binary::u8.parse_next(input)?) + 13),
        14 => Ok(binary::be_u16.parse_next(input)?.wrapping_add(269)),
        _ => Err(Error::BadOption),
    }
}

fn nibble(value: u16) -> (u8, Vec<u8>) {
    match value {
        0..=12 => (u8::try_from(value).unwrap_or(u8::MAX), Vec::new()),
        13..=268 => (13, vec![u8::try_from(value - 13).unwrap_or(u8::MAX)]),
        _ => (14, (value - 269).to_be_bytes().to_vec()),
    }
}

/// A CoAP uint: big-endian, no leading zero bytes, empty for zero.
fn uint(value: u16) -> Vec<u8> {
    match value {
        0 => Vec::new(),
        1..=255 => vec![u8::try_from(value).unwrap_or(u8::MAX)],
        _ => value.to_be_bytes().to_vec(),
    }
}

fn be_u16(bytes: &[u8]) -> u16 {
    bytes.iter().fold(0u16, |acc, &b| (acc << 8) | u16::from(b))
}

#[cfg(test)]
mod tests;

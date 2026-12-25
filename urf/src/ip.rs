// SPDX-License-Identifier: ISC

use std::net::Ipv4Addr;

use winnow::binary;
use winnow::error::ParserError;
use winnow::prelude::*;

use crate::codec::{self, Input};

pub const HEADER: usize = 20;
const VERSION: u8 = 4;
const TCP: u8 = 6;
const UDP: u8 = 17;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    pub src: Ipv4Addr,
    pub dst: Ipv4Addr,
    pub protocol: u8,
    pub length: u16,
    pub ports: Option<Ports>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ports {
    pub src: u16,
    pub dst: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("IP header too short: {0} bytes")]
    TooShort(usize),
    #[error("IP version {0}, not 4")]
    Version(u8),
}

impl<'a> ParserError<Input<'a>> for Error {
    type Inner = Self;

    fn from_input(input: &Input<'a>) -> Self {
        Self::TooShort(codec::whole(input))
    }

    fn into_inner(self) -> Result<Self, Self> {
        Ok(self)
    }
}

fn address(input: &mut Input<'_>) -> Result<Ipv4Addr, Error> {
    binary::be_u32.map(Ipv4Addr::from).parse_next(input)
}

fn ports(protocol: u8, options: &[u8]) -> Option<Ports> {
    if !matches!(protocol, TCP | UDP) {
        return None;
    }
    let [s0, s1, d0, d1] = *options.first_chunk::<4>()?;
    Some(Ports { src: u16::from_be_bytes([s0, s1]), dst: u16::from_be_bytes([d0, d1]) })
}

pub fn parse(bytes: &[u8]) -> Result<Header, Error> {
    let input = &mut Input::new(bytes);
    let first = binary::u8.parse_next(input)?;
    if first >> 4 != VERSION {
        return Err(Error::Version(first >> 4));
    }
    let _service: u8 = binary::u8.parse_next(input)?;
    let length = binary::be_u16.parse_next(input)?;
    let _fragment: [u8; 4] = codec::array(input)?;
    let _ttl: u8 = binary::u8.parse_next(input)?;
    let protocol = binary::u8.parse_next(input)?;
    let _checksum: [u8; 2] = codec::array(input)?;
    let src = address(input)?;
    let dst = address(input)?;
    let header = usize::from(first & 0x0F) * 4;
    let rest = bytes.get(header.max(HEADER)..).unwrap_or_default();
    Ok(Header { src, dst, protocol, length, ports: ports(protocol, rest) })
}

#[cfg(test)]
mod tests;

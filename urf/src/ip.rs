// SPDX-License-Identifier: ISC

use std::net::Ipv4Addr;

use winnow::binary;
use winnow::error::ParserError;
use winnow::prelude::*;

use crate::codec::wire::{self, Input};

mod checksum;
pub mod igmp;
pub mod ipv6;
pub mod mld;
pub mod nd;

const HEADER: usize = 20;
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Membership<A> {
    Join(A),
    Leave(A),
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
        Self::TooShort(wire::whole(input))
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
    let _fragment: [u8; 4] = wire::array(input)?;
    let _ttl: u8 = binary::u8.parse_next(input)?;
    let protocol = binary::u8.parse_next(input)?;
    let _checksum: [u8; 2] = wire::array(input)?;
    let src = address(input)?;
    let dst = address(input)?;
    let header = usize::from(first & 0x0F) * 4;
    let rest = bytes.get(header.max(HEADER)..).unwrap_or_default();
    Ok(Header { src, dst, protocol, length, ports: ports(protocol, rest) })
}

const ICMP: u8 = 1;
const UNREACHABLE: u8 = 3;
const HOST: u8 = 1;
const QUOTED: usize = 8;
const ERRORS: [u8; 5] = [3, 4, 5, 11, 12];
const TTL: u8 = 64;

pub fn host_unreachable(from: Ipv4Addr, packet: &[u8]) -> Option<Vec<u8>> {
    let header = parse(packet).ok()?;
    let length = usize::from(*packet.first()? & 0x0F) * 4;
    let later_fragment = u16::from_be_bytes([packet[6], packet[7]]) & 0x1FFF != 0;
    let is_error =
        header.protocol == ICMP && packet.get(length).is_some_and(|t| ERRORS.contains(t));
    let unanswerable = header.dst.is_broadcast() || header.dst.is_multicast();
    if length < HEADER || later_fragment || is_error || unanswerable {
        return None;
    }
    let quoted = packet.get(..(length + QUOTED).min(packet.len()))?;
    let mut icmp = vec![UNREACHABLE, HOST, 0, 0, 0, 0, 0, 0];
    icmp.extend_from_slice(quoted);
    let sum = checksum::internet(&[&icmp]).to_be_bytes();
    icmp[2..4].copy_from_slice(&sum);
    let total = u16::try_from(HEADER + icmp.len()).ok()?.to_be_bytes();
    let mut reply = vec![0x45, 0, total[0], total[1], 0, 0, 0, 0, TTL, ICMP, 0, 0];
    reply.extend_from_slice(&from.octets());
    reply.extend_from_slice(&header.src.octets());
    let sum = checksum::internet(&[&reply]).to_be_bytes();
    reply[10..12].copy_from_slice(&sum);
    reply.extend_from_slice(&icmp);
    Some(reply)
}

#[cfg(test)]
mod tests;

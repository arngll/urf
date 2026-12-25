// SPDX-License-Identifier: ISC

use std::fmt;
use std::net::Ipv4Addr;

use crate::arngll::{Address, HamAddr};
use crate::station::codec::{DecodeError, WireId};
use crate::station::{self, Id};
use winnow::binary;
use winnow::error::{FromExternalError, ParserError};
use winnow::prelude::*;

use crate::codec::wire::{self, Input};

const AX25: u16 = 3;
const HARDWARE: u8 = 7;
const PROTOCOL: u8 = 4;
const ARNGLL: u16 = 0x2201;
const IPV4: u16 = 0x0800;
const HAM: u8 = 8;
const ETHERNET: u16 = 1;
const MAC: u8 = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    Request,
    Reply,
    Other(u16),
}

impl From<u16> for Operation {
    fn from(operation: u16) -> Self {
        match operation {
            1 => Self::Request,
            2 => Self::Reply,
            other => Self::Other(other),
        }
    }
}

impl From<Operation> for u16 {
    fn from(operation: Operation) -> Self {
        match operation {
            Operation::Request => 1,
            Operation::Reply => 2,
            Operation::Other(other) => other,
        }
    }
}

impl fmt::Display for Operation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Request => "request",
            Self::Reply => "reply",
            Self::Other(_) => "operation",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Packet<H = station::Id> {
    pub operation: Operation,
    pub sender_hardware: H,
    pub sender: Ipv4Addr,
    pub target_hardware: Option<H>,
    pub target: Ipv4Addr,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("ARP packet too short: {0} bytes")]
    TooShort(usize),
    #[error("ARP hardware type {0:#06X} is not the link's")]
    Hardware(u16),
    #[error("ARP protocol type {0:#06X} is not IPv4 on the link")]
    Protocol(u16),
    #[error("ARP addresses of {hardware} and {protocol} octets are not the link's")]
    Lengths { hardware: u8, protocol: u8 },
    #[error("ARP hardware address: {0}")]
    Address(#[source] DecodeError),
    #[error("ARP sender is no station")]
    NoStation,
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

impl<'a> FromExternalError<Input<'a>, DecodeError> for Error {
    fn from_external_error(_: &Input<'a>, error: DecodeError) -> Self {
        Self::Address(error)
    }
}

fn station<'a, E: wire::Error<'a, DecodeError>>(input: &mut Input<'a>) -> Result<Id, E> {
    WireId::parser(input).map(|(wire, _)| wire.id)
}

fn address(input: &mut Input<'_>) -> Result<Ipv4Addr, Error> {
    binary::be_u32.map(Ipv4Addr::from).parse_next(input)
}

fn target(input: &mut Input<'_>) -> Result<Option<Id>, Error> {
    let bytes: [u8; 7] = wire::array(input)?;
    Ok(station::<DecodeError>(&mut Input::new(bytes.as_slice())).ok())
}

pub fn parse(bytes: &[u8]) -> Result<Packet, Error> {
    let input = &mut Input::new(bytes);
    header(input, AX25, AX25_IP, HARDWARE)?;
    let operation = binary::be_u16.parse_next(input)?;
    let sender_hardware = station(input)?;
    let sender = address(input)?;
    let target_hardware = target(input)?;
    let target = address(input)?;
    Ok(Packet { operation: operation.into(), sender_hardware, sender, target_hardware, target })
}

pub fn parse_arngll(bytes: &[u8]) -> Result<Packet<Address>, Error> {
    let input = &mut Input::new(bytes);
    header(input, ARNGLL, IPV4, HAM)?;
    let operation = binary::be_u16.parse_next(input)?;
    let sender_hardware = ham(input)?.ok_or(Error::NoStation)?;
    let sender = address(input)?;
    let target_hardware = ham(input)?;
    let target = address(input)?;
    Ok(Packet { operation: operation.into(), sender_hardware, sender, target_hardware, target })
}

pub fn parse_ethernet(bytes: &[u8]) -> Result<Packet<[u8; 6]>, Error> {
    let input = &mut Input::new(bytes);
    header(input, ETHERNET, IPV4, MAC)?;
    let operation = binary::be_u16.parse_next(input)?;
    let sender_hardware: [u8; MAC as usize] = wire::array(input)?;
    let sender = address(input)?;
    let target_hardware: [u8; MAC as usize] = wire::array(input)?;
    let target = address(input)?;
    let target_hardware = (target_hardware != [0; MAC as usize]).then_some(target_hardware);
    Ok(Packet { operation: operation.into(), sender_hardware, sender, target_hardware, target })
}

pub fn encode_ethernet(packet: &Packet<[u8; 6]>) -> Vec<u8> {
    let header = [&ETHERNET.to_be_bytes()[..], &IPV4.to_be_bytes(), &[MAC, PROTOCOL]].concat();
    let target_hardware = packet.target_hardware.unwrap_or([0; MAC as usize]);
    [
        &header[..],
        &u16::from(packet.operation).to_be_bytes(),
        &packet.sender_hardware,
        &packet.sender.octets(),
        &target_hardware,
        &packet.target.octets(),
    ]
    .concat()
}

fn ham(input: &mut Input<'_>) -> Result<Option<Address>, Error> {
    let bytes: [u8; HAM as usize] = wire::array(input)?;
    Ok(HamAddr::parse(&bytes).ok().and_then(Address::of))
}

fn header(input: &mut Input<'_>, link: u16, ip: u16, length: u8) -> Result<(), Error> {
    let hardware = binary::be_u16.parse_next(input)?;
    if hardware != link {
        return Err(Error::Hardware(hardware));
    }
    let protocol = binary::be_u16.parse_next(input)?;
    if protocol != ip {
        return Err(Error::Protocol(protocol));
    }
    let lengths = (binary::u8.parse_next(input)?, binary::u8.parse_next(input)?);
    if lengths != (length, PROTOCOL) {
        return Err(Error::Lengths { hardware: lengths.0, protocol: lengths.1 });
    }
    Ok(())
}

const AX25_IP: u16 = 0x00CC;

pub fn encode_arngll(packet: &Packet<Address>) -> Vec<u8> {
    let hardware = |address: Address| {
        let mut octets = [0; HAM as usize];
        let trimmed = address.ham_addr();
        let trimmed = trimmed.as_bytes();
        octets[..trimmed.len()].copy_from_slice(trimmed);
        octets
    };
    let mut out = Vec::with_capacity(28);
    out.extend_from_slice(&ARNGLL.to_be_bytes());
    out.extend_from_slice(&IPV4.to_be_bytes());
    out.extend_from_slice(&[HAM, PROTOCOL]);
    out.extend_from_slice(&u16::from(packet.operation).to_be_bytes());
    out.extend_from_slice(&hardware(packet.sender_hardware));
    out.extend_from_slice(&packet.sender.octets());
    out.extend_from_slice(&packet.target_hardware.map_or([0; HAM as usize], hardware));
    out.extend_from_slice(&packet.target.octets());
    out
}

pub fn encode(packet: &Packet) -> Vec<u8> {
    let hardware = |id: Id| WireId::new(id, false).encode(false);
    let mut out = Vec::with_capacity(30);
    out.extend_from_slice(&AX25.to_be_bytes());
    out.extend_from_slice(&AX25_IP.to_be_bytes());
    out.extend_from_slice(&[HARDWARE, PROTOCOL]);
    out.extend_from_slice(&u16::from(packet.operation).to_be_bytes());
    out.extend_from_slice(&hardware(packet.sender_hardware));
    out.extend_from_slice(&packet.sender.octets());
    out.extend_from_slice(&packet.target_hardware.map_or([0; 7], hardware));
    out.extend_from_slice(&packet.target.octets());
    out
}

#[cfg(test)]
mod tests;

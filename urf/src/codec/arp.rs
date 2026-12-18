// SPDX-License-Identifier: ISC

use std::net::Ipv4Addr;

use crate::types::arp::Packet;
use crate::types::station::Id;
use winnow::binary;
use winnow::error::{FromExternalError, ParserError};
use winnow::prelude::*;

use crate::codec::station::{DecodeError, WireId};
use crate::codec::wire::{self, Input};

const AX25: u16 = 3;
const HARDWARE: u8 = 7;
const PROTOCOL: u8 = 4;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("ARP packet too short: {0} bytes")]
    TooShort(usize),
    #[error("ARP hardware type {0}, not AX.25")]
    Hardware(u16),
    #[error("ARP protocol type {0:#06X}, not IP over AX.25")]
    Protocol(u16),
    #[error("ARP addresses of {hardware} and {protocol} octets, not 7 and 4")]
    Lengths { hardware: u8, protocol: u8 },
    #[error("ARP hardware address: {0}")]
    Address(#[source] DecodeError),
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
    header(input)?;
    let operation = binary::be_u16.parse_next(input)?;
    let sender_hardware = station(input)?;
    let sender = address(input)?;
    let target_hardware = target(input)?;
    let target = address(input)?;
    Ok(Packet { operation: operation.into(), sender_hardware, sender, target_hardware, target })
}

fn header(input: &mut Input<'_>) -> Result<(), Error> {
    let hardware = binary::be_u16.parse_next(input)?;
    if hardware != AX25 {
        return Err(Error::Hardware(hardware));
    }
    let protocol = binary::be_u16.parse_next(input)?;
    if protocol != AX25_IP {
        return Err(Error::Protocol(protocol));
    }
    let lengths = (binary::u8.parse_next(input)?, binary::u8.parse_next(input)?);
    if lengths != (HARDWARE, PROTOCOL) {
        return Err(Error::Lengths { hardware: lengths.0, protocol: lengths.1 });
    }
    Ok(())
}

const AX25_IP: u16 = 0x00CC;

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

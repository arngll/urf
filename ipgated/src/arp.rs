// SPDX-License-Identifier: ISC

use urf::arngll::{Address, HamAddr};
use urf::arp::{self, Operation, PROTOCOL, Packet, address, header};
use urf::codec::{self, Input};
use winnow::binary;
use winnow::prelude::*;

const ARNGLL: u16 = 0x2201;
const IPV4: u16 = 0x0800;
const HAM: u8 = 8;
const ETHERNET: u16 = 1;
const MAC: u8 = 6;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum Error {
    #[error(transparent)]
    Arp(#[from] arp::Error),
    #[error("ARP sender is no station")]
    NoStation,
}

pub(crate) fn parse_arngll(bytes: &[u8]) -> Result<Packet<Address>, Error> {
    let input = &mut Input::new(bytes);
    header(input, ARNGLL, IPV4, HAM)?;
    let operation = operation(input)?;
    let sender_hardware = ham(input)?.ok_or(Error::NoStation)?;
    let sender = address(input)?;
    let target_hardware = ham(input)?;
    let target = address(input)?;
    Ok(Packet { operation, sender_hardware, sender, target_hardware, target })
}

pub(crate) fn parse_ethernet(bytes: &[u8]) -> Result<Packet<[u8; 6]>, Error> {
    let input = &mut Input::new(bytes);
    header(input, ETHERNET, IPV4, MAC)?;
    let operation = operation(input)?;
    let sender_hardware = mac(input)?;
    let sender = address(input)?;
    let target_hardware = mac(input)?;
    let target = address(input)?;
    let target_hardware = (target_hardware != [0; MAC as usize]).then_some(target_hardware);
    Ok(Packet { operation, sender_hardware, sender, target_hardware, target })
}

pub(crate) fn encode_ethernet(packet: &Packet<[u8; 6]>) -> Vec<u8> {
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

fn operation(input: &mut Input<'_>) -> Result<Operation, arp::Error> {
    binary::be_u16.map(Operation::from).parse_next(input)
}

fn mac(input: &mut Input<'_>) -> Result<[u8; MAC as usize], arp::Error> {
    codec::array(input)
}

fn ham(input: &mut Input<'_>) -> Result<Option<Address>, arp::Error> {
    let bytes: [u8; HAM as usize] = codec::array(input)?;
    Ok(HamAddr::parse(&bytes).ok().and_then(Address::of))
}

pub(crate) fn encode_arngll(packet: &Packet<Address>) -> Vec<u8> {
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

#[cfg(test)]
mod tests;

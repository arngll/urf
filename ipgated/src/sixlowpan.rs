// SPDX-License-Identifier: ISC

#![cfg_attr(not(test), expect(dead_code))]

use std::net::Ipv6Addr;

use urf::codec::ipv6::{self, FlowLabel, Header};
use urf::types::arngll::Address;
use urf::wire::arngll::Destination;

use crate::resolve;

const DISPATCH: u8 = 0b0110_0000;
const DISPATCH_MASK: u8 = 0b1110_0000;
const NEXT_HEADER: u8 = 0b0000_0100;
const CONTEXT: u8 = 0b1000_0000;
const SAC: u8 = 0b100;
const MULTICAST: u8 = 0b1000;
const DAC: u8 = 0b0100;
const ELIDED: u8 = 0b11;
const LINK_LOCAL: [u8; 8] = [0xFE, 0x80, 0, 0, 0, 0, 0, 0];
const SHORT_IDENTIFIER: [u8; 6] = [0, 0, 0, 0xFF, 0xFE, 0];
const ECN_SHIFT: u32 = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Error {
    TooShort(usize),
    Dispatch(u8),
    Context,
    NoForm,
    NextHeader,
}

pub(crate) fn compress(
    header: &Header,
    payload: &[u8],
    source: Address,
    destination: Destination,
) -> Vec<u8> {
    let (tf, tf_inline) = traffic(header.traffic_class, header.flow_label);
    let (hlim, hl_inline) = hop_limit(header.hop_limit);
    let (sam, src_inline) = source_mode(header.src, source);
    let (dam, dst_inline) = destination_mode(header.dst, station(destination));
    let fixed = [DISPATCH | tf << 3 | hlim, sam << 4 | dam];
    let next = [header.next_header];
    [&fixed[..], &tf_inline, &next, &hl_inline, &src_inline, &dst_inline, payload].concat()
}

fn traffic(class: u8, label: FlowLabel) -> (u8, Vec<u8>) {
    let (ecn, dscp, label) = (class & 0b11, class >> 2, label.get());
    let [_, high, middle, low] = label.to_be_bytes();
    let ecn = ecn << ECN_SHIFT;
    match (class, label, dscp) {
        (0, 0, _) => (0b11, Vec::new()),
        (_, 0, _) => (0b10, vec![ecn | dscp]),
        (_, _, 0) => (0b01, vec![ecn | high, middle, low]),
        _ => (0b00, vec![ecn | dscp, high, middle, low]),
    }
}

fn hop_limit(limit: u8) -> (u8, Vec<u8>) {
    match limit {
        1 => (0b01, Vec::new()),
        64 => (0b10, Vec::new()),
        255 => (0b11, Vec::new()),
        _ => (0b00, vec![limit]),
    }
}

fn derived(station: Option<Address>) -> Option<Ipv6Addr> {
    station?.ham_addr().eui64().map(resolve::link_local)
}

fn station(destination: Destination) -> Option<Address> {
    match destination {
        Destination::Station(station) => Some(station),
        Destination::AllStations | Destination::Group(_) => None,
    }
}

fn source_mode(address: Ipv6Addr, station: Address) -> (u8, Vec<u8>) {
    if address.is_unspecified() {
        return (SAC, Vec::new());
    }
    unicast_mode(address, Some(station))
}

fn unicast_mode(address: Ipv6Addr, station: Option<Address>) -> (u8, Vec<u8>) {
    let octets = address.octets();
    let (prefix, identifier) = octets.split_at(8);
    if prefix != LINK_LOCAL {
        return (0b00, octets.to_vec());
    }
    if derived(station) == Some(address) {
        return (ELIDED, Vec::new());
    }
    if identifier[..6] == SHORT_IDENTIFIER {
        return (0b10, identifier[6..].to_vec());
    }
    (0b01, identifier.to_vec())
}

fn destination_mode(address: Ipv6Addr, station: Option<Address>) -> (u8, Vec<u8>) {
    if !address.is_multicast() {
        return unicast_mode(address, station);
    }
    let o = address.octets();
    let zero = |from: usize, to: usize| o[from..to].iter().all(|&octet| octet == 0);
    if o[1] == 0x02 && zero(2, 15) {
        return (MULTICAST | 0b11, vec![o[15]]);
    }
    if zero(2, 13) {
        return (MULTICAST | 0b10, vec![o[1], o[13], o[14], o[15]]);
    }
    if zero(2, 11) {
        return (MULTICAST | 0b01, [&o[1..2], &o[11..]].concat());
    }
    (MULTICAST, o.to_vec())
}

struct Fields<'a> {
    rest: &'a [u8],
    whole: usize,
}

impl<'a> Fields<'a> {
    fn take(&mut self, length: usize) -> Result<&'a [u8], Error> {
        let (taken, rest) =
            self.rest.split_at_checked(length).ok_or(Error::TooShort(self.whole))?;
        self.rest = rest;
        Ok(taken)
    }

    fn octet(&mut self) -> Result<u8, Error> {
        Ok(self.take(1)?[0])
    }

    fn address(&mut self, prefix: &[u8], length: usize) -> Result<Ipv6Addr, Error> {
        let taken = self.take(length)?;
        let mut octets = [0; 16];
        octets[..prefix.len()].copy_from_slice(prefix);
        octets[16 - length..].copy_from_slice(taken);
        Ok(Ipv6Addr::from(octets))
    }
}

pub(crate) fn decompress(
    frame: &[u8],
    source: Address,
    destination: Destination,
) -> Result<Vec<u8>, Error> {
    let (&[first, second], rest) = frame.split_first_chunk().ok_or(Error::TooShort(frame.len()))?;
    if first & DISPATCH_MASK != DISPATCH {
        return Err(Error::Dispatch(first));
    }
    if second & CONTEXT != 0 {
        return Err(Error::Context);
    }
    if first & NEXT_HEADER != 0 {
        return Err(Error::NextHeader);
    }
    let mut fields = Fields { rest, whole: frame.len() };
    let (traffic_class, flow_label) = read_traffic((first >> 3) & 0b11, &mut fields)?;
    let next_header = fields.octet()?;
    let hop_limit = read_hop_limit(first & 0b11, &mut fields)?;
    let src = read_source((second >> 4) & 0b111, &mut fields, source)?;
    let dst = read_destination(second & 0b1111, &mut fields, station(destination))?;
    let header = Header { traffic_class, flow_label, next_header, hop_limit, src, dst };
    Ok(ipv6::write_header(&header, fields.rest))
}

fn read_traffic(tf: u8, fields: &mut Fields<'_>) -> Result<(u8, FlowLabel), Error> {
    let carried = match tf {
        0b00 => fields.take(4)?,
        0b01 => fields.take(3)?,
        0b10 => fields.take(1)?,
        _ => &[],
    };
    let first = carried.first().copied().unwrap_or(0);
    let ecn = first >> ECN_SHIFT;
    let dscp = if tf & 0b01 == 0 { first & 0b0011_1111 } else { 0 };
    let label = match *carried {
        [_, high, middle, low] | [high, middle, low] => u32::from_be_bytes([0, high, middle, low]),
        _ => 0,
    };
    Ok((dscp << 2 | ecn, FlowLabel::from_low_bits(label)))
}

fn read_hop_limit(hlim: u8, fields: &mut Fields<'_>) -> Result<u8, Error> {
    match hlim {
        0b00 => fields.octet(),
        0b01 => Ok(1),
        0b10 => Ok(64),
        _ => Ok(255),
    }
}

fn read_source(mode: u8, fields: &mut Fields<'_>, station: Address) -> Result<Ipv6Addr, Error> {
    match mode {
        SAC => Ok(Ipv6Addr::UNSPECIFIED),
        mode if mode & SAC != 0 => Err(Error::Context),
        mode => read_unicast(mode, fields, Some(station)),
    }
}

fn read_unicast(
    mode: u8,
    fields: &mut Fields<'_>,
    station: Option<Address>,
) -> Result<Ipv6Addr, Error> {
    match mode {
        0b00 => fields.address(&[], 16),
        0b01 => fields.address(&LINK_LOCAL, 8),
        0b10 => fields.address(&[&LINK_LOCAL[..], &SHORT_IDENTIFIER].concat(), 2),
        _ => derived(station).ok_or(Error::NoForm),
    }
}

fn read_destination(
    mode: u8,
    fields: &mut Fields<'_>,
    station: Option<Address>,
) -> Result<Ipv6Addr, Error> {
    if mode & DAC != 0 {
        return Err(Error::Context);
    }
    if mode & MULTICAST == 0 {
        return read_unicast(mode, fields, station);
    }
    match mode & 0b11 {
        0b00 => fields.address(&[], 16),
        0b01 => read_group(fields, 5),
        0b10 => read_group(fields, 3),
        _ => fields.address(&[0xFF, 0x02], 1),
    }
}

fn read_group(fields: &mut Fields<'_>, low: usize) -> Result<Ipv6Addr, Error> {
    let scope = fields.octet()?;
    fields.address(&[0xFF, scope], low)
}

#[cfg(test)]
mod tests;

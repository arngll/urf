// SPDX-License-Identifier: ISC

#![cfg_attr(not(test), expect(dead_code))]

use std::net::Ipv6Addr;

use urf::codec::ipv6::{self, FlowLabel, Header};
use urf::types::arngll::Address;
use urf::wire::arngll::Destination;

use crate::resolve;

pub(crate) mod fragment;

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
const UDP: u8 = 17;
const UDP_DISPATCH: u8 = 0b1111_0000;
const UDP_DISPATCH_MASK: u8 = 0b1111_1000;
const UDP_CHECKSUM: u8 = 0b100;
const UDP_HEADER: usize = 8;
const IPV6_HEADER: usize = 40;
const FOUR_BIT_PORTS: u16 = 0xF0B0;
const EIGHT_BIT_PORTS: u16 = 0xF000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Error {
    TooShort(usize),
    Dispatch(u8),
    Context,
    NoForm,
    NextHeader,
    TooLong,
    ElidedChecksum,
}

pub(crate) struct Unpacked<'a> {
    pub(crate) header: Header,
    pub(crate) udp: Vec<u8>,
    pub(crate) data: &'a [u8],
}

pub(crate) fn compress(
    header: &Header,
    payload: &[u8],
    source: Address,
    destination: Destination,
) -> Vec<u8> {
    let (head, used) = compress_header(header, payload, source, destination);
    [&head[..], &payload[used..]].concat()
}

pub(crate) fn compress_header(
    header: &Header,
    payload: &[u8],
    source: Address,
    destination: Destination,
) -> (Vec<u8>, usize) {
    let (tf, tf_inline) = traffic(header.traffic_class, header.flow_label);
    let (hlim, hl_inline) = hop_limit(header.hop_limit);
    let (sam, src_inline) = source_mode(header.src, source);
    let (dam, dst_inline) = destination_mode(header.dst, station(destination));
    let (nh, next, udp, used) = match udp_compressed(header.next_header, payload) {
        Some(udp) => (NEXT_HEADER, Vec::new(), udp, UDP_HEADER),
        None => (0, vec![header.next_header], Vec::new(), 0),
    };
    let fixed = [DISPATCH | tf << 3 | nh | hlim, sam << 4 | dam];
    ([&fixed[..], &tf_inline, &next, &hl_inline, &src_inline, &dst_inline, &udp].concat(), used)
}

fn udp_compressed(next_header: u8, payload: &[u8]) -> Option<Vec<u8>> {
    if next_header != UDP {
        return None;
    }
    let (fields, _) = payload.split_first_chunk::<UDP_HEADER>()?;
    let [s0, s1, d0, d1, l0, l1, c0, c1] = *fields;
    if usize::from(u16::from_be_bytes([l0, l1])) != payload.len() {
        return None;
    }
    let (form, ports) = ports(u16::from_be_bytes([s0, s1]), u16::from_be_bytes([d0, d1]));
    Some([&[UDP_DISPATCH | form][..], &ports, &[c0, c1]].concat())
}

fn ports(src: u16, dst: u16) -> (u8, Vec<u8>) {
    let ([sh, sl], [dh, dl]) = (src.to_be_bytes(), dst.to_be_bytes());
    let within = |port: u16, range: u16, mask: u16| port & mask == range;
    if within(src, FOUR_BIT_PORTS, 0xFFF0) && within(dst, FOUR_BIT_PORTS, 0xFFF0) {
        return (0b11, vec![(sl & 0x0F) << 4 | dl & 0x0F]);
    }
    if within(dst, EIGHT_BIT_PORTS, 0xFF00) {
        return (0b01, vec![sh, sl, dl]);
    }
    if within(src, EIGHT_BIT_PORTS, 0xFF00) {
        return (0b10, vec![sl, dh, dl]);
    }
    (0b00, vec![sh, sl, dh, dl])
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
    let Unpacked { header, udp, data } = unpack(frame, source, destination, None)?;
    Ok(ipv6::write_header(&header, &[&udp[..], data].concat()))
}

pub(crate) fn unpack(
    frame: &[u8],
    source: Address,
    destination: Destination,
    size: Option<usize>,
) -> Result<Unpacked<'_>, Error> {
    let (first, second, rest) = dispatched(frame)?;
    let mut fields = Fields { rest, whole: frame.len() };
    let (traffic_class, flow_label) = read_traffic((first >> 3) & 0b11, &mut fields)?;
    let next = if first & NEXT_HEADER == 0 { Some(fields.octet()?) } else { None };
    let hop_limit = read_hop_limit(first & 0b11, &mut fields)?;
    let src = read_source((second >> 4) & 0b111, &mut fields, source)?;
    let dst = read_destination(second & 0b1111, &mut fields, station(destination))?;
    let (next_header, udp) = match next {
        Some(next_header) => (next_header, Vec::new()),
        None => (UDP, read_udp(&mut fields, src, dst, size)?),
    };
    let header = Header { traffic_class, flow_label, next_header, hop_limit, src, dst };
    Ok(Unpacked { header, udp, data: fields.rest })
}

fn dispatched(frame: &[u8]) -> Result<(u8, u8, &[u8]), Error> {
    let (&[first, second], rest) = frame.split_first_chunk().ok_or(Error::TooShort(frame.len()))?;
    if first & DISPATCH_MASK != DISPATCH {
        return Err(Error::Dispatch(first));
    }
    if second & CONTEXT != 0 {
        return Err(Error::Context);
    }
    Ok((first, second, rest))
}

fn read_udp(
    fields: &mut Fields<'_>,
    src: Ipv6Addr,
    dst: Ipv6Addr,
    size: Option<usize>,
) -> Result<Vec<u8>, Error> {
    let dispatch = fields.octet()?;
    if dispatch & UDP_DISPATCH_MASK != UDP_DISPATCH {
        return Err(Error::NextHeader);
    }
    let (src_port, dst_port) = read_ports(dispatch & 0b11, fields)?;
    let carried = match dispatch & UDP_CHECKSUM {
        0 => Some(fields.take(2)?),
        _ => None,
    };
    let data = fields.rest;
    let length = size.map_or(UDP_HEADER + data.len(), |size| size.saturating_sub(IPV6_HEADER));
    let length = u16::try_from(length).map_err(|_| Error::TooLong)?;
    let mut header = [src_port, dst_port, length, 0].map(u16::to_be_bytes).concat();
    let checksum = match (carried, size) {
        (Some(&[high, low]), _) => u16::from_be_bytes([high, low]),
        (_, None) => udp_checksum(src, dst, &[&header[..], data].concat()),
        (_, Some(_)) => return Err(Error::ElidedChecksum),
    };
    header[6..8].copy_from_slice(&checksum.to_be_bytes());
    Ok(header)
}

fn udp_checksum(src: Ipv6Addr, dst: Ipv6Addr, datagram: &[u8]) -> u16 {
    match ipv6::upper_checksum(src, dst, UDP, datagram) {
        0 => 0xFFFF,
        sum => sum,
    }
}

fn read_ports(form: u8, fields: &mut Fields<'_>) -> Result<(u16, u16), Error> {
    let port = |high: u8, low: u8| u16::from_be_bytes([high, low]);
    match (form, fields.take(port_octets(form))?) {
        (0b11, &[both]) => {
            Ok((FOUR_BIT_PORTS | u16::from(both >> 4), FOUR_BIT_PORTS | u16::from(both & 0x0F)))
        }
        (0b01, &[sh, sl, dl]) => Ok((port(sh, sl), EIGHT_BIT_PORTS | u16::from(dl))),
        (0b10, &[sl, dh, dl]) => Ok((EIGHT_BIT_PORTS | u16::from(sl), port(dh, dl))),
        (_, &[sh, sl, dh, dl]) => Ok((port(sh, sl), port(dh, dl))),
        _ => Err(Error::TooShort(fields.whole)),
    }
}

fn port_octets(form: u8) -> usize {
    match form {
        0b11 => 1,
        0b01 | 0b10 => 3,
        _ => 4,
    }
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

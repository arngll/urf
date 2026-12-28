// SPDX-License-Identifier: ISC

use std::net::Ipv6Addr;

use crate::ip::checksum;

pub(crate) const ICMPV6: u8 = 58;
const HEADER: usize = 40;
const VERSION: u8 = 6;
const HOP_BY_HOP: u8 = 0;
const ROUTING: u8 = 43;
const FRAGMENT: u8 = 44;
const AUTHENTICATION: u8 = 51;
const DESTINATION: u8 = 60;
const OCTETS: usize = 8;
const WORD: usize = 4;
const FRAGMENT_OFFSET: u16 = 0xFFF8;
const MOST: usize = u16::MAX as usize;

const FLOW_BITS: u32 = 20;
const CLASS_BITS: u32 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct FlowLabel(u32);

impl FlowLabel {
    const MOST: u32 = (1 << FLOW_BITS) - 1;

    #[cfg(test)]
    pub(crate) fn new(label: u32) -> Option<Self> {
        (label <= Self::MOST).then_some(Self(label))
    }

    pub(crate) fn from_low_bits(bits: u32) -> Self {
        Self(bits & Self::MOST)
    }

    pub(crate) fn get(self) -> u32 {
        self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Header {
    pub(crate) traffic_class: u8,
    pub(crate) flow_label: FlowLabel,
    pub(crate) next_header: u8,
    pub(crate) hop_limit: u8,
    pub(crate) src: Ipv6Addr,
    pub(crate) dst: Ipv6Addr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Packet<'a> {
    pub(crate) src: Ipv6Addr,
    pub(crate) dst: Ipv6Addr,
    pub(crate) hop_limit: u8,
    pub(crate) protocol: u8,
    pub(crate) upper: &'a [u8],
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum Error {
    #[error("IPv6 packet too short: {0} bytes")]
    TooShort(usize),
    #[error("IP version {0}, not 6")]
    Version(u8),
}

impl Packet<'_> {
    pub(crate) fn sums(&self) -> bool {
        upper_checksum(self.src, self.dst, self.protocol, self.upper) == 0
    }
}

pub(crate) fn header(bytes: &[u8]) -> Result<(Header, &[u8]), Error> {
    let short = || Error::TooShort(bytes.len());
    let (fixed, rest) = bytes.split_first_chunk::<8>().ok_or_else(short)?;
    let (src, rest) = rest.split_first_chunk::<16>().ok_or_else(short)?;
    let (dst, rest) = rest.split_first_chunk::<16>().ok_or_else(short)?;
    let [w0, w1, w2, w3, l0, l1, next_header, hop_limit] = *fixed;
    let word = u32::from_be_bytes([w0, w1, w2, w3]);
    if w0 >> 4 != VERSION {
        return Err(Error::Version(w0 >> 4));
    }
    let payload = rest.get(..usize::from(u16::from_be_bytes([l0, l1]))).ok_or_else(short)?;
    let header = Header {
        traffic_class: (word >> FLOW_BITS).to_be_bytes()[3],
        flow_label: FlowLabel(word & FlowLabel::MOST),
        next_header,
        hop_limit,
        src: Ipv6Addr::from(*src),
        dst: Ipv6Addr::from(*dst),
    };
    Ok((header, payload))
}

pub(crate) fn parse(bytes: &[u8]) -> Result<Packet<'_>, Error> {
    let (header, payload) = header(bytes)?;
    let (protocol, upper) =
        upper_layer(header.next_header, payload).ok_or(Error::TooShort(bytes.len()))?;
    let Header { src, dst, hop_limit, .. } = header;
    Ok(Packet { src, dst, hop_limit, protocol, upper })
}

enum Step {
    Upper,
    Over(usize),
}

fn step(next: u8, rest: &[u8]) -> Option<Step> {
    let length = match next {
        HOP_BY_HOP | ROUTING | DESTINATION => (usize::from(*rest.get(1)?) + 1) * OCTETS,
        AUTHENTICATION => (usize::from(*rest.get(1)?) + 2) * WORD,
        FRAGMENT if first_fragment(rest)? => OCTETS,
        _ => return Some(Step::Upper),
    };
    Some(Step::Over(length))
}

fn first_fragment(rest: &[u8]) -> Option<bool> {
    let offset = u16::from_be_bytes([*rest.get(2)?, *rest.get(3)?]) & FRAGMENT_OFFSET;
    Some(offset == 0)
}

fn upper_layer(mut next: u8, mut rest: &[u8]) -> Option<(u8, &[u8])> {
    while let Step::Over(length) = step(next, rest)? {
        let (header, after) = rest.split_at_checked(length)?;
        (next, rest) = (*header.first()?, after);
    }
    Some((next, rest))
}

pub(crate) fn write(
    src: Ipv6Addr,
    dst: Ipv6Addr,
    hop_limit: u8,
    protocol: u8,
    upper: &[u8],
) -> Vec<u8> {
    let flow_label = FlowLabel(0);
    let header =
        Header { traffic_class: 0, flow_label, next_header: protocol, hop_limit, src, dst };
    write_header(&header, upper)
}

pub(crate) fn write_header(header: &Header, payload: &[u8]) -> Vec<u8> {
    let payload = &payload[..payload.len().min(MOST)];
    let length = u16::try_from(payload.len()).unwrap_or(u16::MAX).to_be_bytes();
    let class = u32::from(header.traffic_class);
    let word = u32::from(VERSION) << (FLOW_BITS + CLASS_BITS) | class << FLOW_BITS;
    let [w0, w1, w2, w3] = (word | header.flow_label.get()).to_be_bytes();
    let fixed = [w0, w1, w2, w3, length[0], length[1], header.next_header, header.hop_limit];
    [&fixed[..], &header.src.octets(), &header.dst.octets(), payload].concat()
}

pub(crate) fn upper_checksum(src: Ipv6Addr, dst: Ipv6Addr, protocol: u8, upper: &[u8]) -> u16 {
    let length = u32::try_from(upper.len()).unwrap_or(u32::MAX).to_be_bytes();
    checksum::internet(&[&src.octets(), &dst.octets(), &length, &[0, 0, 0, protocol], upper])
}

const UNREACHABLE: u8 = 1;
const ADDRESS: u8 = 3;
const TOO_BIG: u8 = 2;
const INFORMATIONAL: u8 = 128;
const REDIRECT: u8 = 137;
pub(crate) const MINIMUM_MTU: usize = 1280;
const ICMP_HEADER: usize = 8;
const HOP_LIMIT: u8 = 64;

pub(crate) fn address_unreachable(from: Ipv6Addr, packet: &[u8]) -> Option<Vec<u8>> {
    error(from, packet, [UNREACHABLE, ADDRESS], 0)
}

pub(crate) fn packet_too_big(from: Ipv6Addr, packet: &[u8], largest: usize) -> Option<Vec<u8>> {
    if largest < MINIMUM_MTU {
        return None;
    }
    let mtu = u32::try_from(largest).unwrap_or(u32::MAX);
    error(from, packet, [TOO_BIG, 0], mtu)
}

fn error(from: Ipv6Addr, packet: &[u8], [kind, code]: [u8; 2], mtu: u32) -> Option<Vec<u8>> {
    let invoking = parse(packet).ok()?;
    if !answerable(&invoking) {
        return None;
    }
    let whole = HEADER + usize::from(u16::from_be_bytes([packet[4], packet[5]]));
    let quoted = &packet[..whole.min(MINIMUM_MTU - HEADER - ICMP_HEADER)];
    let mut icmp = [&[kind, code, 0, 0][..], &mtu.to_be_bytes(), quoted].concat();
    let sum = upper_checksum(from, invoking.src, ICMPV6, &icmp).to_be_bytes();
    icmp[2..4].copy_from_slice(&sum);
    Some(write(from, invoking.src, HOP_LIMIT, ICMPV6, &icmp))
}

fn answerable(packet: &Packet<'_>) -> bool {
    let unique = !packet.src.is_unspecified() && !packet.src.is_multicast();
    let unanswered = packet.protocol == ICMPV6
        && packet.upper.first().is_some_and(|&kind| kind < INFORMATIONAL || kind == REDIRECT);
    unique && !packet.dst.is_multicast() && !unanswered
}

#[cfg(test)]
mod tests;

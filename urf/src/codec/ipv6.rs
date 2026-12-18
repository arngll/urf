// SPDX-License-Identifier: ISC

use std::net::Ipv6Addr;

use crate::codec::checksum;

pub const ICMPV6: u8 = 58;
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Packet<'a> {
    pub src: Ipv6Addr,
    pub dst: Ipv6Addr,
    pub hop_limit: u8,
    pub protocol: u8,
    pub upper: &'a [u8],
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("IPv6 packet too short: {0} bytes")]
    TooShort(usize),
    #[error("IP version {0}, not 6")]
    Version(u8),
}

impl Packet<'_> {
    pub fn sums(&self) -> bool {
        upper_checksum(self.src, self.dst, self.protocol, self.upper) == 0
    }
}

pub fn parse(bytes: &[u8]) -> Result<Packet<'_>, Error> {
    let short = || Error::TooShort(bytes.len());
    let (fixed, rest) = bytes.split_first_chunk::<8>().ok_or_else(short)?;
    let (src, rest) = rest.split_first_chunk::<16>().ok_or_else(short)?;
    let (dst, rest) = rest.split_first_chunk::<16>().ok_or_else(short)?;
    let [first, _, _, _, l0, l1, next, hop_limit] = *fixed;
    if first >> 4 != VERSION {
        return Err(Error::Version(first >> 4));
    }
    let payload = rest.get(..usize::from(u16::from_be_bytes([l0, l1]))).ok_or_else(short)?;
    let (protocol, upper) = upper_layer(next, payload).ok_or_else(short)?;
    let (src, dst) = (Ipv6Addr::from(*src), Ipv6Addr::from(*dst));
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

pub fn write(src: Ipv6Addr, dst: Ipv6Addr, hop_limit: u8, protocol: u8, upper: &[u8]) -> Vec<u8> {
    let upper = &upper[..upper.len().min(MOST)];
    let length = u16::try_from(upper.len()).unwrap_or(u16::MAX).to_be_bytes();
    let fixed = [0x60, 0, 0, 0, length[0], length[1], protocol, hop_limit];
    [&fixed[..], &src.octets(), &dst.octets(), upper].concat()
}

pub(crate) fn upper_checksum(src: Ipv6Addr, dst: Ipv6Addr, protocol: u8, upper: &[u8]) -> u16 {
    let length = u32::try_from(upper.len()).unwrap_or(u32::MAX).to_be_bytes();
    checksum::internet(&[&src.octets(), &dst.octets(), &length, &[0, 0, 0, protocol], upper])
}

const UNREACHABLE: u8 = 1;
const ADDRESS: u8 = 3;
const INFORMATIONAL: u8 = 128;
const REDIRECT: u8 = 137;
const MINIMUM_MTU: usize = 1280;
const ICMP_HEADER: usize = 8;
const HOP_LIMIT: u8 = 64;

pub fn address_unreachable(from: Ipv6Addr, packet: &[u8]) -> Option<Vec<u8>> {
    let invoking = parse(packet).ok()?;
    if !answerable(&invoking) {
        return None;
    }
    let whole = HEADER + usize::from(u16::from_be_bytes([packet[4], packet[5]]));
    let quoted = &packet[..whole.min(MINIMUM_MTU - HEADER - ICMP_HEADER)];
    let mut icmp = [&[UNREACHABLE, ADDRESS, 0, 0, 0, 0, 0, 0][..], quoted].concat();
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

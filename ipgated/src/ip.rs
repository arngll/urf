// SPDX-License-Identifier: ISC

use std::net::Ipv4Addr;

use urf::ip::{HEADER, parse};

mod checksum;
pub(crate) mod fragment;
pub(crate) mod igmp;
pub(crate) mod ipv6;
pub(crate) mod mld;
pub(crate) mod nd;

const IPV4: u8 = 4;
const ICMP: u8 = 1;
const UNREACHABLE: u8 = 3;
const HOST: u8 = 1;
const FRAGMENTATION_NEEDED: u8 = 4;
const DONT_FRAGMENT: u8 = 0x40;
const RESERVED: u8 = 240;
const QUOTED: usize = 8;
const ERRORS: [u8; 5] = [3, 4, 5, 11, 12];
const TTL: u8 = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Membership<A> {
    Join(A),
    Leave(A),
}

pub(crate) fn is_ipv4(packet: &[u8]) -> bool {
    packet.first().is_some_and(|first| first >> 4 == IPV4)
}

pub(crate) fn host_unreachable(from: Ipv4Addr, packet: &[u8]) -> Option<Vec<u8>> {
    destination_unreachable(from, packet, HOST, 0)
}

pub(crate) fn fragmentation_needed(
    from: Ipv4Addr,
    packet: &[u8],
    largest: usize,
) -> Option<Vec<u8>> {
    packet.get(6).filter(|flags| *flags & DONT_FRAGMENT != 0)?;
    let mtu = u16::try_from(largest).unwrap_or(u16::MAX);
    destination_unreachable(from, packet, FRAGMENTATION_NEEDED, mtu)
}

fn is_one_host(src: Ipv4Addr) -> bool {
    let reserved = src.octets()[0] >= RESERVED;
    !(src.is_unspecified() || src.is_loopback() || src.is_multicast() || reserved)
}

fn destination_unreachable(from: Ipv4Addr, packet: &[u8], code: u8, mtu: u16) -> Option<Vec<u8>> {
    let header = parse(packet).ok()?;
    let length = usize::from(*packet.first()? & 0x0F) * 4;
    let later_fragment = u16::from_be_bytes([packet[6], packet[7]]) & 0x1FFF != 0;
    let is_error =
        header.protocol == ICMP && packet.get(length).is_some_and(|t| ERRORS.contains(t));
    let unanswerable =
        header.dst.is_broadcast() || header.dst.is_multicast() || !is_one_host(header.src);
    if length < HEADER || later_fragment || is_error || unanswerable {
        return None;
    }
    let quoted = packet.get(..(length + QUOTED).min(packet.len()))?;
    let [high, low] = mtu.to_be_bytes();
    let mut icmp = vec![UNREACHABLE, code, 0, 0, 0, 0, high, low];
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

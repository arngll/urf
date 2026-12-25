// SPDX-License-Identifier: ISC

use std::net::Ipv6Addr;

use urf::arngll::{Address, HamAddr};

use crate::ip::ipv6::{self, ICMPV6, Packet};

pub(crate) const SOLICITATION: u8 = 135;
pub(crate) const ADVERTISEMENT: u8 = 136;
const HOP_LIMIT: u8 = 255;
const FIXED: usize = 24;
const SOURCE_LINK: u8 = 1;
const TARGET_LINK: u8 = 2;
const OPTION_UNIT: usize = 8;
const LINK_UNITS: u8 = 2;
const LINK_OPTION: usize = 16;
const ROUTER: u8 = 0x80;
const SOLICITED: u8 = 0x40;
const OVERRIDE: u8 = 0x20;
const ROUTER_SOLICITATION: u8 = 133;
const ROUTER_ADVERTISEMENT: u8 = 134;
const REDIRECT: u8 = 137;
const ETHERNET_UNITS: u8 = 1;
pub(crate) const SOLICITED_NODE: u128 = 0xFF02_0000_0000_0000_0000_0001_FF00_0000;
pub(crate) const SOLICITED_NODE_BITS: u128 = 0xFF_FFFF;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Solicitation {
    pub(crate) target: Ipv6Addr,
    pub(crate) link: Option<Address>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Advertisement {
    pub(crate) target: Ipv6Addr,
    pub(crate) router: bool,
    pub(crate) solicited: bool,
    pub(crate) overrides: bool,
    pub(crate) link: Option<Address>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Message {
    Solicitation(Solicitation),
    Advertisement(Advertisement),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LinkLayer {
    Ethernet([u8; 6]),
    Station(Address),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum Error {
    #[error("neighbor discovery message too short: {0} bytes")]
    TooShort(usize),
    #[error("neighbor discovery hop limit {0}, not 255")]
    HopLimit(u8),
    #[error("ICMPv6 checksum does not match")]
    Checksum,
    #[error("neighbor discovery code {0}, not 0")]
    Code(u8),
    #[error("neighbor discovery target {0} is a group")]
    MulticastTarget(Ipv6Addr),
    #[error("neighbor discovery option of no length")]
    EmptyOption,
    #[error("link-layer address option is not sixteen octets naming a station")]
    LinkLayer,
    #[error("a solicitation from :: must go to a solicited-node group and name no station")]
    FromNobody,
    #[error("an advertisement to a group must not be solicited")]
    SolicitedToGroup,
}

pub(crate) fn parse(packet: &Packet<'_>) -> Result<Option<Message>, Error> {
    if packet.protocol != ICMPV6
        || !packet.upper.first().is_some_and(|kind| [SOLICITATION, ADVERTISEMENT].contains(kind))
    {
        return Ok(None);
    }
    let (fixed, options) = fixed(packet)?;
    let [kind, _, _, _, flags, _, _, _, target @ ..] = *fixed;
    let target = Ipv6Addr::from(target);
    if target.is_multicast() {
        return Err(Error::MulticastTarget(target));
    }
    let length = packet.upper.len();
    if kind == SOLICITATION {
        let link = link(options, SOURCE_LINK, length)?;
        solicitation(packet, Solicitation { target, link }).map(Some)
    } else {
        let link = link(options, TARGET_LINK, length)?;
        advertisement(packet, flags, target, link).map(Some)
    }
}

fn fixed<'a>(packet: &Packet<'a>) -> Result<(&'a [u8; FIXED], &'a [u8]), Error> {
    if packet.hop_limit != HOP_LIMIT {
        return Err(Error::HopLimit(packet.hop_limit));
    }
    if !packet.sums() {
        return Err(Error::Checksum);
    }
    let short = Error::TooShort(packet.upper.len());
    let (fixed, options) = packet.upper.split_first_chunk::<FIXED>().ok_or(short)?;
    match fixed[1] {
        0 => Ok((fixed, options)),
        code => Err(Error::Code(code)),
    }
}

fn link(options: &[u8], wanted: u8, length: usize) -> Result<Option<Address>, Error> {
    let mut rest = options;
    let mut found = None;
    while let [kind, units, ..] = *rest {
        let size = usize::from(units) * OPTION_UNIT;
        if size == 0 {
            return Err(Error::EmptyOption);
        }
        let (option, after) = rest.split_at_checked(size).ok_or(Error::TooShort(length))?;
        if kind == wanted {
            found = Some(station(option)?);
        }
        rest = after;
    }
    match rest {
        [] => Ok(found),
        _ => Err(Error::TooShort(length)),
    }
}

fn station(option: &[u8]) -> Result<Address, Error> {
    let [_, LINK_UNITS, address @ .., _, _, _, _, _, _] = option else {
        return Err(Error::LinkLayer);
    };
    HamAddr::parse(address).ok().and_then(Address::of).ok_or(Error::LinkLayer)
}

fn solicitation(packet: &Packet<'_>, read: Solicitation) -> Result<Message, Error> {
    let to_group = u128::from(packet.dst) & !SOLICITED_NODE_BITS == SOLICITED_NODE;
    if packet.src.is_unspecified() && (read.link.is_some() || !to_group) {
        return Err(Error::FromNobody);
    }
    Ok(Message::Solicitation(read))
}

fn advertisement(
    packet: &Packet<'_>,
    flags: u8,
    target: Ipv6Addr,
    link: Option<Address>,
) -> Result<Message, Error> {
    let solicited = flags & SOLICITED != 0;
    if solicited && packet.dst.is_multicast() {
        return Err(Error::SolicitedToGroup);
    }
    let router = flags & ROUTER != 0;
    let overrides = flags & OVERRIDE != 0;
    Ok(Message::Advertisement(Advertisement { target, router, solicited, overrides, link }))
}

pub(crate) fn write(src: Ipv6Addr, dst: Ipv6Addr, message: &Message) -> Vec<u8> {
    let (kind, flags, target, option, link) = match message {
        Message::Solicitation(s) => (SOLICITATION, 0, s.target, SOURCE_LINK, s.link),
        Message::Advertisement(a) => (ADVERTISEMENT, flags(a), a.target, TARGET_LINK, a.link),
    };
    let mut icmp = [&[kind, 0, 0, 0, flags, 0, 0, 0][..], &target.octets()].concat();
    if let Some(link) = link {
        icmp.extend_from_slice(&link_option(option, link));
    }
    let sum = ipv6::upper_checksum(src, dst, ICMPV6, &icmp).to_be_bytes();
    icmp[2..4].copy_from_slice(&sum);
    ipv6::write(src, dst, HOP_LIMIT, ICMPV6, &icmp)
}

pub(crate) fn relink(
    packet: &[u8],
    mut swap: impl FnMut(LinkLayer) -> Option<LinkLayer>,
) -> Result<Vec<u8>, Error> {
    let (header, payload) = ipv6::header(packet).map_err(|_| Error::TooShort(packet.len()))?;
    let fixed = payload.first().and_then(|&kind| fixed_length(kind));
    let Some(fixed) = fixed.filter(|_| header.next_header == ICMPV6) else {
        return Ok(packet.to_vec());
    };
    if ipv6::upper_checksum(header.src, header.dst, ICMPV6, payload) != 0 {
        return Err(Error::Checksum);
    }
    let (head, options) = payload.split_at_checked(fixed).ok_or(Error::TooShort(payload.len()))?;
    let mut message = [head, &relinked_options(options, &mut swap)?].concat();
    message[2..4].fill(0);
    let sum = ipv6::upper_checksum(header.src, header.dst, ICMPV6, &message).to_be_bytes();
    message[2..4].copy_from_slice(&sum);
    Ok(ipv6::write_header(&header, &message))
}

fn fixed_length(kind: u8) -> Option<usize> {
    match kind {
        ROUTER_SOLICITATION => Some(8),
        ROUTER_ADVERTISEMENT => Some(16),
        SOLICITATION | ADVERTISEMENT => Some(FIXED),
        REDIRECT => Some(40),
        _ => None,
    }
}

fn relinked_options(
    options: &[u8],
    swap: &mut impl FnMut(LinkLayer) -> Option<LinkLayer>,
) -> Result<Vec<u8>, Error> {
    let mut rest = options;
    let mut relinked = Vec::new();
    while let [kind, units, ..] = *rest {
        let size = usize::from(units) * OPTION_UNIT;
        if size == 0 {
            return Err(Error::EmptyOption);
        }
        let (option, after) = rest.split_at_checked(size).ok_or(Error::TooShort(options.len()))?;
        relinked.extend(relinked_option(kind, option, swap));
        rest = after;
    }
    match rest {
        [] => Ok(relinked),
        _ => Err(Error::TooShort(options.len())),
    }
}

fn relinked_option(
    kind: u8,
    option: &[u8],
    swap: &mut impl FnMut(LinkLayer) -> Option<LinkLayer>,
) -> Vec<u8> {
    let link = [SOURCE_LINK, TARGET_LINK].contains(&kind).then(|| link_layer(option)).flatten();
    let Some(link) = link else { return option.to_vec() };
    swap(link).map_or_else(Vec::new, |link| match link {
        LinkLayer::Ethernet(mac) => [&[kind, ETHERNET_UNITS][..], &mac].concat(),
        LinkLayer::Station(station) => link_option(kind, station).to_vec(),
    })
}

fn link_layer(option: &[u8]) -> Option<LinkLayer> {
    match option {
        &[_, ETHERNET_UNITS, a, b, c, d, e, f] => Some(LinkLayer::Ethernet([a, b, c, d, e, f])),
        _ => station(option).ok().map(LinkLayer::Station),
    }
}

fn flags(advertisement: &Advertisement) -> u8 {
    [(advertisement.router, ROUTER), (advertisement.solicited, SOLICITED)]
        .into_iter()
        .chain([(advertisement.overrides, OVERRIDE)])
        .filter_map(|(set, flag)| set.then_some(flag))
        .fold(0, |flags, flag| flags | flag)
}

fn link_option(kind: u8, link: Address) -> [u8; LINK_OPTION] {
    let address = link.ham_addr();
    let octets = address.as_bytes();
    let mut option = [0; LINK_OPTION];
    option[..2].copy_from_slice(&[kind, LINK_UNITS]);
    option[2..2 + octets.len()].copy_from_slice(octets);
    option
}

#[cfg(test)]
mod tests;

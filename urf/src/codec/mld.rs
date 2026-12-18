// SPDX-License-Identifier: ISC

use std::net::Ipv6Addr;

use crate::codec::igmp::record_membership;
use crate::codec::ipv6::{ICMPV6, Packet};
use crate::types::ip::Membership;

const V1_REPORT: u8 = 131;
const V1_DONE: u8 = 132;
const V2_REPORT: u8 = 143;
const V1: usize = 24;
const V2_HEADER: usize = 8;
const RECORD: usize = 20;
const SOURCE: usize = 16;
const WORD: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("MLD message too short: {0} bytes")]
    TooShort(usize),
    #[error("MLD checksum does not match")]
    Checksum,
}

pub fn parse(packet: &Packet<'_>) -> Result<Vec<Membership<Ipv6Addr>>, Error> {
    let message = packet.upper;
    let kind = match (packet.protocol, message.first()) {
        (ICMPV6, Some(&kind @ (V1_REPORT | V1_DONE | V2_REPORT))) => kind,
        _ => return Ok(Vec::new()),
    };
    if !packet.sums() {
        return Err(Error::Checksum);
    }
    if kind == V2_REPORT {
        return records(message);
    }
    let fixed: &[u8; V1] = message.first_chunk().ok_or(Error::TooShort(message.len()))?;
    let [_, _, _, _, _, _, _, _, group @ ..] = *fixed;
    let group = Ipv6Addr::from(group);
    Ok(vec![if kind == V1_REPORT { Membership::Join(group) } else { Membership::Leave(group) }])
}

fn records(message: &[u8]) -> Result<Vec<Membership<Ipv6Addr>>, Error> {
    let short = || Error::TooShort(message.len());
    let (header, mut rest) = message.split_first_chunk::<V2_HEADER>().ok_or_else(short)?;
    let count = u16::from_be_bytes([header[6], header[7]]);
    let mut changes = Vec::new();
    for _ in 0..count {
        let (record, after) = rest.split_first_chunk::<RECORD>().ok_or_else(short)?;
        let [kind, aux, s0, s1, group @ ..] = *record;
        let sources = usize::from(u16::from_be_bytes([s0, s1]));
        rest = after.get(SOURCE * sources + WORD * usize::from(aux)..).ok_or_else(short)?;
        changes.extend(record_membership(kind, sources, Ipv6Addr::from(group)));
    }
    Ok(changes)
}

#[cfg(test)]
mod tests;

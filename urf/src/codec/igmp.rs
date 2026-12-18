// SPDX-License-Identifier: ISC

use std::net::Ipv4Addr;

const V1_REPORT: u8 = 0x12;
const V2_REPORT: u8 = 0x16;
const V2_LEAVE: u8 = 0x17;
const V3_REPORT: u8 = 0x22;
const MODE_IS_INCLUDE: u8 = 1;
const MODE_IS_EXCLUDE: u8 = 2;
const CHANGE_TO_INCLUDE: u8 = 3;
const CHANGE_TO_EXCLUDE: u8 = 4;
const ALLOW_NEW_SOURCES: u8 = 5;
const HEADER: usize = 8;
const RECORD: usize = 8;
const WORD: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Membership {
    Join(Ipv4Addr),
    Leave(Ipv4Addr),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("IGMP message too short: {0} bytes")]
    TooShort(usize),
    #[error("IGMP checksum does not match")]
    Checksum,
}

pub fn parse(message: &[u8]) -> Result<Vec<Membership>, Error> {
    let header: &[u8; HEADER] = message.first_chunk().ok_or(Error::TooShort(message.len()))?;
    if !sums_whole(message) {
        return Err(Error::Checksum);
    }
    let group = Ipv4Addr::new(header[4], header[5], header[6], header[7]);
    match header[0] {
        V1_REPORT | V2_REPORT => Ok(vec![Membership::Join(group)]),
        V2_LEAVE => Ok(vec![Membership::Leave(group)]),
        V3_REPORT => records(message, u16::from_be_bytes([header[6], header[7]])),
        _ => Ok(Vec::new()),
    }
}

fn records(message: &[u8], count: u16) -> Result<Vec<Membership>, Error> {
    let short = || Error::TooShort(message.len());
    let mut rest = &message[HEADER..];
    let mut changes = Vec::new();
    for _ in 0..count {
        let record: &[u8; RECORD] = rest.first_chunk().ok_or_else(short)?;
        let sources = usize::from(u16::from_be_bytes([record[2], record[3]]));
        let length = RECORD + WORD * (sources + usize::from(record[1]));
        rest = rest.get(length..).ok_or_else(short)?;
        let group = Ipv4Addr::new(record[4], record[5], record[6], record[7]);
        changes.extend(membership(record[0], sources, group));
    }
    Ok(changes)
}

fn membership(kind: u8, sources: usize, group: Ipv4Addr) -> Option<Membership> {
    match (kind, sources) {
        (MODE_IS_EXCLUDE | CHANGE_TO_EXCLUDE, _) => Some(Membership::Join(group)),
        (MODE_IS_INCLUDE | CHANGE_TO_INCLUDE, 0) => Some(Membership::Leave(group)),
        (MODE_IS_INCLUDE | CHANGE_TO_INCLUDE | ALLOW_NEW_SOURCES, _) => {
            Some(Membership::Join(group))
        }
        _ => None,
    }
}

fn sums_whole(bytes: &[u8]) -> bool {
    let mut sum: u32 = bytes
        .chunks(2)
        .map(|pair| u32::from(u16::from_be_bytes([pair[0], *pair.get(1).unwrap_or(&0)])))
        .sum();
    while sum > 0xFFFF {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    sum == 0xFFFF
}

#[cfg(test)]
mod tests;

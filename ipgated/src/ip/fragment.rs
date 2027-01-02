// SPDX-License-Identifier: ISC

use bytes::Bytes;
use urf::ip::HEADER;

use super::{checksum, is_ipv4};

const DONT_FRAGMENT: u16 = 0x4000;
const MORE_FRAGMENTS: u16 = 0x2000;
const LARGEST_OFFSET: u16 = 0x1FFF;
const BLOCK: usize = 8;

const END_OF_OPTIONS: u8 = 0;
const NO_OPERATION: u8 = 1;
const COPIED: u8 = 0x80;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Uncut {
    MayNot,
    Cannot,
}

pub(crate) fn cut(packet: &[u8], most: usize) -> Result<Vec<Bytes>, Uncut> {
    let (first_header, mut data) = split(packet).ok_or(Uncut::Cannot)?;
    let mut flags_and_offset = u16::from_be_bytes([first_header[6], first_header[7]]);
    if flags_and_offset & DONT_FRAGMENT != 0 {
        return Err(Uncut::MayNot);
    }
    let later_header = later_header(first_header).ok_or(Uncut::Cannot)?;
    let mut header = first_header;
    let mut fragments = Vec::new();
    while header.len() + data.len() > most {
        let blocks = most.saturating_sub(header.len()) / BLOCK;
        let offset = usize::from(flags_and_offset & LARGEST_OFFSET) + blocks;
        if blocks == 0 || offset > usize::from(LARGEST_OFFSET) {
            return Err(Uncut::Cannot);
        }
        let (now, rest) = data.split_at(blocks * BLOCK);
        fragments.push(fragment(header, flags_and_offset | MORE_FRAGMENTS, now)?);
        flags_and_offset += u16::try_from(blocks).map_err(|_| Uncut::Cannot)?;
        (header, data) = (&later_header, rest);
    }
    fragments.push(fragment(header, flags_and_offset, data)?);
    Ok(fragments)
}

fn split(packet: &[u8]) -> Option<(&[u8], &[u8])> {
    let fixed = packet.first_chunk::<HEADER>().filter(|_| is_ipv4(packet))?;
    let length = usize::from(fixed[0] & 0x0F) * 4;
    let total = usize::from(u16::from_be_bytes([fixed[2], fixed[3]]));
    packet.get(..total)?.split_at_checked(length).filter(|_| length >= HEADER)
}

fn later_header(first: &[u8]) -> Option<Vec<u8>> {
    let (fixed, mut options) = first.split_at_checked(HEADER)?;
    let mut later = fixed.to_vec();
    while let Some(&kind) = options.first().filter(|kind| **kind != END_OF_OPTIONS) {
        let length = match kind {
            NO_OPERATION => 1,
            _ => options.get(1).map(|length| usize::from(*length)).filter(|length| *length >= 2)?,
        };
        let (option, rest) = options.split_at_checked(length)?;
        if kind & COPIED != 0 {
            later.extend_from_slice(option);
        }
        options = rest;
    }
    later.resize(later.len().next_multiple_of(4), END_OF_OPTIONS);
    later[0] = first[0] & 0xF0 | u8::try_from(later.len() / 4).ok()?;
    Some(later)
}

fn fragment(header: &[u8], flags_and_offset: u16, data: &[u8]) -> Result<Bytes, Uncut> {
    let total = u16::try_from(header.len() + data.len()).map_err(|_| Uncut::Cannot)?;
    let mut fragment = header.to_vec();
    fragment[2..4].copy_from_slice(&total.to_be_bytes());
    fragment[6..8].copy_from_slice(&flags_and_offset.to_be_bytes());
    fragment[10..12].fill(0);
    let sum = checksum::internet(&[&fragment]).to_be_bytes();
    fragment[10..12].copy_from_slice(&sum);
    fragment.extend_from_slice(data);
    Ok(fragment.into())
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod properties;

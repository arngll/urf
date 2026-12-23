// SPDX-License-Identifier: ISC

use std::time::{Duration, Instant};

use urf::codec::ipv6;
use urf::types::arngll::Address;
use urf::wire::arngll::Destination;

use super::{Unpacked, compress, compress_header, decompress, unpack};

const FRAG1: u8 = 0b1100_0000;
const FRAGN: u8 = 0b1110_0000;
const FRAG_MASK: u8 = 0b1111_1000;
const FRAG1_HEADER: usize = 4;
const FRAGN_HEADER: usize = 5;
const UNCOMPRESSED: u8 = 0x41;
const IPHC: u8 = 0b0110_0000;
const IPHC_MASK: u8 = 0b1110_0000;
const UNIT: usize = 8;
const IPV6_HEADER: usize = 40;
const LEAST: usize = 40;
const MOST: usize = 1280;
const SIZE_BITS: u16 = 0x07FF;
const TIMEOUT: Duration = Duration::from_secs(60);
const PENDING: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Error {
    TooShort(usize),
    Dispatch(u8),
    Size(usize),
    Past,
    Unaligned,
    NotIpv6,
    Header(super::Error),
}

pub(crate) fn cut(
    packet: &[u8],
    source: Address,
    destination: Destination,
    room: usize,
    tag: u16,
) -> Option<Vec<Vec<u8>>> {
    let (header, payload) = ipv6::header(packet).ok()?;
    let (head, used) = compress_header(&header, payload, source, destination);
    let rest = &payload[used..];
    if head.len() + rest.len() <= room {
        return Some(vec![compress(&header, payload, source, destination)]);
    }
    let size = u16::try_from(IPV6_HEADER + payload.len()).ok().filter(|&size| size <= SIZE_BITS)?;
    let first = (room.checked_sub(FRAG1_HEADER + head.len())? / UNIT * UNIT).min(rest.len());
    let later = Some(room.checked_sub(FRAGN_HEADER)? / UNIT * UNIT).filter(|&later| later > 0)?;
    let before = IPV6_HEADER + used + first;
    let mut frames = vec![[&fragment_header(FRAG1, size, tag)[..], &head, &rest[..first]].concat()];
    for (n, chunk) in rest[first..].chunks(later).enumerate() {
        let offset = u8::try_from((before + n * later) / UNIT).ok()?;
        frames.push([&fragment_header(FRAGN, size, tag)[..], &[offset], chunk].concat());
    }
    Some(frames)
}

fn fragment_header(kind: u8, size: u16, tag: u16) -> [u8; FRAG1_HEADER] {
    let ([high, low], [tag_high, tag_low]) = (size.to_be_bytes(), tag.to_be_bytes());
    [kind | high, low, tag_high, tag_low]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Key {
    source: Address,
    destination: Destination,
    size: usize,
    tag: u16,
}

#[derive(Debug)]
struct Pending {
    key: Key,
    started: Instant,
    buffer: Vec<u8>,
    got: Vec<(usize, usize)>,
}

impl Pending {
    fn restart(&mut self, now: Instant) {
        self.buffer.fill(0);
        self.got.clear();
        self.started = now;
    }

    fn overlaps(&self, offset: usize, end: usize) -> bool {
        self.got.iter().any(|&(at, length)| offset < at + length && at < end)
    }

    fn whole(&self) -> bool {
        self.got.iter().map(|&(_, length)| length).sum::<usize>() == self.key.size
    }
}

#[derive(Debug, Default)]
pub(crate) struct Reassembly {
    pending: Vec<Pending>,
    dropped: u64,
}

impl Reassembly {
    pub(crate) fn heard(
        &mut self,
        now: Instant,
        frame: &[u8],
        source: Address,
        destination: Destination,
    ) -> Result<Option<Vec<u8>>, Error> {
        let (&first, rest) = frame.split_first().ok_or(Error::TooShort(frame.len()))?;
        match first {
            UNCOMPRESSED => {
                ipv6::header(rest).map(|_| Some(rest.to_vec())).map_err(|_| Error::NotIpv6)
            }
            kind if kind & IPHC_MASK == IPHC => {
                decompress(frame, source, destination).map(Some).map_err(Error::Header)
            }
            kind if kind & FRAG_MASK == FRAG1 => self.first(now, frame, source, destination),
            kind if kind & FRAG_MASK == FRAGN => self.later(now, frame, source, destination),
            other => Err(Error::Dispatch(other)),
        }
    }

    fn first(
        &mut self,
        now: Instant,
        frame: &[u8],
        source: Address,
        destination: Destination,
    ) -> Result<Option<Vec<u8>>, Error> {
        let (fields, rest) = frame.split_first_chunk().ok_or(Error::TooShort(frame.len()))?;
        let key = keyed(fields, source, destination)?;
        let unpacked = unpack(rest, source, destination, Some(key.size)).map_err(Error::Header)?;
        let Unpacked { header, udp, data } = unpacked;
        let fixed = ipv6::write_header(&header, &vec![0; key.size - IPV6_HEADER]);
        self.place(now, key, 0, &[&fixed[..IPV6_HEADER], &udp, data].concat())
    }

    fn later(
        &mut self,
        now: Instant,
        frame: &[u8],
        source: Address,
        destination: Destination,
    ) -> Result<Option<Vec<u8>>, Error> {
        let (fields, rest) =
            frame.split_first_chunk::<FRAGN_HEADER>().ok_or(Error::TooShort(frame.len()))?;
        let [a, b, c, d, offset] = *fields;
        let key = keyed(&[a, b, c, d], source, destination)?;
        self.place(now, key, usize::from(offset) * UNIT, rest)
    }

    fn place(
        &mut self,
        now: Instant,
        key: Key,
        offset: usize,
        bytes: &[u8],
    ) -> Result<Option<Vec<u8>>, Error> {
        let end = offset + bytes.len();
        if end > key.size {
            return Err(Error::Past);
        }
        if end < key.size && !bytes.len().is_multiple_of(UNIT) {
            return Err(Error::Unaligned);
        }
        let at = self.index_for(now, key);
        let pending = &mut self.pending[at];
        if pending.got.contains(&(offset, bytes.len())) {
            return Ok(None);
        }
        if pending.overlaps(offset, end) {
            pending.restart(now);
            self.dropped += 1;
        }
        pending.buffer[offset..end].copy_from_slice(bytes);
        pending.got.push((offset, bytes.len()));
        Ok(pending.whole().then(|| self.pending.remove(at).buffer))
    }

    fn index_for(&mut self, now: Instant, key: Key) -> usize {
        if let Some(at) = self.pending.iter().position(|pending| pending.key == key) {
            return at;
        }
        if self.pending.len() == PENDING {
            let oldest = self.pending.iter().enumerate().min_by_key(|(_, pending)| pending.started);
            let oldest = oldest.map_or(0, |(at, _)| at);
            self.pending.remove(oldest);
            self.dropped += 1;
        }
        let buffer = vec![0; key.size];
        self.pending.push(Pending { key, started: now, buffer, got: Vec::new() });
        self.pending.len() - 1
    }

    pub(crate) fn tick(&mut self, now: Instant) {
        let late = self.pending.extract_if(.., |pending| now >= pending.started + TIMEOUT);
        self.dropped += late.count() as u64;
    }

    pub(crate) fn take_dropped(&mut self) -> u64 {
        std::mem::take(&mut self.dropped)
    }

    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.pending.iter().map(|pending| pending.started + TIMEOUT).min()
    }
}

fn keyed(
    fields: &[u8; FRAG1_HEADER],
    source: Address,
    destination: Destination,
) -> Result<Key, Error> {
    let [high, low, tag_high, tag_low] = *fields;
    let size = usize::from(u16::from_be_bytes([high, low]) & SIZE_BITS);
    if !(LEAST..=MOST).contains(&size) {
        return Err(Error::Size(size));
    }
    Ok(Key { source, destination, size, tag: u16::from_be_bytes([tag_high, tag_low]) })
}

#[cfg(test)]
mod tests;

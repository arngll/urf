// SPDX-License-Identifier: ISC

//! ARNCE-encoded amateur radio addresses.
//!
//! A `HamAddr` encodes a callsign as 1–4 big-endian u16 chunks, stored in
//! a fixed `[u8; 8]` array.  Trailing zero chunks are compressed: a 6-char
//! callsign uses 4 bytes on the wire (2 chunks), while a 9-char callsign
//! with suffix uses 6 bytes (3 chunks).
//!
//! Reference: ARNCE spec (n6drc-arnce.md).

use std::fmt;

use super::ham_char::{Chunk, HamChar};

// ---------------------------------------------------------------------------
// Error
// ---------------------------------------------------------------------------

/// Error returned when a string or byte sequence cannot be parsed as a `HamAddr`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// A character in the input is not in the ARNCE character set.
    #[error("invalid ARNCE character 0x{1:02X} at position {0}")]
    InvalidChar(usize, u8),
    /// The callsign is too long (more than 12 ARNCE characters / 4 chunks).
    #[error("callsign exceeds 12 ARNCE characters")]
    TooLong,
    /// Byte slice has an invalid length (must be 2, 4, 6, or 8).
    #[error("invalid byte length {0} (must be 2, 4, 6, or 8)")]
    InvalidLength(usize),
    /// The empty address, which names nobody and must not go on the wire.
    #[error("the empty address names nobody")]
    Empty,
    /// A special address that this link layer does not accept: a
    /// temporary short address, or one the specification reserves.  The
    /// value is its first chunk.
    #[error("reserved HAM-64 address {0:04X}-...")]
    Reserved(u16),
}

/// What a HAM-64 address is, by its first chunk (ARNCE, special
/// addresses): a station's callsign, or one of the special forms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// All zero: an unspecified callsign, never sent.
    Empty,
    /// A callsign: every chunk is a valid encoding, and none follows a
    /// zero chunk.
    Station,
    /// A temporary short address, `0001` to `0639`, leased from a
    /// coordinator; not supported here, so invalid when received.
    Short(u16),
    /// All nodes, `FFFF-0000-0000-0000`.
    Broadcast,
    /// An IPv6 multicast group, `FAxx-xxxx-xxxx-xxxx`.
    Ipv6Multicast,
    /// An IPv4 multicast group, `FBxx-xxxx-0000-0000`.
    Ipv4Multicast,
    /// A special address the specification does not define, or a
    /// callsign form with a chunk that is not one.
    Reserved,
}

// ---------------------------------------------------------------------------
// HamAddr
// ---------------------------------------------------------------------------

/// An ARNCE-encoded address: 1–4 big-endian u16 chunks in 8 bytes.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct HamAddr([u8; 8]);

impl HamAddr {
    /// The empty (all-zero) address.
    pub const EMPTY: Self = Self([0; 8]);

    /// The all-nodes broadcast address, `FFFF-0000-0000-0000`.
    pub const BROADCAST: Self = Self([0xFF, 0xFF, 0, 0, 0, 0, 0, 0]);

    /// Construct from four u16 chunks (big-endian).
    pub(crate) fn from_chunks(chunks: [u16; 4]) -> Self {
        let mut bytes = [0u8; 8];
        for (i, &c) in chunks.iter().enumerate() {
            let be = c.to_be_bytes();
            bytes[i * 2] = be[0];
            bytes[i * 2 + 1] = be[1];
        }
        Self(bytes)
    }

    /// Parse a callsign string into an ARNCE address.
    ///
    /// Accepts A–Z (case-insensitive), 0–9, `/`, `-`.  Up to 12 characters
    /// (4 chunks).  Shorter strings are NUL-padded; the empty string
    /// names nobody and is refused.
    pub fn try_from_callsign(s: &str) -> Result<Self, Error> {
        let bytes = s.as_bytes();
        if bytes.is_empty() {
            return Err(Error::Empty);
        }
        if bytes.len() > 12 {
            return Err(Error::TooLong);
        }

        let mut chars = [HamChar::NUL; 12];
        for (i, &b) in bytes.iter().enumerate() {
            chars[i] = HamChar::from_ascii(b).ok_or(Error::InvalidChar(i, b))?;
        }

        Ok(Self::from_ham_chars(&chars))
    }

    /// Encode a NUL-padded array of 12 HamChars into a HamAddr.
    fn from_ham_chars(chars: &[HamChar; 12]) -> Self {
        let mut chunks = [0u16; 4];
        for (i, group) in chars.as_chunks::<3>().0.iter().enumerate() {
            chunks[i] = u16::from(Chunk([group[0], group[1], group[2]]));
        }
        Self::from_chunks(chunks)
    }

    /// The callsign this address encodes, as text: the form the
    /// session interface uses for a HAM-64 address.
    pub fn to_callsign(&self) -> String {
        let mut out = String::new();
        for chunk in self.chunks() {
            let Ok(chunk) = Chunk::try_from(chunk) else {
                break;
            };
            for c in chunk.0 {
                if c.is_nul() {
                    return out;
                }
                out.push(c.to_ascii() as char);
            }
        }
        out
    }

    /// Parse an address of 2, 4, 6 or 8 bytes: a station's callsign, the
    /// broadcast address, or a multicast group.  The empty address,
    /// temporary short addresses and the reserved forms are refused, as
    /// the specification requires of a receiver.
    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        if !matches!(bytes.len(), 2 | 4 | 6 | 8) {
            return Err(Error::InvalidLength(bytes.len()));
        }
        let mut octets = [0u8; 8];
        octets[..bytes.len()].copy_from_slice(bytes);
        let address = Self(octets);
        match address.kind() {
            Kind::Station | Kind::Broadcast | Kind::Ipv6Multicast | Kind::Ipv4Multicast => {
                Ok(address)
            }
            Kind::Empty => Err(Error::Empty),
            Kind::Short(_) | Kind::Reserved => Err(Error::Reserved(address.chunk(0))),
        }
    }

    /// What this address is, by its first chunk.
    pub fn kind(&self) -> Kind {
        let [first, second, third, fourth] = self.chunks();
        match first {
            // A callsign: valid chunks, then zeros to the end.
            0x0640..=0xF9FF if callsign_tail([second, third, fourth]) => Kind::Station,
            0xFA00..=0xFAFF => Kind::Ipv6Multicast,
            0xFB00..=0xFBFF if third == 0 && fourth == 0 => Kind::Ipv4Multicast,
            _ if second == 0 && third == 0 && fourth == 0 => zero_tail_kind(first),
            _ => Kind::Reserved,
        }
    }

    /// The four u16 chunks (big-endian).
    pub fn chunks(&self) -> [u16; 4] {
        [self.chunk(0), self.chunk(1), self.chunk(2), self.chunk(3)]
    }

    /// A single chunk by index (0–3).
    fn chunk(self, i: usize) -> u16 {
        u16::from_be_bytes([self.0[i * 2], self.0[i * 2 + 1]])
    }

    /// The minimum byte length needed to encode this address (2, 4, 6, or 8).
    pub fn len(&self) -> usize {
        if self.chunk(3) != 0 {
            8
        } else if self.chunk(2) != 0 {
            6
        } else if self.chunk(1) != 0 {
            4
        } else {
            2
        }
    }

    /// True if this is the empty address.
    pub fn is_empty(&self) -> bool {
        self.0 == [0; 8]
    }

    /// Whether this names one station.  Only a unicast frame is
    /// acknowledged at the MAC.
    pub fn is_unicast(&self) -> bool {
        self.kind() == Kind::Station
    }

    /// The trimmed byte representation (2, 4, 6, or 8 bytes).
    pub fn as_bytes(&self) -> &[u8] {
        &self.0[..self.len()]
    }
}

/// Display as trimmed hex with dashes: `5CAC-70F8`.
impl fmt::Display for HamAddr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let n_chunks = self.len() / 2;
        for i in 0..n_chunks {
            if i > 0 {
                f.write_str("-")?;
            }
            write!(f, "{:04X}", self.chunk(i))?;
        }
        Ok(())
    }
}

impl fmt::Debug for HamAddr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "HamAddr({self})")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Group {
    Ipv4([u8; 3]),
    Ipv6([u8; 7]),
}

impl Group {
    pub fn of(address: HamAddr) -> Option<Self> {
        let [_, a, b, c, d, e, f, g] = address.0;
        match address.kind() {
            Kind::Ipv4Multicast => Some(Self::Ipv4([c, b, a])),
            Kind::Ipv6Multicast => Some(Self::Ipv6([g, f, e, d, c, b, a])),
            Kind::Empty | Kind::Station | Kind::Short(_) | Kind::Broadcast | Kind::Reserved => None,
        }
    }
}

impl From<Group> for HamAddr {
    fn from(group: Group) -> Self {
        Self(match group {
            Group::Ipv4([c, b, a]) => [0xFB, a, b, c, 0, 0, 0, 0],
            Group::Ipv6([g, f, e, d, c, b, a]) => [0xFA, a, b, c, d, e, f, g],
        })
    }
}

impl fmt::Display for Group {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        HamAddr::from(*self).fmt(f)
    }
}

fn zero_tail_kind(first: u16) -> Kind {
    match first {
        0 => Kind::Empty,
        0x0001..=0x0639 => Kind::Short(first),
        0xFFFF => Kind::Broadcast,
        _ => Kind::Reserved,
    }
}

fn callsign_tail(rest: [u16; 3]) -> bool {
    let callsign = rest.iter().take_while(|chunk| (0x0640..=0xF9FF).contains(*chunk)).count();
    rest[callsign..].iter().all(|&chunk| chunk == 0)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests;

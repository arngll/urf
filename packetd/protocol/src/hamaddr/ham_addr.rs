//! ARNCE-encoded amateur radio addresses.
//!
//! A `HamAddr` encodes a callsign as 1–4 big-endian u16 chunks, stored in
//! a fixed `[u8; 8]` array.  Trailing zero chunks are compressed: a 6-char
//! callsign uses 4 bytes on the wire (2 chunks), while a 9-char callsign
//! with suffix uses 6 bytes (3 chunks).
//!
//! Reference: ARNCE spec (n6drc-arnce.md).

use std::fmt;

use winnow::combinator::{eof, repeat, terminated};
use winnow::error::ParserError;
use winnow::prelude::*;

use crate::hamaddr::ham_char::{Chunk, HamChar};
use crate::wire::{self, Input};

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
    /// A special address this link layer does not take: a temporary
    /// short address, or one the specification reserves.  Names its
    /// first chunk.
    #[error("reserved HAM-64 address {0:04X}-...")]
    Reserved(u16),
}

impl<'a> ParserError<Input<'a>> for Error {
    type Inner = Self;

    /// Reached only where the bytes are not two, four, six or eight:
    /// none, an odd one over, or more than eight.  They are this many.
    fn from_input(input: &Input<'a>) -> Self {
        Self::InvalidLength(wire::whole(input))
    }

    fn into_inner(self) -> Result<Self, Self> {
        Ok(self)
    }
}

/// What a HAM-64 address is, by its first chunk (ARNCE, special
/// addresses): a station's callsign, or one of the special forms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// All zero: an unspecified callsign, never sent.
    Empty,
    /// A callsign: every chunk a valid encoding, none after a zero one.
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
        for chunk in self.chunks().into_iter().take(self.len() / 2) {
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

    /// An address off the wire: 2, 4, 6 or 8 bytes, a station's
    /// callsign, the broadcast, or a multicast group.  The empty
    /// address, a temporary short address and the reserved forms are
    /// refused, as the specification says a receiver must.
    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        Self::parser(&mut Input::new(bytes))
    }

    /// One to four chunks, the whole input, as an address of the kinds
    /// this link layer takes.
    fn parser(input: &mut Input<'_>) -> Result<Self, Error> {
        let chunks: Vec<[u8; 2]> =
            terminated(repeat(1..=4, wire::array::<2, _>), eof).parse_next(input)?;
        let mut octets = [0u8; 8];
        for (slot, byte) in octets.iter_mut().zip(chunks.iter().flatten()) {
            *slot = *byte;
        }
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
        let rest_zero = second == 0 && third == 0 && fourth == 0;
        match first {
            0 if rest_zero => Kind::Empty,
            0x0001..=0x0639 if rest_zero => Kind::Short(first),
            0x0640..=0xF9FF => {
                // A callsign: valid chunks, then zeros to the end.
                let mut seen_zero = false;
                for chunk in [second, third, fourth] {
                    match chunk {
                        0 => seen_zero = true,
                        0x0640..=0xF9FF if !seen_zero => {}
                        _ => return Kind::Reserved,
                    }
                }
                Kind::Station
            }
            0xFA00..=0xFAFF => Kind::Ipv6Multicast,
            0xFB00..=0xFBFF if third == 0 && fourth == 0 => Kind::Ipv4Multicast,
            0xFFFF if rest_zero => Kind::Broadcast,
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

    /// The full 8-byte representation.
    pub fn octets(&self) -> [u8; 8] {
        self.0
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

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::callsign::Callsign;

    // --- Spec test vectors ---

    // N6DRC → 5CAC-70F8
    #[test]
    fn an_address_is_known_by_its_first_chunk_as_the_specification_says() {
        assert_eq!(HamAddr::EMPTY.kind(), Kind::Empty);
        assert_eq!(
            HamAddr::try_from_callsign("N6DRC").unwrap().kind(),
            Kind::Station
        );
        assert_eq!(
            HamAddr::from_chunks([0x0001, 0, 0, 0]).kind(),
            Kind::Short(1)
        );
        assert_eq!(
            HamAddr::from_chunks([0x0639, 0, 0, 0]).kind(),
            Kind::Short(0x0639)
        );
        assert_eq!(HamAddr::BROADCAST.kind(), Kind::Broadcast);
        // ff02::1 and 224.0.0.251, the specification's examples.
        assert_eq!(
            HamAddr::from_chunks([0xFA01, 0, 0, 0]).kind(),
            Kind::Ipv6Multicast
        );
        assert_eq!(
            HamAddr::from_chunks([0xFBFB, 0, 0, 0]).kind(),
            Kind::Ipv4Multicast
        );
        // Reserved: the undefined specials, and callsign forms that
        // are not callsigns.
        assert_eq!(
            HamAddr::from_chunks([0xFC00, 0, 0, 0]).kind(),
            Kind::Reserved
        );
        assert_eq!(
            HamAddr::from_chunks([0xFFFF, 1, 0, 0]).kind(),
            Kind::Reserved
        );
        assert_eq!(
            HamAddr::from_chunks([0x0001, 1, 0, 0]).kind(),
            Kind::Reserved
        );
        assert_eq!(
            HamAddr::from_chunks([0x0000, 0x5CAC, 0, 0]).kind(),
            Kind::Reserved
        );
        assert_eq!(
            HamAddr::from_chunks([0x5CAC, 0x0001, 0, 0]).kind(),
            Kind::Reserved
        );
        assert_eq!(
            HamAddr::from_chunks([0x5CAC, 0, 0x70F8, 0]).kind(),
            Kind::Reserved
        );
        assert_eq!(
            HamAddr::from_chunks([0xFBFB, 0, 1, 0]).kind(),
            Kind::Reserved
        );
    }

    #[test]
    fn off_the_wire_only_stations_the_broadcast_and_multicast_groups_are_taken() {
        assert_eq!(
            HamAddr::parse(&[0x5C, 0xAC, 0x70, 0xF8]).map(|a| a.kind()),
            Ok(Kind::Station)
        );
        assert_eq!(HamAddr::parse(&[0xFF, 0xFF]), Ok(HamAddr::BROADCAST));
        assert_eq!(
            HamAddr::parse(&[0xFA, 0x01]).map(|a| a.kind()),
            Ok(Kind::Ipv6Multicast)
        );
        assert_eq!(
            HamAddr::parse(&[0xFB, 0xFB]).map(|a| a.kind()),
            Ok(Kind::Ipv4Multicast)
        );
        assert_eq!(HamAddr::parse(&[0x00, 0x00]), Err(Error::Empty));
        assert_eq!(HamAddr::parse(&[0x00, 0x01]), Err(Error::Reserved(0x0001)));
        assert_eq!(HamAddr::parse(&[0xFC, 0x00]), Err(Error::Reserved(0xFC00)));
        assert_eq!(
            HamAddr::parse(&[0x5C, 0xAC, 0x00, 0x01]),
            Err(Error::Reserved(0x5CAC))
        );
        assert_eq!(HamAddr::try_from_callsign(""), Err(Error::Empty));
    }

    #[test]
    fn only_a_station_s_address_is_unicast() {
        assert!(HamAddr::try_from_callsign("N6DRC").unwrap().is_unicast());
        assert!(!HamAddr::EMPTY.is_unicast());
        assert!(!HamAddr::BROADCAST.is_unicast(), "all nodes");
        assert!(
            !HamAddr::from_chunks([0xFA01, 0, 0, 0]).is_unicast(),
            "ff02::1"
        );
        assert!(
            !HamAddr::from_chunks([0xFBE0, 0x0001, 0, 0]).is_unicast(),
            "224.0.0.1"
        );
    }

    #[test]
    fn encode_n6drc() {
        let call = Callsign::try_from("N6DRC").unwrap();
        let addr = HamAddr::try_from_callsign(&call.to_string()).unwrap();
        assert_eq!(addr.chunks(), [0x5CAC, 0x70F8, 0, 0]);
        assert_eq!(addr.to_string(), "5CAC-70F8");
        assert_eq!(addr.len(), 4);
    }

    // D9K → 1EAB
    #[test]
    fn encode_d9k() {
        let call = Callsign::try_from("D9K").unwrap();
        let addr = HamAddr::try_from_callsign(&call.to_string()).unwrap();
        assert_eq!(addr.chunks(), [0x1EAB, 0, 0, 0]);
        assert_eq!(addr.to_string(), "1EAB");
        assert_eq!(addr.len(), 2);
    }

    // NA1SS → 57C4-79B8
    #[test]
    fn encode_na1ss() {
        let call = Callsign::try_from("NA1SS").unwrap();
        let addr = HamAddr::try_from_callsign(&call.to_string()).unwrap();
        assert_eq!(addr.chunks(), [0x57C4, 0x79B8, 0, 0]);
        assert_eq!(addr.to_string(), "57C4-79B8");
    }

    // KJ6QOH → 4671-6CA0
    #[test]
    fn encode_kj6qoh() {
        let call = Callsign::try_from("KJ6QOH").unwrap();
        let addr = HamAddr::try_from_callsign(&call.to_string()).unwrap();
        assert_eq!(addr.chunks(), [0x4671, 0x6CA0, 0, 0]);
        assert_eq!(addr.to_string(), "4671-6CA0");
    }

    // KJ6QOH/P → 4671-6CA0-E9C0 (via try_from_callsign, not From<Callsign>)
    #[test]
    fn encode_kj6qoh_portable() {
        let addr = HamAddr::try_from_callsign("KJ6QOH/P").unwrap();
        assert_eq!(addr.chunks(), [0x4671, 0x6CA0, 0xE9C0, 0]);
        assert_eq!(addr.to_string(), "4671-6CA0-E9C0");
        assert_eq!(addr.len(), 6);
    }

    // --- from_chunks roundtrip ---

    #[test]
    fn from_chunks_roundtrip() {
        let chunks = [0x5CAC, 0x70F8, 0, 0];
        let addr = HamAddr::from_chunks(chunks);
        assert_eq!(addr.chunks(), chunks);
    }

    // --- parse ---

    #[test]
    fn from_bytes_4() {
        let addr = HamAddr::parse(&[0x5C, 0xAC, 0x70, 0xF8]).unwrap();
        assert_eq!(addr.chunks(), [0x5CAC, 0x70F8, 0, 0]);
    }

    #[test]
    fn from_bytes_invalid_length() {
        assert!(HamAddr::parse(&[0x5C]).is_err());
        assert!(HamAddr::parse(&[0x5C, 0xAC, 0x70]).is_err());
    }

    // --- as_bytes trimming ---

    #[test]
    fn as_bytes_trimmed() {
        let addr = HamAddr::from_chunks([0x5CAC, 0x70F8, 0, 0]);
        assert_eq!(addr.as_bytes(), &[0x5C, 0xAC, 0x70, 0xF8]);
    }

    // --- empty ---

    #[test]
    fn empty_addr() {
        assert!(HamAddr::EMPTY.is_empty());
        assert_eq!(HamAddr::EMPTY.len(), 2);
        assert_eq!(HamAddr::EMPTY.to_string(), "0000");
    }

    // --- error cases ---

    #[test]
    fn invalid_char_rejected() {
        assert!(HamAddr::try_from_callsign("N6DRC!").is_err());
    }

    #[test]
    fn too_long_rejected() {
        assert!(HamAddr::try_from_callsign("ABCDEFGHIJKLM").is_err()); // 13 chars
    }

    // --- case insensitive ---

    #[test]
    fn case_insensitive() {
        let upper = HamAddr::try_from_callsign("N6DRC").unwrap();
        let lower = HamAddr::try_from_callsign("n6drc").unwrap();
        assert_eq!(upper, lower);
    }

    mod properties {
        use proptest::prelude::*;

        use super::*;
        use crate::strategy;

        /// A callsign as HAM-64 writes one: letters, digits, `/` and
        /// `-`, whose first chunk makes it a station's address.
        fn station() -> impl Strategy<Value = String> {
            "[A-Z0-9/-]{1,12}".prop_filter("a station's address", |text| {
                HamAddr::try_from_callsign(text).is_ok_and(|a| a.kind() == Kind::Station)
            })
        }

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(strategy::CASES))]

            #[test]
            fn a_callsign_reads_back_from_its_address(text in station()) {
                let address = HamAddr::try_from_callsign(&text).expect("filtered");
                prop_assert_eq!(address.to_callsign(), text);
                prop_assert_eq!(HamAddr::parse(address.as_bytes()), Ok(address));
            }

            #[test]
            fn any_bytes_or_text_are_an_address_or_are_refused(
                bytes in prop::collection::vec(any::<u8>(), 0..12),
                text in ".{0,14}",
            ) {
                if let Ok(address) = HamAddr::parse(&bytes) {
                    let _ = format!("{address} {address:?} {}", address.to_callsign());
                }
                if let Ok(address) = HamAddr::try_from_callsign(&text) {
                    let _ = format!("{address} {address:?} {}", address.to_callsign());
                }
            }
        }
    }
}

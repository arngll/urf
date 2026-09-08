//! Station identity — callsign plus SSID.
//!
//! A station is identified by a `Callsign` and an `Ssid` (Secondary Station
//! Identifier, 0–15).  Together they form an `Id`, which is the
//! protocol-agnostic logical identity of a station.  Wire encoding (shifted
//! ASCII, space-padded bytes) belongs to `WireId`.
//!
//! Parsing: `"CALL-N"` where N is 0–15; the `-N` suffix is optional and
//! defaults to SSID 0.  Display omits `-0`.

use std::fmt;

use bit_field::BitField;
use bitfield_struct::bitfield;

use crate::callsign::{self, Callsign};

// ---------------------------------------------------------------------------
// Ssid
// ---------------------------------------------------------------------------

/// Error returned when a value cannot be used as an SSID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SsidError {
    /// Value exceeded the maximum SSID of 15.
    OutOfRange(u8),
}

impl fmt::Display for SsidError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OutOfRange(v) => write!(f, "SSID {v} out of range (0–15)"),
        }
    }
}

impl std::error::Error for SsidError {}

/// An SSID (Secondary Station Identifier): a value in the range 0–15.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Ssid(pub(crate) u8);

impl Ssid {
    /// The value, 0–15.
    pub fn get(self) -> u8 {
        self.0
    }
}

impl TryFrom<u8> for Ssid {
    type Error = SsidError;

    fn try_from(v: u8) -> Result<Self, Self::Error> {
        if v > 15 {
            return Err(SsidError::OutOfRange(v));
        }
        Ok(Ssid(v))
    }
}

// ---------------------------------------------------------------------------
// Id
// ---------------------------------------------------------------------------

/// Error returned when a string cannot be parsed as a station `Id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    /// The callsign portion was invalid.
    Callsign(callsign::Error),
    /// The SSID portion could not be parsed as a number.
    SsidNotANumber,
    /// The SSID value was out of range.
    SsidOutOfRange(u8),
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Callsign(e) => write!(f, "invalid callsign: {e}"),
            Self::SsidNotANumber => f.write_str("SSID is not a valid integer"),
            Self::SsidOutOfRange(v) => write!(f, "SSID {v} out of range (0–15)"),
        }
    }
}

impl std::error::Error for ParseError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Callsign(e) => Some(e),
            _ => None,
        }
    }
}

impl From<callsign::Error> for ParseError {
    fn from(e: callsign::Error) -> Self {
        Self::Callsign(e)
    }
}

/// The logical identity of an amateur radio station: callsign plus SSID.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Id {
    pub(crate) call: Callsign,
    pub(crate) ssid: Ssid,
}

impl Id {
    pub fn new(call: Callsign, ssid: Ssid) -> Self {
        Self { call, ssid }
    }

    /// The callsign, without the SSID.
    pub fn callsign(&self) -> Callsign {
        self.call
    }

    /// The SSID.
    pub fn ssid(&self) -> Ssid {
        self.ssid
    }
}

impl From<Callsign> for Id {
    fn from(call: Callsign) -> Self {
        Id {
            call,
            ssid: Ssid(0),
        }
    }
}

impl TryFrom<&str> for Id {
    type Error = ParseError;

    fn try_from(s: &str) -> Result<Self, Self::Error> {
        let (call_str, ssid) = match s.rfind('-') {
            Some(pos) => {
                let ssid_str = &s[pos + 1..];
                let n: u8 = ssid_str.parse().map_err(|_| ParseError::SsidNotANumber)?;
                let ssid = Ssid::try_from(n)
                    .map_err(|SsidError::OutOfRange(v)| ParseError::SsidOutOfRange(v))?;
                (&s[..pos], ssid)
            }
            None => (s, Ssid(0)),
        };
        let call = Callsign::try_from(call_str)?;
        Ok(Id { call, ssid })
    }
}

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.call)?;
        if self.ssid.0 != 0 {
            write!(f, "-{}", self.ssid.0)?;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Shared shifted-ASCII decode
// ---------------------------------------------------------------------------

/// Decode 6 shifted-ASCII bytes into a Callsign + extract the SSID nibble
/// from byte 7.  Shared by `WireId::decode` (AX.25) and
/// `netrom::NodeAddress::parse` (NET/ROM).
///
/// Returns `(Callsign, SsidByte)`.
pub(crate) fn decode_shifted_ascii(bytes: &[u8; 7]) -> Result<(Callsign, SsidByte), DecodeError> {
    let mut call_bytes = [0u8; 6];
    for (i, &b) in bytes[..6].iter().enumerate() {
        let ch = b.get_bits(1..8);
        if !matches!(ch, b'A'..=b'Z' | b'0'..=b'9' | b' ') {
            return Err(DecodeError::InvalidChar {
                byte_index: i,
                raw: b,
            });
        }
        call_bytes[i] = if ch == b' ' { 0 } else { ch };
    }
    let sig_len = call_bytes.iter().position(|&b| b == 0).unwrap_or(6);
    if sig_len == 0 {
        return Err(DecodeError::Callsign(callsign::Error::Empty));
    }
    Ok((Callsign(call_bytes), SsidByte::from_bits(bytes[6])))
}

// ---------------------------------------------------------------------------
// WireId
// ---------------------------------------------------------------------------

/// Error returned when 7 bytes cannot be decoded as an AX.25 address subfield.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    /// A character byte, after shifting right 1, was not a valid callsign character
    /// or space (0x20).
    InvalidChar { byte_index: usize, raw: u8 },
    /// The callsign portion was not valid.
    Callsign(callsign::Error),
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidChar { byte_index, raw } => write!(
                f,
                "invalid character byte 0x{raw:02X} at index {byte_index}"
            ),
            Self::Callsign(e) => write!(f, "invalid callsign in wire bytes: {e}"),
        }
    }
}

impl std::error::Error for DecodeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Callsign(e) => Some(e),
            _ => None,
        }
    }
}

impl From<callsign::Error> for DecodeError {
    fn from(e: callsign::Error) -> Self {
        Self::Callsign(e)
    }
}

/// AX.25 SSID byte layout: `[C/H:1][reserved:2][SSID:4][extension:1]`.
#[bitfield(u8)]
#[derive(PartialEq, Eq)]
pub(crate) struct SsidByte {
    pub extension: bool,
    #[bits(4)]
    pub ssid: u8,
    #[bits(2)]
    pub reserved: u8,
    pub c_or_h: bool,
}

/// The on-wire 7-byte AX.25 address subfield.
///
/// Bytes 0–5 hold the callsign characters, each shifted left 1 bit.
/// Byte 6 (the SSID byte) holds: bit 7 (C/H), reserved bits (5–6),
/// SSID (1–4), and the extension bit (0) returned separately.
///
/// Bit 7 has dual meaning depending on position in the address chain:
/// destination/source → command/response flag, digipeater → has-been-repeated.
/// `WireId` stores the raw bit; the frame parser interprets it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct WireId {
    /// The logical station identity (callsign + SSID).
    pub(crate) id: Id,
    /// Bit 7 of the SSID byte: command/response for dst/src, has-been-repeated
    /// for digipeaters.  Interpretation depends on address chain position.
    pub(crate) c_or_h: bool,
    /// Reserved bits 5–6 of the SSID byte (spec says both set to 1; stored raw).
    pub(crate) reserved: u8,
}

impl WireId {
    /// Construct a `WireId` with spec-compliant reserved bits (both set to 1).
    pub(crate) fn new(id: Id, c_or_h: bool) -> Self {
        Self {
            id,
            c_or_h,
            reserved: 3,
        }
    }

    /// Parse 7 bytes into a `WireId`.
    ///
    /// Returns `(WireId, extension_bit)`.  The extension bit (bit 0 of byte 6)
    /// is NOT stored in `WireId`; the frame-level parser uses it to determine
    /// whether more address subfields follow.
    pub fn decode(bytes: &[u8; 7]) -> Result<(Self, bool), DecodeError> {
        let (call, sb) = decode_shifted_ascii(bytes)?;

        Ok((
            WireId {
                id: Id {
                    call,
                    ssid: Ssid(sb.ssid()),
                },
                c_or_h: sb.c_or_h(),
                reserved: sb.reserved(),
            },
            sb.extension(),
        ))
    }

    /// Encode to 7 bytes.  The caller provides the extension bit (bit 0 of byte 6).
    pub fn encode(&self, extension: bool) -> [u8; 7] {
        let mut out = [0u8; 7];

        // Bytes 0–5: callsign characters in shifted-ASCII (7-bit value in bits 1–7).
        let call = self.id.call;
        for (i, slot) in out[..6].iter_mut().enumerate() {
            let ch = call.0[i];
            let ascii = if ch == 0 { b' ' } else { ch };
            slot.set_bits(1..8, ascii);
        }

        out[6] = SsidByte::new()
            .with_c_or_h(self.c_or_h)
            .with_reserved(self.reserved)
            .with_ssid(self.id.ssid.0)
            .with_extension(extension)
            .into_bits();

        out
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // --- Ssid ---

    #[test]
    fn ssid_zero_is_valid() {
        assert_eq!(Ssid::try_from(0u8), Ok(Ssid(0)));
    }

    #[test]
    fn ssid_fifteen_is_valid() {
        assert_eq!(Ssid::try_from(15u8), Ok(Ssid(15)));
    }

    #[test]
    fn ssid_sixteen_is_error() {
        assert_eq!(Ssid::try_from(16u8), Err(SsidError::OutOfRange(16)));
    }

    // --- Id parsing ---

    #[test]
    fn id_no_ssid_defaults_to_zero() {
        let id = Id::try_from("NJ7P").unwrap();
        assert_eq!(
            id,
            Id {
                call: Callsign::try_from("NJ7P").unwrap(),
                ssid: Ssid(0),
            }
        );
    }

    #[test]
    fn id_with_ssid_seven() {
        let id = Id::try_from("NJ7P-7").unwrap();
        assert_eq!(
            id,
            Id {
                call: Callsign::try_from("NJ7P").unwrap(),
                ssid: Ssid(7),
            }
        );
    }

    #[test]
    fn id_with_explicit_ssid_zero() {
        let id = Id::try_from("NJ7P-0").unwrap();
        assert_eq!(
            id,
            Id {
                call: Callsign::try_from("NJ7P").unwrap(),
                ssid: Ssid(0),
            }
        );
    }

    #[test]
    fn id_with_ssid_sixteen_is_error() {
        assert!(Id::try_from("NJ7P-16").is_err());
    }

    // --- Display ---

    #[test]
    fn display_omits_default_ssid() {
        let id = Id::try_from("NJ7P-0").unwrap();
        assert_eq!(id.to_string(), "NJ7P");
    }

    #[test]
    fn display_includes_nonzero_ssid() {
        let id = Id::try_from("NJ7P-7").unwrap();
        assert_eq!(id.to_string(), "NJ7P-7");
    }

    // --- Equality ---

    #[test]
    fn no_ssid_equals_ssid_zero() {
        let a = Id::try_from("NJ7P").unwrap();
        let b = Id::try_from("NJ7P-0").unwrap();
        assert_eq!(a, b);
    }

    // --- WireId ---

    // Destination "NJ7P-0" (command, not last): C=1, reserved=11, SSID=0, extension=0 → 0xE0
    // 'N'=0x9C 'J'=0x94 '7'=0x6E 'P'=0xA0 ' '=0x40 ' '=0x40 SSID=0xE0
    const DST_BYTES: [u8; 7] = [0x9C, 0x94, 0x6E, 0xA0, 0x40, 0x40, 0xE0];

    // Source "N7LEM-0" (response side, last in chain): C=0, reserved=11, SSID=0, extension=1 → 0x61
    // 'N'=0x9C '7'=0x6E 'L'=0x98 'E'=0x8A 'M'=0x9A ' '=0x40 SSID=0x61
    const SRC_BYTES: [u8; 7] = [0x9C, 0x6E, 0x98, 0x8A, 0x9A, 0x40, 0x61];

    // Destination "NJ7P-7" (command, not last): SSID=0111=0x0E in bits 1-4 → SSID byte = 0xEE
    const DST7_BYTES: [u8; 7] = [0x9C, 0x94, 0x6E, 0xA0, 0x40, 0x40, 0xEE];

    #[test]
    fn wireid_decode_destination() {
        let (wire, ext) = WireId::decode(&DST_BYTES).unwrap();
        assert_eq!(wire.id, Id::try_from("NJ7P-0").unwrap());
        assert!(wire.c_or_h);
        assert_eq!(wire.reserved, 3);
        assert!(!ext);
    }

    #[test]
    fn wireid_decode_source() {
        let (wire, ext) = WireId::decode(&SRC_BYTES).unwrap();
        assert_eq!(wire.id, Id::try_from("N7LEM-0").unwrap());
        assert!(!wire.c_or_h);
        assert_eq!(wire.reserved, 3);
        assert!(ext);
    }

    #[test]
    fn wireid_decode_destination_with_ssid_7() {
        let (wire, ext) = WireId::decode(&DST7_BYTES).unwrap();
        assert_eq!(wire.id, Id::try_from("NJ7P-7").unwrap());
        assert!(wire.c_or_h);
        assert_eq!(wire.reserved, 3);
        assert!(!ext);
    }

    #[test]
    fn wireid_encode_destination() {
        let wire = WireId::new(Id::try_from("NJ7P-0").unwrap(), true);
        assert_eq!(wire.encode(false), DST_BYTES);
    }

    #[test]
    fn wireid_encode_source() {
        let wire = WireId::new(Id::try_from("N7LEM-0").unwrap(), false);
        assert_eq!(wire.encode(true), SRC_BYTES);
    }

    #[test]
    fn wireid_roundtrip_destination() {
        let (wire, ext) = WireId::decode(&DST_BYTES).unwrap();
        assert_eq!(wire.encode(ext), DST_BYTES);
    }

    #[test]
    fn wireid_roundtrip_source() {
        let (wire, ext) = WireId::decode(&SRC_BYTES).unwrap();
        assert_eq!(wire.encode(ext), SRC_BYTES);
    }

    #[test]
    fn wireid_roundtrip_ssid7() {
        let (wire, ext) = WireId::decode(&DST7_BYTES).unwrap();
        assert_eq!(wire.encode(ext), DST7_BYTES);
    }

    #[test]
    fn wireid_encode_c_or_h_set() {
        let wire = WireId::new(Id::try_from("NJ7P-0").unwrap(), true);
        assert_eq!(wire.encode(false)[6], 0xE0);
    }

    #[test]
    fn wireid_encode_c_or_h_clear() {
        let wire = WireId::new(Id::try_from("NJ7P-0").unwrap(), false);
        // bit 7 clear: 0x00 | reserved 0x60 | SSID 0x00 | ext 0x00 = 0x60
        assert_eq!(wire.encode(false)[6], 0x60);
    }

    // --- SsidByte bitfield layout ---

    #[test]
    fn ssid_byte_decode_layout() {
        // 0xE0 = 0b1110_0000 → C/H=1, reserved=11, SSID=0, extension=0
        let sb = SsidByte::from_bits(0xE0);
        assert!(sb.c_or_h());
        assert_eq!(sb.reserved(), 3);
        assert_eq!(sb.ssid(), 0);
        assert!(!sb.extension());
    }

    #[test]
    fn ssid_byte_full_roundtrip() {
        // C/H=1, reserved=11, SSID=7, extension=1
        // = 0x80 | 0x60 | (7<<1) | 1 = 0x80 | 0x60 | 0x0E | 0x01 = 0xEF
        let sb = SsidByte::new()
            .with_c_or_h(true)
            .with_reserved(3)
            .with_ssid(7)
            .with_extension(true);
        assert_eq!(sb.into_bits(), 0xEF);
    }

    #[test]
    fn ssid_byte_holds_fifteen_and_leaves_the_other_bits_alone() {
        // SSID 15 sets every bit the SSID field covers, so it is what
        // shows the field is bits 1 to 4 and nothing else: 15 << 1 is
        // 0x1E, the mask itself.
        let sb = SsidByte::new().with_ssid(15);
        assert_eq!(sb.into_bits(), 0x1E);
        assert!(!sb.c_or_h());
        assert_eq!(sb.reserved(), 0);
        assert!(!sb.extension());

        // And every bit set is SSID 15 with the rest read off it.
        let sb = SsidByte::from_bits(0xFF);
        assert_eq!(sb.ssid(), 15);
        assert!(sb.c_or_h());
        assert_eq!(sb.reserved(), 3);
        assert!(sb.extension());

        // The neighbouring bits are not the SSID.
        assert_eq!(SsidByte::from_bits(0xE1).ssid(), 0);
    }

    #[test]
    fn wireid_roundtrip_ssid15() {
        // The highest SSID an AX.25 station may have, which is the
        // only one that rides in all four bits.
        let wire = WireId::new(Id::try_from("NJ7P-15").unwrap(), true);
        let bytes = wire.encode(true);
        assert_eq!(bytes[6], 0x80 | 0x60 | 0x1E | 0x01);
        let (back, ext) = WireId::decode(&bytes).unwrap();
        assert!(ext);
        assert_eq!(back.encode(true), bytes);
        assert_eq!(back.id.to_string(), "NJ7P-15");
        assert_eq!(back.id.ssid, Ssid(15));
    }

    #[test]
    fn ssid_byte_extension_only() {
        // Just extension bit set: 0x01
        let sb = SsidByte::from_bits(0x01);
        assert!(!sb.c_or_h());
        assert_eq!(sb.reserved(), 0);
        assert_eq!(sb.ssid(), 0);
        assert!(sb.extension());
    }

    // --- bit_field shifted ASCII ---

    #[test]
    fn shifted_ascii_extract() {
        // 'N' = 0x4E, shifted = 0x4E << 1 = 0x9C
        let wire_byte: u8 = 0x9C;
        let ascii = wire_byte.get_bits(1..8) as u8;
        assert_eq!(ascii, b'N');
    }

    #[test]
    fn shifted_ascii_insert() {
        let mut wire_byte: u8 = 0;
        wire_byte.set_bits(1..8, b'N');
        assert_eq!(wire_byte, 0x9C);
    }
}

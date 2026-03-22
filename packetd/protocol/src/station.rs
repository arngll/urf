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
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Ssid(pub(crate) u8);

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
    Callsign(callsign::ParseError),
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

impl From<callsign::ParseError> for ParseError {
    fn from(e: callsign::ParseError) -> Self {
        Self::Callsign(e)
    }
}

/// The logical identity of an amateur radio station: callsign plus SSID.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Id {
    pub(crate) call: Callsign,
    pub(crate) ssid: Ssid,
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
// WireId
// ---------------------------------------------------------------------------

/// Error returned when 7 bytes cannot be decoded as an AX.25 address subfield.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    /// A character byte, after shifting right 1, was not a valid callsign character
    /// or space (0x20).
    InvalidChar { byte_index: usize, raw: u8 },
    /// The callsign portion was not valid.
    Callsign(callsign::ParseError),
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

impl From<callsign::ParseError> for DecodeError {
    fn from(e: callsign::ParseError) -> Self {
        Self::Callsign(e)
    }
}

/// The on-wire 7-byte AX.25 address subfield.
///
/// Bytes 0–5 carry the callsign characters, each shifted left 1 bit.
/// Byte 6 (the SSID byte) carries: C/H flag (bit 7), reserved bits (bits 5–6),
/// SSID (bits 1–4), and the extension bit (bit 0) which is returned separately.
///
/// Both `c` (command/response) and `h` (has-been-repeated) map to bit 7 of
/// the SSID byte.  The caller (frame parser) determines which semantic applies
/// based on the address chain position.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct WireId {
    /// The logical station identity (callsign + SSID).
    pub(crate) id: Id,
    /// Command/response bit (bit 7 of SSID byte; meaningful for dest/source).
    pub(crate) c: bool,
    /// Has-been-repeated bit (bit 7 of SSID byte; meaningful for digipeater entries).
    pub(crate) h: bool,
    /// Reserved bits 5–6 of the SSID byte (spec says both set to 1; stored raw).
    pub(crate) reserved: u8,
}

impl WireId {
    /// Parse 7 bytes into a `WireId`.
    ///
    /// Returns `(WireId, extension_bit)`.  The extension bit (bit 0 of byte 6)
    /// is NOT stored in `WireId`; the frame-level parser uses it to determine
    /// whether more address subfields follow.
    pub fn decode(bytes: &[u8; 7]) -> Result<(Self, bool), DecodeError> {
        // Bytes 0–5: each is an ASCII character shifted left 1 bit.
        // Shift right to recover the character; valid values are A–Z, 0–9, or space (0x20).
        let mut call_bytes = [0u8; 6];
        for (i, &b) in bytes[..6].iter().enumerate() {
            let ch = b >> 1;
            if !matches!(ch, b'A'..=b'Z' | b'0'..=b'9' | b' ') {
                return Err(DecodeError::InvalidChar {
                    byte_index: i,
                    raw: b,
                });
            }
            // Store zero for padding spaces so Callsign's internal layout is correct.
            call_bytes[i] = if ch == b' ' { 0 } else { ch };
        }

        // Construct Callsign directly — we already validated all bytes above.
        // Empty callsign (all spaces on wire) is the only case try_from would reject.
        let sig_len = call_bytes.iter().position(|&b| b == 0).unwrap_or(6);
        if sig_len == 0 {
            return Err(DecodeError::Callsign(callsign::ParseError::Empty));
        }
        let call = Callsign(call_bytes);

        // Byte 6: SSID byte.
        let ssid_byte = bytes[6];
        let bit7 = (ssid_byte >> 7) & 1 == 1;
        let reserved = (ssid_byte >> 5) & 0b11;
        let ssid_val = (ssid_byte >> 1) & 0b1111;
        let extension = ssid_byte & 1 == 1;

        // 4-bit masked value is always 0–15, so Ssid invariant holds.
        let ssid = Ssid(ssid_val);

        Ok((
            WireId {
                id: Id { call, ssid },
                // Both c and h reflect bit 7; the frame parser chooses which is meaningful.
                c: bit7,
                h: bit7,
                reserved,
            },
            extension,
        ))
    }

    /// Encode to 7 bytes.  The caller provides the extension bit (bit 0 of byte 6).
    pub fn encode(&self, extension: bool) -> [u8; 7] {
        let mut out = [0u8; 7];

        // Bytes 0–5: callsign characters shifted left 1 bit, padded with shifted space (0x40).
        let call = self.id.call;
        for (i, slot) in out[..6].iter_mut().enumerate() {
            let ch = call.0[i];
            // Internal zero-padding → wire space-padding (0x20 << 1 = 0x40).
            *slot = if ch == 0 { b' ' << 1 } else { ch << 1 };
        }

        // Byte 6: SSID byte.
        // bit 7 = c or h (same wire bit; either being set produces 1).
        // bits 5–6 = reserved (2 bits).
        // bits 1–4 = SSID (4 bits).
        // bit 0 = extension.
        let ssid_byte = (((self.c | self.h) as u8) << 7)
            | ((self.reserved & 0b11) << 5)
            | ((self.id.ssid.0 & 0b1111) << 1)
            | (extension as u8);
        out[6] = ssid_byte;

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
        assert!(wire.c);
        // h mirrors c: both reflect bit 7 of the SSID byte.
        assert!(wire.h);
        assert_eq!(wire.reserved, 3);
        assert!(!ext);
    }

    #[test]
    fn wireid_decode_source() {
        let (wire, ext) = WireId::decode(&SRC_BYTES).unwrap();
        assert_eq!(wire.id, Id::try_from("N7LEM-0").unwrap());
        assert!(!wire.c);
        // h mirrors c: both reflect bit 7 of the SSID byte.
        assert!(!wire.h);
        assert_eq!(wire.reserved, 3);
        assert!(ext);
    }

    #[test]
    fn wireid_decode_destination_with_ssid_7() {
        let (wire, ext) = WireId::decode(&DST7_BYTES).unwrap();
        assert_eq!(wire.id, Id::try_from("NJ7P-7").unwrap());
        assert!(wire.c);
        // h mirrors c: both reflect bit 7 of the SSID byte.
        assert!(wire.h);
        assert_eq!(wire.reserved, 3);
        assert!(!ext);
    }

    #[test]
    fn wireid_encode_destination() {
        let wire = WireId {
            id: Id::try_from("NJ7P-0").unwrap(),
            c: true,
            h: false,
            reserved: 3,
        };
        assert_eq!(wire.encode(false), DST_BYTES);
    }

    #[test]
    fn wireid_encode_source() {
        let wire = WireId {
            id: Id::try_from("N7LEM-0").unwrap(),
            c: false,
            h: false,
            reserved: 3,
        };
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
    fn wireid_encode_digipeater_uses_h_bit() {
        // Digipeater entry: c=false, h=true → bit 7 must be 1.
        let wire = WireId {
            id: Id::try_from("NJ7P-0").unwrap(),
            c: false,
            h: true,
            reserved: 3,
        };
        let encoded = wire.encode(false);
        // Bit 7 of SSID byte should be set (h=true).
        assert_eq!(encoded[6], 0xE0);
    }

    #[test]
    fn wireid_h_bit_stored_separately() {
        // Digipeater entry: H=1 (has-been-repeated), C=0, reserved=11, SSID=0, extension=0
        // SSID byte: bit7=H=1 → 0x80 | reserved 0x60 | SSID 0x00 | ext 0x00 = 0xE0
        // Same byte value as C=1, but the semantic meaning differs by context.
        // When decoded, bit 7 sets BOTH c and h to the same raw value.
        // The frame parser chooses which field to use based on address chain position.
        let bytes: [u8; 7] = [0x9C, 0x94, 0x6E, 0xA0, 0x40, 0x40, 0xE0];
        let (wire, _ext) = WireId::decode(&bytes).unwrap();
        // bit 7 of SSID byte: raw value is 1
        assert!(wire.c); // bit 7 stored as c
        assert!(wire.h); // bit 7 also stored as h (same bit, dual meaning)
    }
}

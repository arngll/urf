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

use bitfield_struct::bitfield;

use winnow::ascii;
use winnow::error::{FromExternalError, ParserError};
use winnow::prelude::*;

use crate::callsign::{self, Callsign};
use crate::wire::{self, Input};

// ---------------------------------------------------------------------------
// Ssid
// ---------------------------------------------------------------------------

/// Error returned when a value cannot be used as an SSID.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SsidError {
    /// Value exceeded the maximum SSID of 15.
    #[error("SSID {0} out of range (0–15)")]
    OutOfRange(u8),
}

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
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ParseError {
    /// The callsign portion was invalid.
    #[error("invalid callsign: {0}")]
    Callsign(#[from] callsign::Error),
    /// The SSID portion could not be parsed as a number.
    #[error("SSID is not a valid integer")]
    SsidNotANumber,
    /// The SSID value was out of range.
    #[error(transparent)]
    SsidOutOfRange(#[from] SsidError),
}

/// The logical identity of an amateur radio station: callsign plus SSID.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Id {
    pub(crate) call: Callsign,
    pub(crate) ssid: Ssid,
}

impl Id {
    /// The station `call`-`ssid`.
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

impl<'a> ParserError<&'a str> for ParseError {
    type Inner = Self;

    /// Reached only where the digits of an SSID are wanted, after the
    /// hyphen, and there are none.
    fn from_input(_: &&'a str) -> Self {
        Self::SsidNotANumber
    }

    fn into_inner(self) -> Result<Self, Self> {
        Ok(self)
    }
}

/// The text `CALL` or `CALL-N`, whole: an SSID of 0 to 15 after the
/// hyphen, or none.
pub(crate) fn id(input: &mut &str) -> Result<Id, ParseError> {
    let call = callsign::callsign(input)?;
    let Some(rest) = input.strip_prefix('-') else {
        return match input.chars().next() {
            None => Ok(Id::from(call)),
            Some(c) => Err(callsign::Error::InvalidChar(c).into()),
        };
    };
    *input = rest;
    let digits: &str = ascii::digit1::<_, ParseError>.parse_next(input)?;
    if !input.is_empty() {
        return Err(ParseError::SsidNotANumber);
    }
    let n: u8 = digits.parse().map_err(|_| ParseError::SsidNotANumber)?;
    let ssid = Ssid::try_from(n)?;
    Ok(Id { call, ssid })
}

impl TryFrom<&str> for Id {
    type Error = ParseError;

    fn try_from(s: &str) -> Result<Self, Self::Error> {
        id(&mut { s })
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

/// A 7-byte address subfield off the wire: six shifted-ASCII
/// characters, space padded, and the SSID byte.  What AX.25's
/// `WireId` and NET/ROM's node address both read; each says shortness
/// its own way, through `E`, and gets what is wrong with the subfield
/// as a [`DecodeError`].
pub(crate) fn subfield<'a, E: wire::Error<'a, DecodeError>>(
    input: &mut Input<'a>,
) -> Result<(Callsign, SsidByte), E> {
    let bytes: [u8; 7] = wire::array(input)?;
    let mut call = [0u8; 6];
    for (byte_index, (slot, &raw)) in call.iter_mut().zip(&bytes).enumerate() {
        let ch = CharByte::from_bits(raw).ascii();
        if !matches!(ch, b'A'..=b'Z' | b'0'..=b'9' | b' ') {
            let error = DecodeError::InvalidChar { byte_index, raw };
            return Err(E::from_external_error(input, error));
        }
        *slot = if ch == b' ' { 0 } else { ch };
    }
    if call[0] == 0 {
        let error = DecodeError::Callsign(callsign::Error::Empty);
        return Err(E::from_external_error(input, error));
    }
    Ok((Callsign(call), SsidByte::from_bits(bytes[6])))
}

// ---------------------------------------------------------------------------
// WireId
// ---------------------------------------------------------------------------

/// Error returned when 7 bytes cannot be decoded as an AX.25 address subfield.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DecodeError {
    /// A character byte, after shifting right 1, was not a valid callsign character
    /// or space (0x20).
    #[error("invalid character byte 0x{raw:02X} at index {byte_index}")]
    InvalidChar {
        /// Where in the subfield.
        byte_index: usize,
        /// The byte as it came.
        raw: u8,
    },
    /// The callsign portion was not valid.
    #[error("invalid callsign in wire bytes: {0}")]
    Callsign(#[from] callsign::Error),
    /// Fewer than seven bytes, where a subfield is parsed on its own.
    #[error("address subfield shorter than seven bytes")]
    TooShort,
}

impl<'a> ParserError<Input<'a>> for DecodeError {
    type Inner = Self;

    /// Reached only when a byte of the subfield is wanted and none is
    /// left.
    fn from_input(_: &Input<'a>) -> Self {
        Self::TooShort
    }

    fn into_inner(self) -> Result<Self, Self> {
        Ok(self)
    }
}

impl<'a> FromExternalError<Input<'a>, DecodeError> for DecodeError {
    fn from_external_error(_: &Input<'a>, error: DecodeError) -> Self {
        error
    }
}

/// A callsign character on the wire: the ASCII in bits 1-7, bit 0
/// clear (it is the extension bit, which only the SSID byte sets).
#[bitfield(u8)]
#[derive(PartialEq, Eq)]
pub(crate) struct CharByte {
    pub extension: bool,
    #[bits(7)]
    pub ascii: u8,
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
pub(crate) struct WireId {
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

    /// The subfield off the wire, and its extension bit, which is not
    /// stored: the frame's parser reads it to know whether another
    /// subfield follows.
    pub(crate) fn parser<'a, E: wire::Error<'a, DecodeError>>(
        input: &mut Input<'a>,
    ) -> Result<(Self, bool), E> {
        let (call, sb) = subfield(input)?;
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

    #[cfg(any(test, kani))]
    /// Seven bytes as a subfield and its extension bit.
    pub(crate) fn decode(bytes: [u8; 7]) -> Result<(Self, bool), DecodeError> {
        Self::parser(&mut Input::new(bytes.as_slice()))
    }

    /// Encode to 7 bytes.  The caller provides the extension bit (bit 0 of byte 6).
    pub fn encode(&self, extension: bool) -> [u8; 7] {
        let mut out = [0u8; 7];

        // Bytes 0–5: callsign characters in shifted-ASCII (7-bit value in bits 1–7).
        let call = self.id.call;
        for (i, slot) in out[..6].iter_mut().enumerate() {
            let ch = call.0[i];
            let ascii = if ch == 0 { b' ' } else { ch };
            *slot = CharByte::new().with_ascii(ascii).into_bits();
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

#[cfg(kani)]
mod proofs;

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
        let (wire, ext) = WireId::decode(DST_BYTES).unwrap();
        assert_eq!(wire.id, Id::try_from("NJ7P-0").unwrap());
        assert!(wire.c_or_h);
        assert_eq!(wire.reserved, 3);
        assert!(!ext);
    }

    #[test]
    fn wireid_decode_source() {
        let (wire, ext) = WireId::decode(SRC_BYTES).unwrap();
        assert_eq!(wire.id, Id::try_from("N7LEM-0").unwrap());
        assert!(!wire.c_or_h);
        assert_eq!(wire.reserved, 3);
        assert!(ext);
    }

    #[test]
    fn wireid_decode_destination_with_ssid_7() {
        let (wire, ext) = WireId::decode(DST7_BYTES).unwrap();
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
        let (wire, ext) = WireId::decode(DST_BYTES).unwrap();
        assert_eq!(wire.encode(ext), DST_BYTES);
    }

    #[test]
    fn wireid_roundtrip_source() {
        let (wire, ext) = WireId::decode(SRC_BYTES).unwrap();
        assert_eq!(wire.encode(ext), SRC_BYTES);
    }

    #[test]
    fn wireid_roundtrip_ssid7() {
        let (wire, ext) = WireId::decode(DST7_BYTES).unwrap();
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

        // The neighboring bits are not the SSID.
        assert_eq!(SsidByte::from_bits(0xE1).ssid(), 0);
    }

    #[test]
    fn wireid_roundtrip_ssid15() {
        // The highest SSID an AX.25 station may have, which is the
        // only one that rides in all four bits.
        let wire = WireId::new(Id::try_from("NJ7P-15").unwrap(), true);
        let bytes = wire.encode(true);
        assert_eq!(bytes[6], 0x80 | 0x60 | 0x1E | 0x01);
        let (back, ext) = WireId::decode(bytes).unwrap();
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
        let ascii = CharByte::from_bits(wire_byte).ascii();
        assert_eq!(ascii, b'N');
    }

    #[test]
    fn shifted_ascii_insert() {
        let wire_byte = CharByte::new().with_ascii(b'N').into_bits();
        assert_eq!(wire_byte, 0x9C);
    }

    // --- the parsers say where and why ---

    #[test]
    fn a_subfield_is_read_where_it_lies_and_names_a_bad_byte_by_its_place_in_the_subfield() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&DST_BYTES);
        bytes.extend_from_slice(&SRC_BYTES);
        bytes[7 + 3] = 0x01;
        let mut input = Input::new(bytes.as_slice());
        let (dst, extension) = WireId::parser::<DecodeError>(&mut input).unwrap();
        assert_eq!((dst.id, extension), (Id::try_from("NJ7P").unwrap(), false));
        assert_eq!(
            WireId::parser::<DecodeError>(&mut input),
            Err(DecodeError::InvalidChar {
                byte_index: 3,
                raw: 0x01
            })
        );
    }

    #[test]
    fn a_subfield_short_of_seven_bytes_is_too_short_and_a_blank_one_has_no_callsign() {
        assert_eq!(
            WireId::parser::<DecodeError>(&mut Input::new(&DST_BYTES[..5])),
            Err(DecodeError::TooShort)
        );
        let blank = [0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x60];
        assert_eq!(
            WireId::decode(blank),
            Err(DecodeError::Callsign(callsign::Error::Empty))
        );
    }

    #[test]
    fn an_id_says_what_is_wrong_with_it() {
        assert_eq!(
            Id::try_from("NJ7P-16"),
            Err(ParseError::SsidOutOfRange(SsidError::OutOfRange(16)))
        );
        assert_eq!(Id::try_from("NJ7P-x"), Err(ParseError::SsidNotANumber));
        assert_eq!(Id::try_from("NJ7P-"), Err(ParseError::SsidNotANumber));
        assert_eq!(Id::try_from("NJ7P-1x"), Err(ParseError::SsidNotANumber));
        assert_eq!(Id::try_from("NJ7P-999"), Err(ParseError::SsidNotANumber));
        assert_eq!(
            Id::try_from("nj7p"),
            Err(ParseError::Callsign(callsign::Error::InvalidChar('n')))
        );
        assert_eq!(
            Id::try_from("NJ7P x"),
            Err(ParseError::Callsign(callsign::Error::InvalidChar(' ')))
        );
        assert_eq!(
            Id::try_from(""),
            Err(ParseError::Callsign(callsign::Error::Empty))
        );
        assert_eq!(
            Id::try_from("NJ7PABC-1"),
            Err(ParseError::Callsign(callsign::Error::TooLong))
        );
        assert_eq!(
            Id::try_from("N7LEM0-15"),
            Ok(Id::new(Callsign::try_from("N7LEM0").unwrap(), Ssid(15)))
        );
    }

    mod properties {
        use proptest::prelude::*;

        use super::*;
        use crate::strategy;

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(strategy::CASES))]

            #[test]
            fn a_station_reads_back_as_it_displays(id in strategy::id()) {
                prop_assert_eq!(Id::try_from(id.to_string().as_str()), Ok(id));
            }

            #[test]
            fn any_text_is_a_station_or_is_refused(text in ".{0,16}") {
                let _ = Id::try_from(text.as_str());
            }

            #[test]
            fn a_subfield_decodes_to_what_encoded_it(
                wire in strategy::wire_id(),
                extension in any::<bool>(),
            ) {
                prop_assert_eq!(WireId::decode(wire.encode(extension)), Ok((wire, extension)));
            }

            #[test]
            fn any_seven_bytes_decode_or_are_refused(bytes in any::<[u8; 7]>()) {
                let _ = WireId::decode(bytes);
            }
        }
    }
}

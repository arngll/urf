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
        // A callsign is uppercase; a station that sends lowercase is
        // heard as the uppercase station.
        let ch = CharByte::from_bits(raw).ascii().to_ascii_uppercase();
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
mod tests;

// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! SLIP framing and stream reassembly for DIDADIT.
//!
//! The DIDADIT protocol uses SLIP (RFC 1055) byte stuffing for
//! binary block transport over serial and packet radio links.
//!
//! Each frame is bookended by [`FEND`] bytes. Within a frame, any
//! occurrence of `FEND` or `FESC` in the payload is escaped using
//! two-byte sequences.
//!
//! The [`SlipFrameDecoder`] extracts complete SLIP-decoded frames
//! from a streaming `BytesMut` buffer.

/// Frame end delimiter.
const FEND: u8 = 0xC0;

/// Frame escape byte.
const FESC: u8 = 0xDB;

/// Transposed frame end (FESC + TFEND encodes a literal FEND).
const TFEND: u8 = 0xDC;

/// Transposed frame escape (FESC + TFESC encodes a literal FESC).
const TFESC: u8 = 0xDD;

/// SLIP-encode a payload, bookended by [`FEND`] delimiters.
///
/// # Examples
///
/// ```
/// use usrv::protocol::didadit::framing;
///
/// let payload = b"hello";
/// let framed = framing::encode(payload);
/// assert_eq!(framed[0], 0xC0);
/// assert_eq!(*framed.last().unwrap(), 0xC0);
///
/// let decoded = framing::decode(&framed[1..framed.len() - 1]).unwrap();
/// assert_eq!(decoded, payload);
/// ```
pub fn encode(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 2);
    out.push(FEND);
    for &byte in payload {
        match byte {
            FEND => {
                out.push(FESC);
                out.push(TFEND);
            }
            FESC => {
                out.push(FESC);
                out.push(TFESC);
            }
            b => out.push(b),
        }
    }
    out.push(FEND);
    out
}

/// Error decoding a SLIP frame.
#[derive(Debug, Clone, thiserror::Error)]
pub enum DecodeError {
    /// An escape sequence was truncated at end of input.
    #[error("truncated SLIP escape sequence")]
    TruncatedEscape,

    /// An unknown byte followed FESC.
    #[error("invalid SLIP escape byte: 0x{0:02X}")]
    InvalidEscape(u8),
}

impl<'a> winnow::error::ParserError<&'a [u8]> for DecodeError {
    type Inner = Self;

    fn from_input(_input: &&'a [u8]) -> Self {
        DecodeError::TruncatedEscape
    }

    fn into_inner(self) -> Result<Self::Inner, Self> {
        Ok(self)
    }
}

/// Parse a single SLIP-decoded byte from the input.
///
/// Handles FESC escape sequences, returning the decoded byte.
fn slip_byte(input: &mut &[u8]) -> winnow::ModalResult<u8, DecodeError> {
    use winnow::Parser;
    use winnow::error::ErrMode;
    use winnow::token::any;

    let byte: u8 = any.parse_next(input)?;
    if byte == FESC {
        let next: u8 = any
            .parse_next(input)
            .map_err(|_: ErrMode<DecodeError>| ErrMode::Cut(DecodeError::TruncatedEscape))?;
        match next {
            TFEND => Ok(FEND),
            TFESC => Ok(FESC),
            _ => Err(ErrMode::Cut(DecodeError::InvalidEscape(next))),
        }
    } else {
        Ok(byte)
    }
}

/// SLIP-decode a frame (without the bookend [`FEND`] delimiters).
///
/// Returns the decoded payload, or an error if an escape sequence
/// is malformed.
pub fn decode(encoded: &[u8]) -> Result<Vec<u8>, DecodeError> {
    use winnow::Parser;
    use winnow::combinator::repeat;

    repeat(0.., slip_byte)
        .parse(encoded)
        .map_err(|e: winnow::error::ParseError<&[u8], DecodeError>| e.into_inner())
}

/// Parse a single SLIP frame from a streaming input.
///
/// Skips leading FEND delimiters, collects raw bytes up to the closing
/// FEND, then SLIP-decodes the escape sequences. Returns the decoded
/// payload. Empty frames and malformed escape sequences are silently
/// skipped.
///
/// # Examples
///
/// ```
/// use usrv::protocol::didadit::framing::{self, SlipFrameDecoder};
/// use bytes::BytesMut;
/// use tokio_util::codec::Decoder;
///
/// let framed = framing::encode(b"test data");
///
/// // Feed in two halves.
/// let mid = framed.len() / 2;
/// let mut buf = BytesMut::new();
/// let mut dec = SlipFrameDecoder;
///
/// buf.extend_from_slice(&framed[..mid]);
/// assert!(dec.decode(&mut buf).unwrap().is_none());
///
/// buf.extend_from_slice(&framed[mid..]);
/// let frame = dec.decode(&mut buf).unwrap().unwrap();
/// assert_eq!(frame, b"test data");
/// ```
pub fn slip_frame_parser(
    input: &mut winnow::Partial<&[u8]>,
) -> winnow::ModalResult<Vec<u8>, winnow::error::ContextError> {
    use winnow::Parser;
    use winnow::token::{any, take_till, take_while};

    loop {
        // Skip leading FENDs.
        let _: &[u8] = take_while(0.., FEND).parse_next(input)?;

        // Collect raw (still-escaped) bytes up to closing FEND.
        let raw: &[u8] = take_till(1.., |b: u8| b == FEND).parse_next(input)?;

        // Consume the closing FEND.
        let _: u8 = any.parse_next(input)?;

        // SLIP-decode the raw bytes.
        match decode(raw) {
            Ok(decoded) if !decoded.is_empty() => return Ok(decoded),
            _ => continue, // Empty or malformed — skip and try next.
        }
    }
}

/// SLIP frame decoder implementing `tokio_util::codec::Decoder`.
///
/// Wraps [`slip_frame_parser`] for use with `BytesMut` buffers.
#[derive(Debug, Default)]
pub struct SlipFrameDecoder;

impl tokio_util::codec::Decoder for SlipFrameDecoder {
    type Item = Vec<u8>;
    type Error = std::io::Error;

    fn decode(&mut self, src: &mut bytes::BytesMut) -> Result<Option<Self::Item>, Self::Error> {
        use bytes::Buf;
        use winnow::error::ErrMode;

        if src.is_empty() {
            return Ok(None);
        }

        let mut input = winnow::Partial::new(src.as_ref());
        match slip_frame_parser(&mut input) {
            Ok(frame) => {
                let consumed = src.len() - input.into_inner().len();
                src.advance(consumed);
                Ok(Some(frame))
            }
            Err(ErrMode::Incomplete(_)) => Ok(None),
            Err(_) => {
                src.advance(1);
                Ok(None)
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_decode_roundtrip_empty() {
        let framed = encode(b"");
        assert_eq!(framed, [FEND, FEND]);
        let decoded = decode(&framed[1..framed.len() - 1]).unwrap();
        assert!(decoded.is_empty());
    }

    #[test]
    fn encode_decode_roundtrip_small() {
        let payload = b"hello";
        let framed = encode(payload);
        let decoded = decode(&framed[1..framed.len() - 1]).unwrap();
        assert_eq!(decoded, payload);
    }

    #[test]
    fn encode_decode_roundtrip_large() {
        let payload: Vec<u8> = (0..2048).map(|i| (i % 256) as u8).collect();
        let framed = encode(&payload);
        let decoded = decode(&framed[1..framed.len() - 1]).unwrap();
        assert_eq!(decoded, payload);
    }

    #[test]
    fn encode_escapes_fend() {
        let payload = &[0x01, FEND, 0x02];
        let framed = encode(payload);
        // FEND should be escaped to FESC TFEND.
        assert!(framed.windows(2).any(|w| w == [FESC, TFEND]));
        let decoded = decode(&framed[1..framed.len() - 1]).unwrap();
        assert_eq!(decoded, payload);
    }

    #[test]
    fn encode_escapes_fesc() {
        let payload = &[0x01, FESC, 0x02];
        let framed = encode(payload);
        // FESC should be escaped to FESC TFESC.
        assert!(framed.windows(2).any(|w| w == [FESC, TFESC]));
        let decoded = decode(&framed[1..framed.len() - 1]).unwrap();
        assert_eq!(decoded, payload);
    }

    #[test]
    fn decode_rejects_truncated_escape() {
        let data = &[0x01, FESC]; // FESC at end with no following byte.
        assert!(matches!(decode(data), Err(DecodeError::TruncatedEscape)));
    }

    #[test]
    fn decode_rejects_invalid_escape() {
        let data = &[0x01, FESC, 0x42]; // FESC followed by invalid byte.
        assert!(matches!(decode(data), Err(DecodeError::InvalidEscape(0x42))));
    }

    /// Feed data into SlipFrameDecoder and collect all decoded frames.
    fn feed(buf: &mut bytes::BytesMut, data: &[u8]) -> Vec<Vec<u8>> {
        use tokio_util::codec::Decoder;
        buf.extend_from_slice(data);
        let mut dec = SlipFrameDecoder;
        let mut frames = Vec::new();
        while let Ok(Some(frame)) = dec.decode(buf) {
            frames.push(frame);
        }
        frames
    }

    #[test]
    fn deframer_single_frame() {
        let framed = encode(b"hello");
        let mut buf = bytes::BytesMut::new();
        let frames = feed(&mut buf, &framed);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0], b"hello");
    }

    #[test]
    fn deframer_split_across_feeds() {
        let framed = encode(b"split test");
        let mid = framed.len() / 2;

        let mut buf = bytes::BytesMut::new();
        assert!(feed(&mut buf, &framed[..mid]).is_empty());
        let frames = feed(&mut buf, &framed[mid..]);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0], b"split test");
    }

    #[test]
    fn deframer_multiple_frames() {
        let mut data = encode(b"frame1");
        data.extend_from_slice(&encode(b"frame2"));
        data.extend_from_slice(&encode(b"frame3"));

        let mut buf = bytes::BytesMut::new();
        let frames = feed(&mut buf, &data);
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[0], b"frame1");
        assert_eq!(frames[1], b"frame2");
        assert_eq!(frames[2], b"frame3");
    }

    #[test]
    fn deframer_byte_at_a_time() {
        let framed = encode(b"byte by byte");
        let mut buf = bytes::BytesMut::new();
        let mut all_frames = Vec::new();
        for &byte in &framed {
            all_frames.extend(feed(&mut buf, &[byte]));
        }
        assert_eq!(all_frames.len(), 1);
        assert_eq!(all_frames[0], b"byte by byte");
    }

    #[test]
    fn deframer_discards_malformed() {
        // Malformed: lone FESC at end of a "frame", then a valid frame.
        let mut data = vec![FESC, FEND]; // Truncated escape → discard.
        data.extend_from_slice(&encode(b"valid"));
        let mut buf = bytes::BytesMut::new();
        let frames = feed(&mut buf, &data);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0], b"valid");
    }

    #[test]
    fn deframer_clear_discards_partial() {
        let framed = encode(b"partial");
        let mut buf = bytes::BytesMut::new();
        feed(&mut buf, &framed[..3]); // Feed partial data.
        buf.clear(); // Discard partial frame.
        // Remaining bytes don't form the original payload.
        let frames = feed(&mut buf, &framed[3..]);
        for frame in &frames {
            assert_ne!(frame.as_slice(), b"partial");
        }
    }
}

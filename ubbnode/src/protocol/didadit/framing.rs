// SPDX-License-Identifier: ISC

//! SLIP framing and stream reassembly for DIDADIT.
//!
//! The DIDADIT protocol uses SLIP (RFC 1055) byte stuffing for
//! binary block transport over serial and packet radio links.
//!
//! Each frame is bookended by `FEND` bytes. Within a frame, any
//! occurrence of `FEND` or `FESC` in the payload is escaped using
//! two-byte sequences.
//!
//! [`frames`] extracts complete SLIP-decoded frames from a streaming
//! `BytesMut` buffer.

use urf::circuit::Delimited;

/// Frame end delimiter.
const FEND: u8 = 0xC0;

/// Frame escape byte.
const FESC: u8 = 0xDB;

/// Transposed frame end (FESC + TFEND encodes a literal FEND).
const TFEND: u8 = 0xDC;

/// Transposed frame escape (FESC + TFESC encodes a literal FESC).
const TFESC: u8 = 0xDD;

/// SLIP-encode a payload, bookended by `FEND` delimiters.
///
/// # Examples
///
/// ```
/// use ubbnode::protocol::didadit::framing;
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

/// SLIP-decode a frame (without the bookend `FEND` delimiters).
///
/// Returns the decoded payload, or an error if an escape sequence
/// is malformed.
pub fn decode(encoded: &[u8]) -> Result<Vec<u8>, DecodeError> {
    let mut out = Vec::with_capacity(encoded.len());
    let mut bytes = encoded.iter();
    while let Some(&byte) = bytes.next() {
        if byte != FESC {
            out.push(byte);
            continue;
        }
        match bytes.next() {
            Some(&TFEND) => out.push(FEND),
            Some(&TFESC) => out.push(FESC),
            Some(&next) => return Err(DecodeError::InvalidEscape(next)),
            None => return Err(DecodeError::TruncatedEscape),
        }
    }
    Ok(out)
}

/// The frames of a SLIP stream, each decoded and bookended by `FEND`.
///
/// ```
/// use ubbnode::protocol::didadit::framing;
/// use bytes::BytesMut;
/// use tokio_util::codec::Decoder;
///
/// let framed = framing::encode(b"test data");
///
/// // Feed in two halves.
/// let mid = framed.len() / 2;
/// let mut buf = BytesMut::new();
/// let mut dec = framing::frames();
///
/// buf.extend_from_slice(&framed[..mid]);
/// assert!(dec.decode(&mut buf).unwrap().is_none());
///
/// buf.extend_from_slice(&framed[mid..]);
/// let frame = dec.decode(&mut buf).unwrap().unwrap();
/// assert_eq!(frame, b"test data");
/// ```
pub fn frames() -> Delimited<DecodeError> {
    Delimited::new(FEND, decode)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(kani)]
mod proofs;

#[cfg(test)]
mod tests {
    mod properties;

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

    /// Feed data into the frame decoder and collect all decoded frames.
    fn feed(buf: &mut bytes::BytesMut, data: &[u8]) -> Vec<Vec<u8>> {
        use tokio_util::codec::Decoder;
        buf.extend_from_slice(data);
        let mut dec = frames();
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

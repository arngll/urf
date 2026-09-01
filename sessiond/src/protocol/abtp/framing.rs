// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! COBS framing and stream reassembly.
//!
//! Wraps the [`cobs`] crate to provide frame-level encode/decode for ABTP.
//! Each frame is COBS-encoded and terminated by a `0x00` delimiter byte.
//!
//! The [`CobsFrameDecoder`] extracts complete COBS-decoded frames
//! from a streaming `BytesMut` buffer.

/// COBS-encode a payload and append the `0x00` delimiter.
///
/// Returns the framed bytes ready for transmission.
///
/// # Examples
///
/// ```
/// use usrv::protocol::abtp::framing;
///
/// let payload = b"hello";
/// let framed = framing::encode(payload);
/// assert!(*framed.last().unwrap() == 0x00);
///
/// let decoded = framing::decode(&framed[..framed.len() - 1]).unwrap();
/// assert_eq!(decoded, payload);
/// ```
pub fn encode(payload: &[u8]) -> Vec<u8> {
    let max_encoded = cobs::max_encoding_length(payload.len());
    let mut buf = vec![0u8; max_encoded];
    let n = cobs::encode(payload, &mut buf);
    buf.truncate(n);
    buf.push(0x00); // Delimiter
    buf
}

/// COBS-decode a frame (without the trailing `0x00` delimiter).
///
/// Returns the decoded payload, or an error if the data is malformed.
pub fn decode(encoded: &[u8]) -> Result<Vec<u8>, DecodeError> {
    let mut buf = vec![0u8; encoded.len()];
    let report = cobs::decode(encoded, &mut buf).map_err(|_| DecodeError::Malformed)?;
    buf.truncate(report.frame_size());
    Ok(buf)
}

/// Error decoding a COBS frame.
#[derive(Debug, Clone, thiserror::Error)]
pub enum DecodeError {
    /// The COBS-encoded data is malformed.
    #[error("malformed COBS data")]
    Malformed,
}

/// COBS frame delimiter.
const COBS_DELIM: u8 = 0x00;

/// Parse a single COBS frame from a streaming input.
///
/// Collects non-zero bytes up to the `0x00` delimiter, then COBS-decodes
/// the collected data. Empty and malformed frames are silently skipped.
///
/// # Examples
///
/// ```
/// use usrv::protocol::abtp::framing::{self, CobsFrameDecoder};
/// use bytes::BytesMut;
/// use tokio_util::codec::Decoder;
///
/// let framed = framing::encode(b"test data");
///
/// // Feed in two halves.
/// let mid = framed.len() / 2;
/// let mut buf = BytesMut::new();
/// let mut dec = CobsFrameDecoder;
///
/// buf.extend_from_slice(&framed[..mid]);
/// assert!(dec.decode(&mut buf).unwrap().is_none());
///
/// buf.extend_from_slice(&framed[mid..]);
/// let frame = dec.decode(&mut buf).unwrap().unwrap();
/// assert_eq!(frame, b"test data");
/// ```
pub fn cobs_frame_parser(
    input: &mut winnow::Partial<&[u8]>,
) -> winnow::ModalResult<Vec<u8>, winnow::error::ContextError> {
    use winnow::Parser;
    use winnow::token::{any, take_while};

    loop {
        // Skip leading delimiters.
        let _: &[u8] = take_while(0.., COBS_DELIM).parse_next(input)?;

        // Collect non-zero encoded bytes.
        let raw: &[u8] = take_while(1.., |b: u8| b != COBS_DELIM).parse_next(input)?;

        // Consume the closing delimiter.
        let _: u8 = any.parse_next(input)?;

        // COBS-decode the raw bytes.
        match decode(raw) {
            Ok(decoded) if !decoded.is_empty() => return Ok(decoded),
            _ => continue, // Empty or malformed — skip and try next.
        }
    }
}

/// COBS frame decoder implementing `tokio_util::codec::Decoder`.
///
/// Wraps [`cobs_frame_parser`] for use with `BytesMut` buffers.
#[derive(Debug, Default)]
pub struct CobsFrameDecoder;

impl tokio_util::codec::Decoder for CobsFrameDecoder {
    type Item = Vec<u8>;
    type Error = std::io::Error;

    fn decode(&mut self, src: &mut bytes::BytesMut) -> Result<Option<Self::Item>, Self::Error> {
        use bytes::Buf;
        use winnow::error::ErrMode;

        if src.is_empty() {
            return Ok(None);
        }

        let mut input = winnow::Partial::new(src.as_ref());
        match cobs_frame_parser(&mut input) {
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
    fn encode_decode_roundtrip() {
        let payloads: &[&[u8]] =
            &[b"a", b"hello world", &[0x00], &[0x00, 0x01, 0x00], &[0xFF; 300]];
        for payload in payloads {
            let framed = encode(payload);
            assert_eq!(*framed.last().unwrap(), 0x00);
            let decoded = decode(&framed[..framed.len() - 1]).unwrap();
            assert_eq!(&decoded, payload, "roundtrip failed for {payload:?}");
        }
    }

    #[test]
    fn encode_ends_with_delimiter() {
        let framed = encode(b"test");
        assert_eq!(*framed.last().unwrap(), 0x00);
    }

    #[test]
    fn decode_malformed() {
        // A single 0x00 byte inside the encoded data (without delimiter) is invalid.
        assert!(decode(&[0x00]).is_err());
    }

    #[test]
    fn large_payload_roundtrip() {
        let payload: Vec<u8> = (0..1024).map(|i| (i % 256) as u8).collect();
        let framed = encode(&payload);
        let decoded = decode(&framed[..framed.len() - 1]).unwrap();
        assert_eq!(decoded, payload);
    }

    #[test]
    fn payload_with_many_zeros() {
        let payload = vec![0u8; 300];
        let framed = encode(&payload);
        let decoded = decode(&framed[..framed.len() - 1]).unwrap();
        assert_eq!(decoded, payload);
    }

    /// Feed data into CobsFrameDecoder and collect all decoded frames.
    fn feed(buf: &mut bytes::BytesMut, data: &[u8]) -> Vec<Vec<u8>> {
        use tokio_util::codec::Decoder;
        buf.extend_from_slice(data);
        let mut dec = CobsFrameDecoder;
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
        // Feed garbage followed by a valid frame.
        let mut data = vec![0xFF, 0x00]; // Malformed frame (single byte 0xFF then delimiter)
        data.extend_from_slice(&encode(b"valid"));
        let mut buf = bytes::BytesMut::new();
        let frames = feed(&mut buf, &data);
        // The malformed frame may or may not decode; the valid one should always work.
        assert!(frames.iter().any(|f| f == b"valid"));
    }

    #[test]
    fn deframer_clear_discards_partial() {
        let framed = encode(b"partial");
        let mut buf = bytes::BytesMut::new();
        feed(&mut buf, &framed[..3]); // Feed partial
        buf.clear(); // Discard partial frame.
        // After clear, the partial data is discarded.
        let frames = feed(&mut buf, &framed[3..]);
        // Should not produce a valid frame since we lost the first 3 bytes.
        assert!(frames.is_empty());
    }
}

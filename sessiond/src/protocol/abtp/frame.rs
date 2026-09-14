// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! ABTP frame encoding and decoding.
//!
//! Each frame consists of a fixed-size header followed by a variable-length
//! payload and a 16-byte truncated HMAC-SHA256 tag.  Frames are transmitted
//! inside a COBS envelope (see [`super::framing`]).
//!
//! # Frame Layout
//!
//! ```text
//! ┌───────┬─────┬─────┬──────┬─────┬──────┬─────┬─────────┬──────┐
//! │ Flags │ Ver │ Dir │ Type │ Seq │ Retx │ Len │ Payload │ HMAC │
//! │  1B   │ 1B  │ 1B  │ 1B   │ 2B  │  2B  │ 2B  │ 0-64k  │ 16B  │
//! └───────┴─────┴─────┴──────┴─────┴──────┴─────┴─────────┴──────┘
//! ```

use hmac::{Hmac, Mac};
use sha2::Sha256;
use winnow::Parser;
use winnow::binary::{be_u8, be_u16};
use winnow::error::ContextError;
use winnow::token::rest;

/// ABTP protocol version.
pub const PROTOCOL_VERSION: u8 = 0x01;

/// Size of the truncated HMAC tag appended to each frame.
pub const HMAC_TAG_LEN: usize = 16;

/// Size of the fixed frame header (before payload).
pub const HEADER_LEN: usize = 10;

/// Maximum payload size per frame.
pub const MAX_PAYLOAD_LEN: usize = 65535;

type HmacSha256 = Hmac<Sha256>;

// ---------------------------------------------------------------------------
// Flag bits
// ---------------------------------------------------------------------------

/// Frame flag bits.
pub mod flags {
    /// Session initiation request.
    pub const INIT: u8 = 0x80;
    /// End-of-transfer marker.
    pub const EOT: u8 = 0x40;
    /// Payload is deflate-compressed.
    pub const COMPRESSED: u8 = 0x20;
    /// Retransmit request (payload contains missing sequence numbers).
    pub const RETRANSMIT: u8 = 0x10;
    /// The transfer arrived and was kept (payload is its CRC-32, little-endian).
    pub const ACK: u8 = 0x08;
    /// The transfer was refused (payload is the reason, UTF-8).
    pub const NAK: u8 = 0x04;
}

// ---------------------------------------------------------------------------
// Direction and transfer type enums
// ---------------------------------------------------------------------------

/// Transfer direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Direction {
    /// Sender → Receiver (push).
    Push = 0x00,
    /// Receiver → Sender (pull / reply).
    Pull = 0x01,
    /// Bidirectional (interactive stream).
    Bidirectional = 0x02,
}

impl TryFrom<u8> for Direction {
    type Error = FrameError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0x00 => Ok(Self::Push),
            0x01 => Ok(Self::Pull),
            0x02 => Ok(Self::Bidirectional),
            _ => Err(FrameError::InvalidDirection(value)),
        }
    }
}

/// Transfer type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum TransferType {
    /// Binary file transfer (resume-capable).
    File = 0,
    /// Text transfer (line-ending conversion).
    Text = 1,
    /// Interactive stream (no pause/resume).
    Stream = 2,
    /// Mail message (RFC 5322 format).
    Mail = 3,
}

impl TryFrom<u8> for TransferType {
    type Error = FrameError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::File),
            1 => Ok(Self::Text),
            2 => Ok(Self::Stream),
            3 => Ok(Self::Mail),
            _ => Err(FrameError::InvalidTransferType(value)),
        }
    }
}

// ---------------------------------------------------------------------------
// Frame header and errors
// ---------------------------------------------------------------------------

/// Parsed ABTP frame header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameHeader {
    /// Flag bits (see [`flags`]).
    pub flags: u8,
    /// Protocol version (must be [`PROTOCOL_VERSION`]).
    pub version: u8,
    /// Transfer direction.
    pub direction: Direction,
    /// Transfer type.
    pub transfer_type: TransferType,
    /// Frame sequence number within the transfer.
    pub seq: u16,
    /// Retransmit bitmap index (meaningful only when [`flags::RETRANSMIT`] is set).
    pub retx_index: u16,
}

/// A complete parsed ABTP frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    /// Frame header.
    pub header: FrameHeader,
    /// Payload data (0 to [`MAX_PAYLOAD_LEN`] bytes).
    pub payload: Vec<u8>,
}

/// Frame encoding/decoding error.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FrameError {
    /// Frame is too short to contain a valid header + HMAC.
    #[error("frame too short: {0} bytes (minimum {min})", min = HEADER_LEN + HMAC_TAG_LEN)]
    TooShort(usize),
    /// Unsupported protocol version.
    #[error("unsupported protocol version: {0:#04x}")]
    UnsupportedVersion(u8),
    /// Invalid direction byte.
    #[error("invalid direction: {0:#04x}")]
    InvalidDirection(u8),
    /// Invalid transfer type byte.
    #[error("invalid transfer type: {0:#04x}")]
    InvalidTransferType(u8),
    /// Payload length in header does not match actual payload size.
    #[error("payload length mismatch: header says {header_len}, actual {actual_len}")]
    PayloadLengthMismatch { header_len: usize, actual_len: usize },
    /// HMAC verification failed (tampered or wrong session key).
    #[error("HMAC verification failed")]
    HmacMismatch,
}

// ---------------------------------------------------------------------------
// Encoding
// ---------------------------------------------------------------------------

impl Frame {
    /// Encode the frame into bytes with an HMAC-SHA256 tag.
    ///
    /// The session key is used to compute a truncated HMAC-SHA256 over the
    /// header and payload.
    ///
    /// # Examples
    ///
    /// ```
    /// use usrv::protocol::abtp::frame::{Frame, FrameHeader, Direction, TransferType, PROTOCOL_VERSION};
    ///
    /// let frame = Frame {
    ///     header: FrameHeader {
    ///         flags: 0,
    ///         version: PROTOCOL_VERSION,
    ///         direction: Direction::Push,
    ///         transfer_type: TransferType::File,
    ///         seq: 0,
    ///         retx_index: 0,
    ///     },
    ///     payload: b"hello".to_vec(),
    /// };
    ///
    /// let key = [0xAA; 32];
    /// let encoded = frame.encode(&key);
    /// let decoded = Frame::decode(&encoded, &key).unwrap();
    /// assert_eq!(decoded.payload, b"hello");
    /// ```
    pub fn encode(&self, session_key: &[u8; 32]) -> Vec<u8> {
        let payload_len = self.payload.len();
        let total_len = HEADER_LEN + payload_len + HMAC_TAG_LEN;
        let mut buf = Vec::with_capacity(total_len);

        // Header
        buf.push(self.header.flags);
        buf.push(self.header.version);
        buf.push(self.header.direction as u8);
        buf.push(self.header.transfer_type as u8);
        buf.extend_from_slice(&self.header.seq.to_be_bytes());
        buf.extend_from_slice(&self.header.retx_index.to_be_bytes());
        buf.extend_from_slice(&(payload_len as u16).to_be_bytes());

        // Payload
        buf.extend_from_slice(&self.payload);

        // HMAC over header + payload (everything before the tag)
        let tag = compute_hmac(session_key, &buf);
        buf.extend_from_slice(&tag);

        buf
    }

    /// Decode and verify an ABTP frame from bytes.
    ///
    /// Verifies the HMAC-SHA256 tag using the provided session key.
    /// Returns an error if the frame is malformed or the HMAC does not match.
    pub fn decode(data: &[u8], session_key: &[u8; 32]) -> Result<Self, FrameError> {
        let min_len = HEADER_LEN + HMAC_TAG_LEN;
        if data.len() < min_len {
            return Err(FrameError::TooShort(data.len()));
        }

        // Split off the HMAC tag.
        let (frame_data, tag) = data.split_at(data.len() - HMAC_TAG_LEN);

        // Verify HMAC.
        let expected_tag = compute_hmac(session_key, frame_data);
        if expected_tag != tag {
            return Err(FrameError::HmacMismatch);
        }

        // Parse header fields using winnow.
        let mut input = frame_data;
        let flags = be_u8::<_, ContextError>.parse_next(&mut input).unwrap();
        let version = be_u8::<_, ContextError>.parse_next(&mut input).unwrap();
        if version != PROTOCOL_VERSION {
            return Err(FrameError::UnsupportedVersion(version));
        }
        let dir_byte = be_u8::<_, ContextError>.parse_next(&mut input).unwrap();
        let type_byte = be_u8::<_, ContextError>.parse_next(&mut input).unwrap();
        let seq = be_u16::<_, ContextError>.parse_next(&mut input).unwrap();
        let retx_index = be_u16::<_, ContextError>.parse_next(&mut input).unwrap();
        let payload_len = be_u16::<_, ContextError>.parse_next(&mut input).unwrap() as usize;

        let direction = Direction::try_from(dir_byte)?;
        let transfer_type = TransferType::try_from(type_byte)?;

        // Validate payload length.
        let actual_payload: &[u8] = rest::<_, ContextError>.parse_next(&mut input).unwrap();
        if actual_payload.len() != payload_len {
            return Err(FrameError::PayloadLengthMismatch {
                header_len: payload_len,
                actual_len: actual_payload.len(),
            });
        }

        Ok(Frame {
            header: FrameHeader { flags, version, direction, transfer_type, seq, retx_index },
            payload: actual_payload.to_vec(),
        })
    }
}

// ---------------------------------------------------------------------------
// Retransmit request helpers
// ---------------------------------------------------------------------------

/// Encode a list of missing sequence numbers into a retransmit request payload.
///
/// Each sequence number is encoded as a 2-byte big-endian value.
pub fn encode_retransmit_request(missing_seqs: &[u16]) -> Vec<u8> {
    let mut payload = Vec::with_capacity(missing_seqs.len() * 2);
    for &seq in missing_seqs {
        payload.extend_from_slice(&seq.to_be_bytes());
    }
    payload
}

/// Decode a retransmit request payload into a list of missing sequence numbers.
///
/// Each sequence number is a big-endian `u16`. A trailing odd byte (if any)
/// is logged and discarded — this indicates a protocol violation.
pub fn decode_retransmit_request(payload: &[u8]) -> Vec<u16> {
    if !payload.len().is_multiple_of(2) {
        log::warn!(
            "ABTP retransmit request has odd length {} (trailing byte discarded)",
            payload.len()
        );
    }
    let mut input = payload;
    let mut seqs = Vec::new();
    while let Ok(seq) = be_u16::<_, ContextError>.parse_next(&mut input) {
        seqs.push(seq);
    }
    seqs
}

// ---------------------------------------------------------------------------
// HMAC helper
// ---------------------------------------------------------------------------

/// Compute truncated HMAC-SHA256 (first 16 bytes) over the given data.
fn compute_hmac(key: &[u8; 32], data: &[u8]) -> [u8; HMAC_TAG_LEN] {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC key length is always valid");
    mac.update(data);
    let result = mac.finalize().into_bytes();
    let mut tag = [0u8; HMAC_TAG_LEN];
    tag.copy_from_slice(&result[..HMAC_TAG_LEN]);
    tag
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn test_key() -> [u8; 32] {
        [0xAA; 32]
    }

    fn make_frame(flags: u8, seq: u16, payload: &[u8]) -> Frame {
        Frame {
            header: FrameHeader {
                flags,
                version: PROTOCOL_VERSION,
                direction: Direction::Push,
                transfer_type: TransferType::File,
                seq,
                retx_index: 0,
            },
            payload: payload.to_vec(),
        }
    }

    #[test]
    fn encode_decode_roundtrip_empty_payload() {
        let frame = make_frame(0, 0, b"");
        let key = test_key();
        let encoded = frame.encode(&key);
        let decoded = Frame::decode(&encoded, &key).unwrap();
        assert_eq!(decoded, frame);
    }

    #[test]
    fn encode_decode_roundtrip_with_payload() {
        let frame = make_frame(0, 42, b"hello ABTP world");
        let key = test_key();
        let encoded = frame.encode(&key);
        let decoded = Frame::decode(&encoded, &key).unwrap();
        assert_eq!(decoded, frame);
    }

    #[test]
    fn encode_decode_all_flag_combinations() {
        let key = test_key();
        for flags in [0, flags::INIT, flags::EOT, flags::COMPRESSED, flags::RETRANSMIT] {
            let frame = make_frame(flags, 1, b"data");
            let encoded = frame.encode(&key);
            let decoded = Frame::decode(&encoded, &key).unwrap();
            assert_eq!(decoded.header.flags, flags);
        }
    }

    #[test]
    fn decode_wrong_key_fails() {
        let frame = make_frame(0, 0, b"secret");
        let key = test_key();
        let encoded = frame.encode(&key);
        let wrong_key = [0xBB; 32];
        assert!(matches!(Frame::decode(&encoded, &wrong_key), Err(FrameError::HmacMismatch)));
    }

    #[test]
    fn decode_tampered_payload_fails() {
        let frame = make_frame(0, 0, b"original");
        let key = test_key();
        let mut encoded = frame.encode(&key);
        // Tamper with the payload area (after header, before HMAC).
        encoded[HEADER_LEN] ^= 0xFF;
        assert!(matches!(Frame::decode(&encoded, &key), Err(FrameError::HmacMismatch)));
    }

    #[test]
    fn decode_tampered_header_fails() {
        let frame = make_frame(0, 0, b"data");
        let key = test_key();
        let mut encoded = frame.encode(&key);
        // Tamper with the flags byte.
        encoded[0] ^= 0xFF;
        assert!(matches!(Frame::decode(&encoded, &key), Err(FrameError::HmacMismatch)));
    }

    #[test]
    fn decode_too_short() {
        let key = test_key();
        assert!(matches!(Frame::decode(&[0u8; 10], &key), Err(FrameError::TooShort(_))));
        assert!(matches!(Frame::decode(&[], &key), Err(FrameError::TooShort(_))));
    }

    #[test]
    fn decode_wrong_version() {
        let mut frame = make_frame(0, 0, b"");
        frame.header.version = 0xFF;
        let key = test_key();
        let encoded = frame.encode(&key);
        assert!(matches!(Frame::decode(&encoded, &key), Err(FrameError::UnsupportedVersion(0xFF))));
    }

    #[test]
    fn direction_roundtrip() {
        for dir in [Direction::Push, Direction::Pull, Direction::Bidirectional] {
            assert_eq!(Direction::try_from(dir as u8).unwrap(), dir);
        }
        assert!(Direction::try_from(0xFF).is_err());
    }

    #[test]
    fn transfer_type_roundtrip() {
        for tt in [TransferType::File, TransferType::Text, TransferType::Stream, TransferType::Mail]
        {
            assert_eq!(TransferType::try_from(tt as u8).unwrap(), tt);
        }
        assert!(TransferType::try_from(0xFF).is_err());
    }

    #[test]
    fn sequence_number_preserved() {
        let key = test_key();
        for seq in [0, 1, 255, 256, 0xFFFF] {
            let frame = make_frame(0, seq, b"");
            let encoded = frame.encode(&key);
            let decoded = Frame::decode(&encoded, &key).unwrap();
            assert_eq!(decoded.header.seq, seq);
        }
    }

    #[test]
    fn retransmit_request_roundtrip() {
        let missing = vec![0, 5, 10, 100, 0xFFFE];
        let payload = encode_retransmit_request(&missing);
        let decoded = decode_retransmit_request(&payload);
        assert_eq!(decoded, missing);
    }

    #[test]
    fn retransmit_request_empty() {
        let payload = encode_retransmit_request(&[]);
        assert!(payload.is_empty());
        assert!(decode_retransmit_request(&payload).is_empty());
    }

    #[test]
    fn large_payload() {
        let payload: Vec<u8> = (0..1024).map(|i| (i % 256) as u8).collect();
        let frame = make_frame(0, 99, &payload);
        let key = test_key();
        let encoded = frame.encode(&key);
        let decoded = Frame::decode(&encoded, &key).unwrap();
        assert_eq!(decoded.payload, payload);
    }

    #[test]
    fn all_directions_in_frame() {
        let key = test_key();
        for dir in [Direction::Push, Direction::Pull, Direction::Bidirectional] {
            let frame = Frame {
                header: FrameHeader {
                    flags: 0,
                    version: PROTOCOL_VERSION,
                    direction: dir,
                    transfer_type: TransferType::Stream,
                    seq: 0,
                    retx_index: 0,
                },
                payload: vec![],
            };
            let encoded = frame.encode(&key);
            let decoded = Frame::decode(&encoded, &key).unwrap();
            assert_eq!(decoded.header.direction, dir);
        }
    }

    #[test]
    fn combined_flags() {
        let key = test_key();
        let frame = make_frame(flags::INIT | flags::COMPRESSED, 0, b"init+compressed");
        let encoded = frame.encode(&key);
        let decoded = Frame::decode(&encoded, &key).unwrap();
        assert!(decoded.header.flags & flags::INIT != 0);
        assert!(decoded.header.flags & flags::COMPRESSED != 0);
        assert!(decoded.header.flags & flags::EOT == 0);
    }

    #[test]
    fn retx_index_preserved() {
        let key = test_key();
        let frame = Frame {
            header: FrameHeader {
                flags: flags::RETRANSMIT,
                version: PROTOCOL_VERSION,
                direction: Direction::Pull,
                transfer_type: TransferType::File,
                seq: 0,
                retx_index: 1234,
            },
            payload: encode_retransmit_request(&[5, 10, 15]),
        };
        let encoded = frame.encode(&key);
        let decoded = Frame::decode(&encoded, &key).unwrap();
        assert_eq!(decoded.header.retx_index, 1234);
    }
}

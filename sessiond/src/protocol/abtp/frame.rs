// SPDX-License-Identifier: MIT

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
use winnow::binary::{be_u16, u8 as byte};
use winnow::combinator::repeat;
use winnow::error::{ContextError, ErrMode};
use winnow::prelude::*;

use crate::types::abtp::Key;

/// ABTP protocol version.
pub(crate) const PROTOCOL_VERSION: u8 = 0x01;

/// Size of the truncated HMAC tag appended to each frame.
pub(crate) const HMAC_TAG_LEN: usize = 16;

/// Size of the fixed frame header (before payload).
pub(crate) const HEADER_LEN: usize = 10;

/// Maximum payload size per frame.
pub(crate) const MAX_PAYLOAD_LEN: usize = 65535;

type HmacSha256 = Hmac<Sha256>;

// ---------------------------------------------------------------------------
// Flag bits
// ---------------------------------------------------------------------------

bitflags::bitflags! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    struct Flags: u8 {
        const INIT = 0x80;
        const EOT = 0x40;
        const COMPRESSED = 0x20;
        const RETRANSMIT = 0x10;
        const ACK = 0x08;
        const NAK = 0x04;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Session initiation request.
    Init,
    Data {
        /// End-of-transfer marker.
        eot: bool,
        /// Payload is deflate-compressed.
        compressed: bool,
    },
    /// Retransmit request (payload contains missing sequence numbers).
    Retransmit,
    Ack,
    Nak,
}

impl Kind {
    fn flags(self) -> Flags {
        match self {
            Self::Init => Flags::INIT,
            Self::Data { eot, compressed } => {
                let mut flags = Flags::empty();
                flags.set(Flags::EOT, eot);
                flags.set(Flags::COMPRESSED, compressed);
                flags
            }
            Self::Retransmit => Flags::RETRANSMIT,
            Self::Ack => Flags::ACK,
            Self::Nak => Flags::NAK,
        }
    }

    fn bits(self) -> u8 {
        self.flags().bits()
    }

    fn parse(byte: u8) -> Result<Self, FrameError> {
        let flags = Flags::from_bits(byte).ok_or(FrameError::Flags(byte))?;
        let data = Flags::EOT | Flags::COMPRESSED;
        if flags == Flags::INIT {
            Ok(Self::Init)
        } else if flags == Flags::RETRANSMIT {
            Ok(Self::Retransmit)
        } else if flags == Flags::ACK {
            Ok(Self::Ack)
        } else if flags == Flags::NAK {
            Ok(Self::Nak)
        } else if data.contains(flags) {
            Ok(Self::Data {
                eot: flags.contains(Flags::EOT),
                compressed: flags.contains(Flags::COMPRESSED),
            })
        } else {
            Err(FrameError::Flags(byte))
        }
    }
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
    pub kind: Kind,
    /// Transfer direction.
    pub direction: Direction,
    /// Transfer type.
    pub transfer_type: TransferType,
    /// Frame sequence number within the transfer.
    pub seq: u16,
    /// Retransmit bitmap index (meaningful only for [`Kind::Retransmit`]).
    pub retx_index: u16,
}

impl FrameHeader {
    fn bytes(&self, payload_len: u16) -> [u8; HEADER_LEN] {
        let [seq_hi, seq_lo] = self.seq.to_be_bytes();
        let [retx_hi, retx_lo] = self.retx_index.to_be_bytes();
        let [len_hi, len_lo] = payload_len.to_be_bytes();
        [
            self.kind.bits(),
            PROTOCOL_VERSION,
            self.direction as u8,
            self.transfer_type as u8,
            seq_hi,
            seq_lo,
            retx_hi,
            retx_lo,
            len_hi,
            len_lo,
        ]
    }

    fn parse(head: &[u8; HEADER_LEN]) -> Result<(Self, u16), FrameError> {
        let mut input: &[u8] = head;
        let (flags, version, direction, transfer_type, seq, retx_index, payload_len) =
            (byte, byte, byte, byte, be_u16, be_u16, be_u16)
                .parse_next(&mut input)
                .map_err(|_: ErrMode<ContextError>| FrameError::TooShort(head.len()))?;
        if version != PROTOCOL_VERSION {
            return Err(FrameError::UnsupportedVersion(version));
        }
        let header = Self {
            kind: Kind::parse(flags)?,
            direction: Direction::try_from(direction)?,
            transfer_type: TransferType::try_from(transfer_type)?,
            seq,
            retx_index,
        };
        Ok((header, payload_len))
    }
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
    #[error("flag byte {0:#04x} is no one kind of frame")]
    Flags(u8),
    #[error("a retransmit request of {0} bytes is not whole sequence numbers")]
    OddRetransmitRequest(usize),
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
    /// use usrv::protocol::abtp::frame::{Frame, FrameHeader, Direction, Kind, TransferType};
    /// use usrv::types::abtp::Key;
    ///
    /// let frame = Frame {
    ///     header: FrameHeader {
    ///         kind: Kind::Data { eot: false, compressed: false },
    ///         direction: Direction::Push,
    ///         transfer_type: TransferType::File,
    ///         seq: 0,
    ///         retx_index: 0,
    ///     },
    ///     payload: b"hello".to_vec(),
    /// };
    ///
    /// let key = Key::from([0xAA; 32]);
    /// let encoded = frame.encode(&key);
    /// let decoded = Frame::decode(&encoded, &key).unwrap();
    /// assert_eq!(decoded.payload, b"hello");
    /// ```
    pub fn encode(&self, session_key: &Key) -> Vec<u8> {
        let payload_len = self.payload.len();
        let total_len = HEADER_LEN + payload_len + HMAC_TAG_LEN;
        let mut buf = Vec::with_capacity(total_len);

        // Header
        buf.extend_from_slice(&self.header.bytes(
            u16::try_from(payload_len).expect("a frame payload is at most MAX_PAYLOAD_LEN bytes"),
        ));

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
    pub fn decode(data: &[u8], session_key: &Key) -> Result<Self, FrameError> {
        let Some((frame_data, tag)) = data.split_last_chunk::<HMAC_TAG_LEN>() else {
            return Err(FrameError::TooShort(data.len()));
        };
        let Some((head, payload)) = frame_data.split_first_chunk::<HEADER_LEN>() else {
            return Err(FrameError::TooShort(data.len()));
        };
        if !tag_verifies(session_key, frame_data, tag) {
            return Err(FrameError::HmacMismatch);
        }
        let (header, payload_len) = FrameHeader::parse(head)?;
        if payload.len() != usize::from(payload_len) {
            return Err(FrameError::PayloadLengthMismatch {
                header_len: usize::from(payload_len),
                actual_len: payload.len(),
            });
        }
        Ok(Frame { header, payload: payload.to_vec() })
    }
}

// ---------------------------------------------------------------------------
// Retransmit request helpers
// ---------------------------------------------------------------------------

/// Encode a list of missing sequence numbers into a retransmit request payload.
///
/// Each sequence number is encoded as a 2-byte big-endian value.
pub(crate) fn encode_retransmit_request(missing_seqs: &[u16]) -> Vec<u8> {
    let mut payload = Vec::with_capacity(missing_seqs.len() * 2);
    for &seq in missing_seqs {
        payload.extend_from_slice(&seq.to_be_bytes());
    }
    payload
}

/// Decode a retransmit request payload into a list of missing sequence numbers.
///
/// Each sequence number is a big-endian `u16`.
pub fn decode_retransmit_request(payload: &[u8]) -> Result<Vec<u16>, FrameError> {
    repeat(0.., be_u16::<_, ContextError>)
        .parse(payload)
        .map_err(|_| FrameError::OddRetransmitRequest(payload.len()))
}

// ---------------------------------------------------------------------------
// HMAC helper
// ---------------------------------------------------------------------------

/// Compute truncated HMAC-SHA256 (first 16 bytes) over the given data.
fn tag_verifies(key: &Key, data: &[u8], tag: &[u8]) -> bool {
    let mut mac =
        HmacSha256::new_from_slice(key.as_bytes()).expect("HMAC key length is always valid");
    mac.update(data);
    mac.verify_truncated_left(tag).is_ok()
}

fn compute_hmac(key: &Key, data: &[u8]) -> [u8; HMAC_TAG_LEN] {
    let mut mac =
        HmacSha256::new_from_slice(key.as_bytes()).expect("HMAC key length is always valid");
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

    fn test_key() -> Key {
        Key::from([0xAA; 32])
    }

    fn make_frame(kind: Kind, seq: u16, payload: &[u8]) -> Frame {
        Frame {
            header: FrameHeader {
                kind,
                direction: Direction::Push,
                transfer_type: TransferType::File,
                seq,
                retx_index: 0,
            },
            payload: payload.to_vec(),
        }
    }

    fn signed(unsigned: &[u8], key: &Key) -> Vec<u8> {
        let mut frame = unsigned.to_vec();
        frame.extend_from_slice(&compute_hmac(key, unsigned));
        frame
    }

    const DATA: Kind = Kind::Data { eot: false, compressed: false };

    #[test]
    fn a_header_round_trips_through_its_ten_bytes() {
        let header = FrameHeader {
            kind: Kind::Data { eot: true, compressed: false },
            direction: Direction::Push,
            transfer_type: TransferType::File,
            seq: 0x0102,
            retx_index: 0x0304,
        };
        let bytes = header.bytes(0x0506);
        assert_eq!(bytes[1], PROTOCOL_VERSION);
        assert_eq!(&bytes[4..], &[0x01, 0x02, 0x03, 0x04, 0x05, 0x06]);
        assert_eq!(FrameHeader::parse(&bytes), Ok((header, 0x0506)));
    }

    #[test]
    fn a_header_of_another_version_is_refused() {
        let mut bytes = make_frame(DATA, 0, b"").header.bytes(0);
        bytes[1] = 0xFF;
        assert_eq!(FrameHeader::parse(&bytes), Err(FrameError::UnsupportedVersion(0xFF)));
    }

    #[test]
    fn encode_decode_roundtrip_empty_payload() {
        let frame = make_frame(DATA, 0, b"");
        let key = test_key();
        let encoded = frame.encode(&key);
        let decoded = Frame::decode(&encoded, &key).unwrap();
        assert_eq!(decoded, frame);
    }

    #[test]
    fn encode_decode_roundtrip_with_payload() {
        let frame = make_frame(DATA, 42, b"hello ABTP world");
        let key = test_key();
        let encoded = frame.encode(&key);
        let decoded = Frame::decode(&encoded, &key).unwrap();
        assert_eq!(decoded, frame);
    }

    #[test]
    fn every_kind_of_frame_round_trips() {
        let key = test_key();
        for kind in [
            DATA,
            Kind::Data { eot: true, compressed: false },
            Kind::Data { eot: false, compressed: true },
            Kind::Data { eot: true, compressed: true },
            Kind::Init,
            Kind::Retransmit,
            Kind::Ack,
            Kind::Nak,
        ] {
            let frame = make_frame(kind, 1, b"data");
            let decoded = Frame::decode(&frame.encode(&key), &key).unwrap();
            assert_eq!(decoded.header.kind, kind);
        }
    }

    #[test]
    fn a_flag_byte_naming_two_kinds_is_refused() {
        let key = test_key();
        let mut unsigned = make_frame(Kind::Init, 0, b"").encode(&key);
        unsigned.truncate(unsigned.len() - HMAC_TAG_LEN);
        unsigned[0] = 0x80 | 0x40;
        assert_eq!(Frame::decode(&signed(&unsigned, &key), &key), Err(FrameError::Flags(0xC0)));
        unsigned[0] = 0x08 | 0x04;
        assert_eq!(Frame::decode(&signed(&unsigned, &key), &key), Err(FrameError::Flags(0x0C)));
    }

    #[test]
    fn decode_wrong_key_fails() {
        let frame = make_frame(DATA, 0, b"secret");
        let key = test_key();
        let encoded = frame.encode(&key);
        let wrong_key = Key::from([0xBB; 32]);
        assert!(matches!(Frame::decode(&encoded, &wrong_key), Err(FrameError::HmacMismatch)));
    }

    #[test]
    fn decode_tampered_payload_fails() {
        let frame = make_frame(DATA, 0, b"original");
        let key = test_key();
        let mut encoded = frame.encode(&key);
        // Tamper with the payload area (after header, before HMAC).
        encoded[HEADER_LEN] ^= 0xFF;
        assert!(matches!(Frame::decode(&encoded, &key), Err(FrameError::HmacMismatch)));
    }

    #[test]
    fn decode_tampered_header_fails() {
        let frame = make_frame(DATA, 0, b"data");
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
        let key = test_key();
        let mut unsigned = make_frame(DATA, 0, b"").encode(&key);
        unsigned.truncate(unsigned.len() - HMAC_TAG_LEN);
        unsigned[1] = 0xFF;
        assert_eq!(
            Frame::decode(&signed(&unsigned, &key), &key),
            Err(FrameError::UnsupportedVersion(0xFF))
        );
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
            let frame = make_frame(DATA, seq, b"");
            let encoded = frame.encode(&key);
            let decoded = Frame::decode(&encoded, &key).unwrap();
            assert_eq!(decoded.header.seq, seq);
        }
    }

    #[test]
    fn retransmit_request_roundtrip() {
        let missing = vec![0, 5, 10, 100, 0xFFFE];
        let payload = encode_retransmit_request(&missing);
        assert_eq!(decode_retransmit_request(&payload), Ok(missing));
        assert_eq!(decode_retransmit_request(&[]), Ok(vec![]));
        assert_eq!(decode_retransmit_request(&[0, 5, 9]), Err(FrameError::OddRetransmitRequest(3)));
    }

    #[test]
    fn large_payload() {
        let payload: Vec<u8> = (0..1024).map(|i| (i % 256) as u8).collect();
        let frame = make_frame(DATA, 99, &payload);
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
                    kind: DATA,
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
    fn retx_index_preserved() {
        let key = test_key();
        let frame = Frame {
            header: FrameHeader {
                kind: Kind::Retransmit,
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
    #[test]
    fn a_tag_verifies_only_against_the_bytes_and_key_it_was_made_for() {
        let key = Key::from([7u8; 32]);
        let tag = compute_hmac(&key, b"frame");
        assert!(tag_verifies(&key, b"frame", &tag));
        assert!(!tag_verifies(&key, b"framf", &tag));
        assert!(!tag_verifies(&Key::from([8u8; 32]), b"frame", &tag));
        let mut flipped = tag;
        flipped[15] ^= 1;
        assert!(!tag_verifies(&key, b"frame", &flipped));
    }
    #[test]
    fn the_flag_byte_is_a_set_of_named_bits_and_only_those() {
        assert_eq!(Flags::from_bits(0x02), None);
        assert_eq!(Flags::from_bits(0x60), Some(Flags::EOT | Flags::COMPRESSED));
        assert_eq!(Kind::parse(0x02), Err(FrameError::Flags(0x02)));
        let data = Kind::Data { eot: true, compressed: true };
        assert_eq!(Kind::parse(data.bits()), Ok(data));
        assert_eq!(Kind::Init.bits(), 0x80);
    }
}

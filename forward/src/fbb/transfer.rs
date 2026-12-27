// SPDX-License-Identifier: ISC

//! Binary message transfer framing for FBB forwarding.
//!
//! FBB binary transfer uses three marker bytes to frame message data:
//!
//! - `0x01` — **Header**: contains the message title and a resume offset.
//! - `0x02` — **Data block**: a chunk of message body (single-byte length, 0 = 256).
//! - `0x04` — **End-of-transfer**: checksum byte (negation of running sum across
//!   ALL data bytes in the session).
//!
//! ## Wire format
//!
//! ```text
//! [0x01] [header_len: u8] [title bytes..] [NUL] [offset: 6 ASCII digits + NUL]
//! [0x02] [block_len: u8 (0=256)] [data bytes..]
//! ...more 0x02 blocks...
//! [0x04] [checksum: u8]
//! ```
//!
//! The `header_len` byte equals `strlen(title) + 8` (title + NUL + 7 offset bytes).
//! The offset is encoded as a 7-byte NUL-terminated ASCII string (`sprintf "%06d"`).
//! Data blocks have a single-byte length where 0 means 256 bytes.
//! The end-of-transfer checksum is the two's-complement negation of the running
//! sum of ALL data bytes across ALL blocks in the session.

use urf_mail::{message, octets};
use winnow::binary::{length_take, u8 as byte};
use winnow::error::{ContextError, ErrMode};
use winnow::prelude::*;

use crate::fbb::bodies;

/// Marker byte for the header frame.
const MARKER_HEADER: u8 = 0x01;
/// Marker byte for a data block frame.
const MARKER_DATA: u8 = 0x02;
/// Marker byte for end-of-transfer.
const MARKER_END: u8 = 0x04;

/// Maximum title length (limited to what fits in the header length
/// byte beside the NUL and the seven offset bytes).
pub(crate) const MAX_TITLE_LEN: usize = 247;

/// Block size for data frames: the maximum, 256 (encoded as length
/// byte 0).
const BLOCK: usize = 256;

const RESTART_BLOCK: usize = 6;

/// Errors that can occur during binary transfer decoding.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TransferError {
    /// An unrecognized marker byte was encountered.
    #[error("invalid transfer marker: 0x{0:02X}")]
    InvalidMarker(u8),
    /// The frame data ended prematurely.
    #[error("truncated transfer frame")]
    TruncatedFrame,
    /// The data bytes and the checksum byte did not sum to zero.
    #[error(
        "data block checksum mismatch: the data and the checksum byte sum to 0x{sum:02X}, not 0"
    )]
    ChecksumMismatch { sum: u8 },
    #[error("the body is larger than 10 MiB")]
    BodyTooLarge,
    /// The title exceeds `MAX_TITLE_LEN` bytes.
    #[error("title exceeds {MAX_TITLE_LEN} bytes")]
    TitleTooLong,
    #[error("restart offset {0} exceeds six decimal digits")]
    RestartTooLarge(usize),
    #[error("restart at {0} is inside the first {RESTART_BLOCK} bytes, which every restart sends")]
    RestartTooEarly(usize),
    /// The partner asked to restart past the end of the body.
    #[error("restart at {offset} is past the end of a {len} byte body")]
    RestartPastEnd {
        /// The offset the partner asked for.
        offset: usize,
        /// The body's length.
        len: usize,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Body {
    pub title: message::Subject,
    pub body: Vec<u8>,
    pub restart: usize,
}

/// Encode a message into FBB binary transfer frames.
///
/// Produces the full byte sequence: a `0x01` header frame, one or more `0x02`
/// data blocks (each up to 256 bytes of payload), a `0x04`
/// end-of-transfer marker, and a session-wide checksum byte.
///
/// Only the body from `offset` on is sent, and before it, when `offset` is
/// not 0, a block of the body's first six bytes.  The header carries `offset`,
/// so that the receiving station can append the data to what it already has.
pub fn encode(
    title: &message::Subject,
    body: &[u8],
    offset: usize,
) -> Result<Vec<u8>, TransferError> {
    let mut out = header(title, offset)?;
    let Some(rest) = body.get(offset..) else {
        return Err(TransferError::RestartPastEnd { offset, len: body.len() });
    };
    let repeated: &[u8] = match offset {
        0 => &[],
        1..RESTART_BLOCK => return Err(TransferError::RestartTooEarly(offset)),
        _ => &body[..RESTART_BLOCK],
    };

    // Running checksum across ALL data bytes in the session
    let mut session_checksum: u8 = 0;

    // Data blocks: [0x02] [len: u8, 0=256] [data bytes..]
    for chunk in repeated.chunks(BLOCK).chain(rest.chunks(BLOCK)) {
        let len = chunk.len();
        out.push(MARKER_DATA);
        // Length byte: 0 means 256
        out.push(u8::try_from(len).unwrap_or(0));
        out.extend_from_slice(chunk);
        // Accumulate into session-wide checksum
        for &b in chunk {
            session_checksum = session_checksum.wrapping_add(b);
        }
    }

    // End-of-transfer: [0x04] [checksum]
    // Checksum is the negation of the running sum (so that sum + checksum == 0)
    out.push(MARKER_END);
    out.push(session_checksum.wrapping_neg());

    Ok(out)
}

fn header(title: &message::Subject, offset: usize) -> Result<Vec<u8>, TransferError> {
    let title_bytes: &[u8] = title;
    if title_bytes.len() > MAX_TITLE_LEN {
        return Err(TransferError::TitleTooLong);
    }
    if offset > 999_999 {
        return Err(TransferError::RestartTooLarge(offset));
    }
    let mut out = Vec::new();

    // Header frame: [0x01] [header_len] [title..NUL] [6-digit ASCII offset + NUL]
    out.push(MARKER_HEADER);
    let header_len = title_bytes.len() + 8; // title + NUL + "%06d" (6 digits + NUL = 7 bytes)
    out.push(u8::try_from(header_len).map_err(|_| TransferError::TitleTooLong)?);
    out.extend_from_slice(title_bytes);
    out.push(0x00); // NUL terminator for title
    // 7-byte ASCII offset: sprintf("%06d", offset) + NUL
    let offset_str = format!("{offset:06}");
    out.extend_from_slice(offset_str.as_bytes());
    out.push(0x00); // NUL terminator for offset
    Ok(out)
}

/// Decode a complete FBB binary message from transfer frames.
///
/// The input is the concatenated bytes of all frames (`0x01` header +
/// `0x02` data blocks + `0x04` end marker + checksum byte).
///
/// Returns the message and how many bytes of `data` were processed, which
/// is needed when multiple messages are concatenated in a single buffer.
///
/// # Errors
///
/// Returns [`TransferError`] on malformed data, checksum mismatches, or
/// truncated frames.
pub fn decode(data: &[u8]) -> Result<(Body, usize), TransferError> {
    let truncated = |_: ErrMode<ContextError>| TransferError::TruncatedFrame;
    let mut input = data;
    let marker = byte.parse_next(&mut input).map_err(truncated)?;
    if marker != MARKER_HEADER {
        return Err(TransferError::InvalidMarker(marker));
    }
    let header: &[u8] = length_take(byte).parse_next(&mut input).map_err(truncated)?;
    let mut fields = header.split(|&octet| octet == 0);
    let title = fields.next().unwrap_or_default();
    let offset = fields.next().unwrap_or_default();
    let restart = octets::parse(offset.trim_ascii()).unwrap_or(0);

    let mut body = Vec::new();
    let mut sum: u8 = 0;
    loop {
        let marker = byte.parse_next(&mut input).map_err(truncated)?;
        match marker {
            MARKER_DATA => {
                let block: &[u8] =
                    length_take(byte.map(|n: u8| if n == 0 { BLOCK } else { usize::from(n) }))
                        .parse_next(&mut input)
                        .map_err(truncated)?;
                sum = block.iter().fold(sum, |sum, b| sum.wrapping_add(*b));
                body.extend_from_slice(block);
                if body.len() > bodies::LIMIT {
                    return Err(TransferError::BodyTooLarge);
                }
            }
            MARKER_END => {
                let check = byte.parse_next(&mut input).map_err(truncated)?;
                sum = sum.wrapping_add(check);
                if sum != 0 {
                    return Err(TransferError::ChecksumMismatch { sum });
                }
                break;
            }
            other => return Err(TransferError::InvalidMarker(other)),
        }
    }
    Ok((Body { title: title.into(), body, restart }, data.len() - input.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decoded(data: &[u8]) -> Body {
        let (message, consumed) = decode(data).unwrap();
        assert_eq!(consumed, data.len());
        message
    }

    #[test]
    fn roundtrip_small_body() {
        let encoded = encode(&"Test Message".into(), b"Hello, world!", 0).unwrap();
        assert_eq!(
            decoded(&encoded),
            Body { title: "Test Message".into(), body: b"Hello, world!".to_vec(), restart: 0 }
        );
    }

    #[test]
    fn roundtrip_multi_block() {
        let body: Vec<u8> = (0..1000).map(|i| (i % 256) as u8).collect();
        let encoded = encode(&"Big Message".into(), &body, 0).unwrap();
        assert_eq!(decoded(&encoded), Body { title: "Big Message".into(), body, restart: 0 });
    }

    #[test]
    fn a_restart_sends_the_body_from_the_offset_and_says_so() {
        // LinBPQ sends a block of the first six bytes of the compressed
        // body, which the receiver discards, then skips RestartFrom bytes of
        // it and the receiver appends from there (FBBRoutines.c:1446-1463),
        // so sending the whole body after that header would corrupt the
        // message.
        let encoded = encode(&"Resume Test".into(), b"abcdefghij", 8).unwrap();
        assert_eq!(
            encoded,
            [
                &[0x01, 19][..],
                b"Resume Test\x00000008\x00",
                &[0x02, 6, b'a', b'b', b'c', b'd', b'e', b'f'],
                &[0x02, 2, b'i', b'j'],
                &[0x04, 0xD8],
            ]
            .concat()
        );
    }

    #[test]
    fn a_body_without_an_end_is_read_up_to_ten_mebibytes() {
        let largest = vec![b'a'; 10 * 1024 * 1024];
        let encoded = encode(&"Large".into(), &largest, 0).unwrap();
        let unended = &encoded[..encoded.len() - 2];
        assert_eq!(decode(unended), Err(TransferError::TruncatedFrame));
        let longer = [unended, &[MARKER_DATA, 1, b'a']].concat();
        assert_eq!(decode(&longer), Err(TransferError::BodyTooLarge));
        assert_eq!(TransferError::BodyTooLarge.to_string(), "the body is larger than 10 MiB");
    }

    #[test]
    fn a_restart_past_the_end_is_refused() {
        assert_eq!(
            encode(&"Resume Test".into(), b"data", 5),
            Err(TransferError::RestartPastEnd { offset: 5, len: 4 })
        );
        assert_eq!(
            encode(&"Resume Test".into(), b"abcdef", 6).unwrap().len(),
            2 + 19 + (2 + 6) + 2,
            "a restart at the end sends the header, the first six octets and the end marker"
        );
    }

    #[test]
    fn a_restart_inside_the_first_six_octets_is_refused() {
        for offset in 1..=5 {
            assert_eq!(
                encode(&"Resume Test".into(), b"abcdefghij", offset),
                Err(TransferError::RestartTooEarly(offset))
            );
        }
        assert_eq!(
            TransferError::RestartTooEarly(5).to_string(),
            "restart at 5 is inside the first 6 bytes, which every restart sends"
        );
    }

    #[test]
    fn large_offset() {
        // 6-digit ASCII offset can hold up to 999999
        let offset = 70_000usize;
        let body = vec![b'x'; 70_003];
        let encoded = encode(&"Large Offset".into(), &body, offset).unwrap();
        assert_eq!(
            decoded(&encoded),
            Body { title: "Large Offset".into(), body: b"xxxxxxxxx".to_vec(), restart: offset }
        );
    }

    #[test]
    fn empty_body() {
        let encoded = encode(&"Empty".into(), b"", 0).unwrap();
        assert_eq!(decoded(&encoded), Body { title: "Empty".into(), body: vec![], restart: 0 });
    }

    #[test]
    fn checksum_mismatch_detected() {
        let mut encoded = encode(&"Bad Checksum".into(), b"hello", 0).unwrap();
        // The last byte is the checksum byte (after 0x04 marker).
        let cksum_pos = encoded.len() - 1;
        encoded[cksum_pos] ^= 0xFF; // Corrupt the checksum.
        assert_eq!(decode(&encoded), Err(TransferError::ChecksumMismatch { sum: 0x27 }));
        assert_eq!(
            decode(&encoded).unwrap_err().to_string(),
            "data block checksum mismatch: the data and the checksum byte sum to 0x27, not 0"
        );
    }

    #[test]
    fn title_too_long() {
        let long_title = "A".repeat(248);
        assert_eq!(encode(&long_title.into(), b"x", 0), Err(TransferError::TitleTooLong));
        assert_eq!(TransferError::TitleTooLong.to_string(), "title exceeds 247 bytes");
    }

    #[test]
    fn a_frame_cut_at_a_block_boundary_is_truncated_not_complete() {
        let body = vec![0x42; 300];
        let encoded = encode(&"Cut".into(), &body, 0).unwrap();
        let first_block_end = 2 + 3 + 1 + 7 + 2 + 256;
        assert_eq!(decode(&encoded[..first_block_end]), Err(TransferError::TruncatedFrame));
        assert_eq!(decode(&encoded[..encoded.len() - 2]), Err(TransferError::TruncatedFrame));
    }

    #[test]
    fn the_longest_title_round_trips() {
        let title = message::Subject::from("A".repeat(247));
        let encoded = encode(&title, b"x", 0).unwrap();
        assert_eq!(encoded[1], 255);
        assert_eq!(decoded(&encoded), Body { title, body: b"x".to_vec(), restart: 0 });
    }

    #[test]
    fn invalid_marker() {
        assert_eq!(decode(&[0xFF]), Err(TransferError::InvalidMarker(0xFF)));
    }

    #[test]
    fn truncated_header() {
        // Just the header marker and a header length, but not enough bytes.
        assert_eq!(decode(&[MARKER_HEADER, 15]), Err(TransferError::TruncatedFrame));
    }

    fn header(title: &str) -> Vec<u8> {
        let mut frame = vec![MARKER_HEADER, (title.len() + 8) as u8];
        frame.extend_from_slice(title.as_bytes());
        frame.push(0x00); // title NUL
        frame.extend_from_slice(b"000000"); // 6-digit offset
        frame.push(0x00); // offset NUL
        frame
    }

    fn hello_after(header: &[u8]) -> Vec<u8> {
        [header, &[MARKER_DATA, 5], b"Hello", &[MARKER_END, 0x0C]].concat()
    }

    #[test]
    fn a_header_may_have_an_offset_of_fewer_than_six_digits() {
        let restart_at_0 = Body { title: "Hi".into(), body: b"Hello".to_vec(), restart: 0 };
        assert_eq!(decoded(&hello_after(b"\x01\x05Hi\x000\x00")), restart_at_0);
        let restart_at_42 = Body { restart: 42, ..restart_at_0 };
        assert_eq!(decoded(&hello_after(b"\x01\x06Hi\x0042\x00")), restart_at_42);
    }

    #[test]
    fn a_header_that_ends_at_its_title_has_no_restart() {
        let hello = Body { title: "Hi".into(), body: b"Hello".to_vec(), restart: 0 };
        assert_eq!(decoded(&hello_after(b"\x01\x03Hi\x00")), hello);
        assert_eq!(decoded(&hello_after(b"\x01\x02Hi")), hello);
    }

    #[test]
    fn truncated_data_block() {
        // Build a valid header, then a data block that claims 100 bytes but has fewer.
        let mut frame = header("Trunc");
        frame.extend_from_slice(&[MARKER_DATA, 100, 0xAA, 0xBB]);
        assert_eq!(decode(&frame), Err(TransferError::TruncatedFrame));
    }

    #[test]
    fn a_partner_may_send_blocks_of_any_length() {
        let mut frame = header("Any");
        frame.extend_from_slice(&[MARKER_DATA, 3, 1, 2, 3]);
        frame.push(MARKER_DATA);
        frame.push(0);
        frame.extend_from_slice(&[4; 256]);
        frame.push(MARKER_END);
        frame.push((1u8 + 2 + 3).wrapping_add(4u8.wrapping_mul(0)).wrapping_neg());
        let mut body = vec![1, 2, 3];
        body.extend_from_slice(&[4; 256]);
        assert_eq!(decoded(&frame), Body { title: "Any".into(), body, restart: 0 });
    }

    #[test]
    fn block_size_256_uses_zero_length_byte() {
        // 256-byte blocks should use length byte 0 (C convention)
        let body = vec![0x42; 256];
        let encoded = encode(&"Full".into(), &body, 0).unwrap();

        // Find the data block: after header, we should see [0x02] [0x00] [256 data bytes]
        let header_len = "Full".len() + 8;
        let data_block_start = 2 + header_len; // MARKER_HEADER + header_len_byte + header payload
        assert_eq!(encoded[data_block_start], MARKER_DATA);
        assert_eq!(encoded[data_block_start + 1], 0x00); // 0 means 256
        assert_eq!(decoded(&encoded).body, body);
    }

    #[test]
    fn block_size_512_body_two_256_blocks() {
        // 512 bytes should produce two full blocks with length byte 0
        let body = vec![0xAB; 512];
        let encoded = encode(&"TwoFull".into(), &body, 0).unwrap();
        assert_eq!(encoded.len(), 2 + 7 + 8 + 2 * (2 + 256) + 2);
        assert_eq!(decoded(&encoded).body, body);
    }

    #[test]
    fn empty_data_returns_error() {
        assert_eq!(decode(&[]), Err(TransferError::TruncatedFrame));
    }

    #[test]
    fn header_wire_format_matches_c() {
        // Verify the exact wire format of the header:
        // [0x01] [strlen(title)+8] [title..NUL] ["%06d" offset..NUL]
        let body = vec![b'x'; 123];
        let encoded = encode(&"Hello".into(), &body, 123).unwrap();

        assert_eq!(encoded[0], 0x01); // MARKER_HEADER
        assert_eq!(encoded[1], 5 + 8); // title_len(5) + 8
        assert_eq!(&encoded[2..7], b"Hello"); // title bytes
        assert_eq!(encoded[7], 0x00); // title NUL
        assert_eq!(&encoded[8..14], b"000123"); // "%06d" format
        assert_eq!(encoded[14], 0x00); // offset NUL
    }

    #[test]
    fn session_checksum_spans_multiple_blocks() {
        // Checksum must cover ALL data bytes across ALL blocks
        let body: Vec<u8> = (0..500).map(|i| (i % 256) as u8).collect();
        let encoded = encode(&"Multi".into(), &body, 0).unwrap();

        let cksum_byte = *encoded.last().unwrap();
        let data_sum: u8 = body.iter().fold(0u8, |a, &b| a.wrapping_add(b));
        assert_eq!(data_sum.wrapping_add(cksum_byte), 0);
        assert_eq!(decoded(&encoded).body, body);
    }

    #[test]
    fn concatenated_messages_decode_one_at_a_time() {
        let enc1 = encode(&"Msg1".into(), b"first message", 0).unwrap();
        let enc2 = encode(&"Msg2".into(), b"second message", 0).unwrap();
        let combined = [enc1.as_slice(), enc2.as_slice()].concat();

        let (first, consumed1) = decode(&combined).unwrap();
        assert_eq!(
            first,
            Body { title: "Msg1".into(), body: b"first message".to_vec(), restart: 0 }
        );
        assert_eq!(consumed1, enc1.len());

        let (second, consumed2) = decode(&combined[consumed1..]).unwrap();
        assert_eq!(
            second,
            Body { title: "Msg2".into(), body: b"second message".to_vec(), restart: 0 }
        );
        assert_eq!(consumed2, enc2.len());
    }
}

#[cfg(test)]
mod properties;

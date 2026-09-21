// SPDX-License-Identifier: MIT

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

/// Marker byte for the header frame.
pub const MARKER_HEADER: u8 = 0x01;
/// Marker byte for a data block frame.
pub const MARKER_DATA: u8 = 0x02;
/// Marker byte for end-of-transfer.
pub const MARKER_END: u8 = 0x04;

/// Maximum title length (limited to what fits in the header length
/// byte beside the NUL and the seven offset bytes).
pub const MAX_TITLE_LEN: usize = 247;

/// Default block size for data frames.
///
/// B2 uses 256-byte blocks and FB compressed uses 250-byte blocks. The
/// maximum is 256 (encoded as length byte 0).
pub const DEFAULT_BLOCK_SIZE: usize = 256;

/// Errors that can occur during binary transfer decoding.
#[derive(Debug, PartialEq)]
pub enum TransferError {
    /// An unrecognized marker byte was encountered.
    InvalidMarker(u8),
    /// The frame data ended prematurely.
    TruncatedFrame,
    /// A data block's checksum did not match.
    ChecksumMismatch {
        /// The checksum computed from the data bytes.
        expected: u8,
        /// The checksum byte read from the frame.
        got: u8,
    },
    /// The title exceeds [`MAX_TITLE_LEN`] bytes.
    TitleTooLong,
    /// The partner asked to restart past the end of the body.
    RestartPastEnd {
        /// The offset the partner asked for.
        offset: usize,
        /// The body's length.
        len: usize,
    },
}

impl std::fmt::Display for TransferError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TransferError::InvalidMarker(b) => {
                write!(f, "invalid transfer marker: 0x{b:02X}")
            }
            TransferError::TruncatedFrame => write!(f, "truncated transfer frame"),
            TransferError::ChecksumMismatch { expected, got } => {
                write!(
                    f,
                    "data block checksum mismatch: expected 0x{expected:02X}, got 0x{got:02X}"
                )
            }
            TransferError::TitleTooLong => write!(f, "title exceeds {MAX_TITLE_LEN} bytes"),
            TransferError::RestartPastEnd { offset, len } => {
                write!(f, "restart at {offset} is past the end of a {len} byte body")
            }
        }
    }
}

impl std::error::Error for TransferError {}

/// Compute the checksum for a data block.
///
/// This is the sum of all data bytes modulo 256 (wrapping addition).
pub fn transfer_checksum(data: &[u8]) -> u8 {
    data.iter().fold(0u8, |acc, &b| acc.wrapping_add(b))
}

/// Encode a message into FBB binary transfer frames.
///
/// Produces the full byte sequence: a `0x01` header frame, one or more `0x02`
/// data blocks (each up to `block_size` bytes of payload), a `0x04`
/// end-of-transfer marker, and a session-wide checksum byte.
///
/// The `offset` parameter is stored in the header for resume support — the
/// receiving station can use it to request retransmission from a given byte
/// position.
///
/// ## Wire format details
///
/// - Header: `[0x01] [header_len] [title..NUL] [6-digit ASCII offset + NUL]`
///   where `header_len = strlen(title) + 8`.
/// - Data blocks: `[0x02] [len: u8, 0=256] [data bytes..]`
/// - End: `[0x04] [checksum]` where checksum is `(-(sum of all data bytes)) & 0xFF`.
///
/// # Panics
///
/// Panics if `block_size` is 0 or greater than 256.
pub fn encode_binary_message(
    title: &str,
    body: &[u8],
    offset: usize,
    block_size: usize,
) -> Result<Vec<u8>, TransferError> {
    assert!(block_size > 0, "block_size must be > 0");
    assert!(block_size <= 256, "block_size must be <= 256");

    let title_bytes = title.as_bytes();
    if title_bytes.len() > MAX_TITLE_LEN {
        return Err(TransferError::TitleTooLong);
    }
    let Some(rest) = body.get(offset..) else {
        return Err(TransferError::RestartPastEnd { offset, len: body.len() });
    };

    let mut out = Vec::new();

    // Header frame: [0x01] [header_len] [title..NUL] [6-digit ASCII offset + NUL]
    // header_len = strlen(title) + 8 (title bytes + NUL + 7 offset bytes)
    out.push(MARKER_HEADER);
    let header_len = title_bytes.len() + 8; // title + NUL + "%06d" (6 digits + NUL = 7 bytes)
    out.push(header_len as u8);
    out.extend_from_slice(title_bytes);
    out.push(0x00); // NUL terminator for title
    // 7-byte ASCII offset: sprintf("%06d", offset) + NUL
    let offset_str = format!("{offset:06}");
    out.extend_from_slice(offset_str.as_bytes());
    out.push(0x00); // NUL terminator for offset

    // Running checksum across ALL data bytes in the session
    let mut session_checksum: u8 = 0;

    // Data blocks: [0x02] [len: u8, 0=256] [data bytes..]
    for chunk in rest.chunks(block_size) {
        let len = chunk.len();
        out.push(MARKER_DATA);
        // Length byte: 0 means 256
        if len == 256 {
            out.push(0);
        } else {
            out.push(len as u8);
        }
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

/// Decode a complete FBB binary message from transfer frames.
///
/// The input is the concatenated bytes of all frames (`0x01` header +
/// `0x02` data blocks + `0x04` end marker + checksum byte).
///
/// Returns `(title, body, resume_offset)`.
///
/// ## Wire format
///
/// - Header: `[0x01] [header_len] [title..NUL] [6-digit ASCII offset + NUL]`
/// - Data blocks: `[0x02] [len: u8, 0=256] [data bytes..]`
/// - End: `[0x04] [checksum]` — checksum verifies that the running sum of
///   all data bytes plus the checksum byte equals zero.
///
/// # Errors
///
/// Returns [`TransferError`] on malformed data, checksum mismatches, or
/// truncated frames.
pub fn decode_binary_message(data: &[u8]) -> Result<(String, Vec<u8>, usize), TransferError> {
    let (title, body, offset, _consumed) = decode_binary_message_counted(data)?;
    Ok((title, body, offset))
}

/// Decode a complete FBB binary message, returning the consumed byte count.
///
/// Identical to [`decode_binary_message`] but returns four values:
/// `(title, body, resume_offset, consumed_bytes)`.  The `consumed_bytes`
/// value indicates how many bytes of `data` were processed, which is
/// needed when multiple messages are concatenated in a single buffer.
pub fn decode_binary_message_counted(
    data: &[u8],
) -> Result<(String, Vec<u8>, usize, usize), TransferError> {
    if data.is_empty() {
        return Err(TransferError::TruncatedFrame);
    }

    let mut pos = 0;

    // --- Header frame ---
    if data[pos] != MARKER_HEADER {
        return Err(TransferError::InvalidMarker(data[pos]));
    }
    pos += 1;

    if pos >= data.len() {
        return Err(TransferError::TruncatedFrame);
    }
    let header_len = data[pos] as usize;
    pos += 1;

    if pos + header_len > data.len() {
        return Err(TransferError::TruncatedFrame);
    }

    let header_payload = &data[pos..pos + header_len];
    let title_end =
        header_payload.iter().position(|&b| b == 0).ok_or(TransferError::TruncatedFrame)?;
    let title = String::from_utf8_lossy(&header_payload[..title_end]).into_owned();

    let offset_start = title_end + 1;
    if offset_start + 7 > header_payload.len() {
        return Err(TransferError::TruncatedFrame);
    }
    let offset_bytes = &header_payload[offset_start..offset_start + 6];
    let offset_str = std::str::from_utf8(offset_bytes).unwrap_or("0");
    let offset: usize = offset_str.trim().parse().unwrap_or(0);

    pos += header_len;

    // --- Data blocks ---
    let mut body = Vec::new();
    let mut session_checksum: u8 = 0;

    loop {
        if pos >= data.len() {
            return Err(TransferError::TruncatedFrame);
        }
        match data[pos] {
            MARKER_DATA => {
                pos += 1;
                if pos >= data.len() {
                    return Err(TransferError::TruncatedFrame);
                }
                let len = if data[pos] == 0 { 256usize } else { data[pos] as usize };
                pos += 1;
                if pos + len > data.len() {
                    return Err(TransferError::TruncatedFrame);
                }
                let block_data = &data[pos..pos + len];
                pos += len;
                for &b in block_data {
                    session_checksum = session_checksum.wrapping_add(b);
                }
                body.extend_from_slice(block_data);
            }
            MARKER_END => {
                pos += 1;
                if pos >= data.len() {
                    return Err(TransferError::TruncatedFrame);
                }
                let cksum_byte = data[pos];
                pos += 1; // consume checksum byte
                session_checksum = session_checksum.wrapping_add(cksum_byte);
                if session_checksum != 0 {
                    return Err(TransferError::ChecksumMismatch {
                        expected: 0,
                        got: session_checksum,
                    });
                }
                break;
            }
            other => {
                return Err(TransferError::InvalidMarker(other));
            }
        }
    }

    Ok((title, body, offset, pos))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_small_body() {
        let title = "Test Message";
        let body = b"Hello, world!";
        let encoded = encode_binary_message(title, body, 0, DEFAULT_BLOCK_SIZE).unwrap();
        let (dec_title, dec_body, dec_offset) = decode_binary_message(&encoded).unwrap();
        assert_eq!(dec_title, title);
        assert_eq!(dec_body, body);
        assert_eq!(dec_offset, 0);
    }

    #[test]
    fn roundtrip_multi_block() {
        let title = "Big Message";
        let body: Vec<u8> = (0..1000).map(|i| (i % 256) as u8).collect();
        let encoded = encode_binary_message(title, &body, 0, 100).unwrap();
        let (dec_title, dec_body, dec_offset) = decode_binary_message(&encoded).unwrap();
        assert_eq!(dec_title, title);
        assert_eq!(dec_body, body);
        assert_eq!(dec_offset, 0);
    }

    #[test]
    fn a_restart_sends_the_body_from_the_offset_and_says_so() {
        // LinBPQ skips RestartFrom bytes of the compressed body and the
        // receiver appends from there (FBBRoutines.c:1446-1463); sending
        // the whole body after that header corrupted the message.
        let encoded = encode_binary_message("Resume Test", b"data", 2, DEFAULT_BLOCK_SIZE).unwrap();
        assert_eq!(
            encoded,
            [
                &[0x01, 19][..],
                b"Resume Test\x00000002\x00",
                &[0x02, 2, b't', b'a'],
                &[0x04, b't'.wrapping_add(b'a').wrapping_neg()],
            ]
            .concat()
        );
        let (_, dec_body, offset) = decode_binary_message(&encoded).unwrap();
        assert_eq!((dec_body.as_slice(), offset), (&b"ta"[..], 2));
    }

    #[test]
    fn a_restart_past_the_end_is_refused() {
        assert_eq!(
            encode_binary_message("Resume Test", b"data", 5, DEFAULT_BLOCK_SIZE),
            Err(TransferError::RestartPastEnd { offset: 5, len: 4 })
        );
        assert_eq!(
            encode_binary_message("Resume Test", b"data", 4, DEFAULT_BLOCK_SIZE).unwrap().len(),
            2 + 19 + 2,
            "a restart at the end sends the header and the end marker only"
        );
    }

    #[test]
    fn large_offset() {
        // 6-digit ASCII offset can hold up to 999999
        let offset = 70_000usize;
        let body = vec![b'x'; 70_003];
        let encoded =
            encode_binary_message("Large Offset", &body, offset, DEFAULT_BLOCK_SIZE).unwrap();
        let (_, dec_body, dec_offset) = decode_binary_message(&encoded).unwrap();
        assert_eq!((dec_body.as_slice(), dec_offset), (&b"xxx"[..], offset));
    }

    #[test]
    fn empty_body() {
        let title = "Empty";
        let body: &[u8] = b"";
        let encoded = encode_binary_message(title, body, 0, DEFAULT_BLOCK_SIZE).unwrap();
        let (dec_title, dec_body, _) = decode_binary_message(&encoded).unwrap();
        assert_eq!(dec_title, title);
        assert!(dec_body.is_empty());
    }

    #[test]
    fn checksum_correctness() {
        assert_eq!(transfer_checksum(b""), 0);
        assert_eq!(transfer_checksum(&[1, 2, 3, 4]), 10);
        assert_eq!(transfer_checksum(&[0xFF, 0x01]), 0x00);
        assert_eq!(transfer_checksum(&[0x80, 0x80]), 0x00);
    }

    #[test]
    fn checksum_mismatch_detected() {
        let title = "Bad Checksum";
        let body = b"hello";
        let mut encoded = encode_binary_message(title, body, 0, DEFAULT_BLOCK_SIZE).unwrap();

        // The last byte is the checksum byte (after 0x04 marker).
        let cksum_pos = encoded.len() - 1;
        encoded[cksum_pos] ^= 0xFF; // Corrupt the checksum.

        let err = decode_binary_message(&encoded).unwrap_err();
        match err {
            TransferError::ChecksumMismatch { .. } => {}
            other => panic!("expected ChecksumMismatch, got {:?}", other),
        }
    }

    #[test]
    fn title_too_long() {
        let long_title = "A".repeat(248);
        let err = encode_binary_message(&long_title, b"x", 0, DEFAULT_BLOCK_SIZE).unwrap_err();
        assert_eq!(err, TransferError::TitleTooLong);
    }

    #[test]
    fn a_frame_cut_at_a_block_boundary_is_truncated_not_complete() {
        let body = vec![0x42; 300];
        let encoded = encode_binary_message("Cut", &body, 0, 256).unwrap();
        let first_block_end = 2 + 3 + 1 + 7 + 2 + 256;
        assert_eq!(
            decode_binary_message(&encoded[..first_block_end]),
            Err(TransferError::TruncatedFrame)
        );
        assert_eq!(
            decode_binary_message(&encoded[..encoded.len() - 2]),
            Err(TransferError::TruncatedFrame)
        );
    }

    #[test]
    fn the_longest_title_round_trips() {
        let title = "A".repeat(247);
        let encoded = encode_binary_message(&title, b"x", 0, DEFAULT_BLOCK_SIZE).unwrap();
        assert_eq!(encoded[1], 255);
        let (decoded, body, _) = decode_binary_message(&encoded).unwrap();
        assert_eq!(decoded, title);
        assert_eq!(body, b"x");
    }

    #[test]
    fn invalid_marker() {
        let err = decode_binary_message(&[0xFF]).unwrap_err();
        assert_eq!(err, TransferError::InvalidMarker(0xFF));
    }

    #[test]
    fn truncated_header() {
        // Just the header marker and a header length, but not enough bytes.
        let err = decode_binary_message(&[MARKER_HEADER, 15]).unwrap_err();
        assert_eq!(err, TransferError::TruncatedFrame);
    }

    #[test]
    fn truncated_data_block() {
        // Build a valid header, then a data block that claims 100 bytes but has fewer.
        let title = "Trunc";
        let mut frame = Vec::new();
        frame.push(MARKER_HEADER);
        let header_len = title.len() + 8;
        frame.push(header_len as u8);
        frame.extend_from_slice(title.as_bytes());
        frame.push(0x00); // title NUL
        frame.extend_from_slice(b"000000"); // 6-digit offset
        frame.push(0x00); // offset NUL
        // Data block claiming 100 bytes.
        frame.push(MARKER_DATA);
        frame.push(100);
        // Only 2 bytes of data (not 100).
        frame.push(0xAA);
        frame.push(0xBB);

        let err = decode_binary_message(&frame).unwrap_err();
        assert_eq!(err, TransferError::TruncatedFrame);
    }

    #[test]
    fn block_size_boundary() {
        // Body exactly equal to block size produces one data block.
        let body = vec![0x42; 250];
        let encoded = encode_binary_message("Exact", &body, 0, 250).unwrap();
        let (_, dec_body, _) = decode_binary_message(&encoded).unwrap();
        assert_eq!(dec_body, body);

        // Body = block_size + 1 produces two data blocks.
        let body2 = vec![0x42; 251];
        let encoded2 = encode_binary_message("Plus1", &body2, 0, 250).unwrap();
        let (_, dec_body2, _) = decode_binary_message(&encoded2).unwrap();
        assert_eq!(dec_body2, body2);
    }

    #[test]
    fn block_size_256_uses_zero_length_byte() {
        // 256-byte blocks should use length byte 0 (C convention)
        let body = vec![0x42; 256];
        let encoded = encode_binary_message("Full", &body, 0, 256).unwrap();

        // Find the data block: after header, we should see [0x02] [0x00] [256 data bytes]
        let header_len = "Full".len() + 8;
        let data_block_start = 2 + header_len; // MARKER_HEADER + header_len_byte + header payload
        assert_eq!(encoded[data_block_start], MARKER_DATA);
        assert_eq!(encoded[data_block_start + 1], 0x00); // 0 means 256

        let (_, dec_body, _) = decode_binary_message(&encoded).unwrap();
        assert_eq!(dec_body, body);
    }

    #[test]
    fn block_size_512_body_two_256_blocks() {
        // 512 bytes with block_size=256 should produce two full blocks with length byte 0
        let body = vec![0xAB; 512];
        let encoded = encode_binary_message("TwoFull", &body, 0, 256).unwrap();
        let (_, dec_body, _) = decode_binary_message(&encoded).unwrap();
        assert_eq!(dec_body, body);
    }

    #[test]
    fn empty_data_returns_error() {
        let err = decode_binary_message(&[]).unwrap_err();
        assert_eq!(err, TransferError::TruncatedFrame);
    }

    #[test]
    fn header_wire_format_matches_c() {
        // Verify the exact wire format of the header:
        // [0x01] [strlen(title)+8] [title..NUL] ["%06d" offset..NUL]
        let title = "Hello";
        let body = vec![b'x'; 123];
        let encoded = encode_binary_message(title, &body, 123, DEFAULT_BLOCK_SIZE).unwrap();

        assert_eq!(encoded[0], 0x01); // MARKER_HEADER
        assert_eq!(encoded[1], 5 + 8); // title_len(5) + 8
        assert_eq!(&encoded[2..7], b"Hello"); // title bytes
        assert_eq!(encoded[7], 0x00); // title NUL
        assert_eq!(&encoded[8..14], b"000123"); // "%06d" format
        assert_eq!(encoded[14], 0x00); // offset NUL
    }

    #[test]
    fn session_wide_checksum_matches_c() {
        // Verify the checksum is session-wide (negation of sum of all data bytes)
        // and that sum + checksum == 0
        let body = vec![1, 2, 3, 4, 5]; // sum = 15
        let encoded = encode_binary_message("Ck", &body, 0, 256).unwrap();

        let cksum_byte = *encoded.last().unwrap();
        let data_sum: u8 = body.iter().fold(0u8, |a, &b| a.wrapping_add(b));
        assert_eq!(data_sum.wrapping_add(cksum_byte), 0);
    }

    #[test]
    fn session_checksum_spans_multiple_blocks() {
        // Checksum must cover ALL data bytes across ALL blocks
        let body: Vec<u8> = (0..500).map(|i| (i % 256) as u8).collect();
        let encoded = encode_binary_message("Multi", &body, 0, 100).unwrap();

        let cksum_byte = *encoded.last().unwrap();
        let data_sum: u8 = body.iter().fold(0u8, |a, &b| a.wrapping_add(b));
        assert_eq!(data_sum.wrapping_add(cksum_byte), 0);

        // And it should decode successfully
        let (_, dec_body, _) = decode_binary_message(&encoded).unwrap();
        assert_eq!(dec_body, body);
    }

    // --- Counted decode tests ---

    #[test]
    fn counted_decode_returns_consumed_bytes() {
        let title = "Title";
        let body = b"payload data";
        let encoded = encode_binary_message(title, body, 0, DEFAULT_BLOCK_SIZE).unwrap();
        let total_len = encoded.len();

        let (dec_title, dec_body, dec_offset, consumed) =
            decode_binary_message_counted(&encoded).unwrap();
        assert_eq!(dec_title, title);
        assert_eq!(dec_body, body);
        assert_eq!(dec_offset, 0);
        assert_eq!(consumed, total_len);
    }

    #[test]
    fn counted_decode_concatenated_messages() {
        let body1 = b"first message";
        let body2 = b"second message";
        let enc1 = encode_binary_message("Msg1", body1, 0, 256).unwrap();
        let enc2 = encode_binary_message("Msg2", body2, 0, 256).unwrap();

        let mut combined = enc1.clone();
        combined.extend_from_slice(&enc2);

        // Decode first message — consumed should equal enc1.len().
        let (t1, b1, _, consumed1) = decode_binary_message_counted(&combined).unwrap();
        assert_eq!(t1, "Msg1");
        assert_eq!(b1, body1);
        assert_eq!(consumed1, enc1.len());

        // Decode second message from the remainder.
        let (t2, b2, _, consumed2) = decode_binary_message_counted(&combined[consumed1..]).unwrap();
        assert_eq!(t2, "Msg2");
        assert_eq!(b2, body2);
        assert_eq!(consumed2, enc2.len());
    }
}

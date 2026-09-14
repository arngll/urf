// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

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
    /// An unrecognised marker byte was encountered.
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
    /// LZMA compression or decompression failed.
    CompressionError(String),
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
            TransferError::TitleTooLong => write!(f, "title exceeds 255 bytes"),
            TransferError::CompressionError(msg) => write!(f, "compression error: {msg}"),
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
    for chunk in body.chunks(block_size) {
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

    // The header payload contains: title (NUL-terminated) + offset (7 bytes: 6 ASCII digits + NUL)
    let header_payload = &data[pos..pos + header_len];

    // Find the NUL terminator for the title
    let title_end =
        header_payload.iter().position(|&b| b == 0).ok_or(TransferError::TruncatedFrame)?;
    let title = String::from_utf8_lossy(&header_payload[..title_end]).into_owned();

    // After the title NUL, the next 7 bytes are the ASCII offset (6 digits + NUL)
    let offset_start = title_end + 1;
    if offset_start + 7 > header_payload.len() {
        return Err(TransferError::TruncatedFrame);
    }
    // Parse the ASCII offset (up to the NUL terminator)
    let offset_bytes = &header_payload[offset_start..offset_start + 6];
    let offset_str = std::str::from_utf8(offset_bytes).unwrap_or("0");
    let offset: usize = offset_str.trim().parse().unwrap_or(0);

    pos += header_len;

    // --- Data blocks ---
    let mut body = Vec::new();
    let mut session_checksum: u8 = 0;

    while pos < data.len() {
        match data[pos] {
            MARKER_DATA => {
                pos += 1;
                if pos >= data.len() {
                    return Err(TransferError::TruncatedFrame);
                }
                // Length byte: 0 means 256
                let len = if data[pos] == 0 { 256usize } else { data[pos] as usize };
                pos += 1;

                if pos + len > data.len() {
                    return Err(TransferError::TruncatedFrame);
                }
                let block_data = &data[pos..pos + len];
                pos += len;

                // Accumulate session-wide checksum
                for &b in block_data {
                    session_checksum = session_checksum.wrapping_add(b);
                }

                body.extend_from_slice(block_data);
            }
            MARKER_END => {
                pos += 1;
                // Read the checksum byte
                if pos >= data.len() {
                    return Err(TransferError::TruncatedFrame);
                }
                let cksum_byte = data[pos];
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

    while pos < data.len() {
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

/// Encode a message with LZMA compression into FBB binary transfer frames.
///
/// Compresses the data with LZMA, then wraps in the standard 0x01/0x02/0x04
/// binary framing. Used for B2 (FC) proposals.
///
/// Returns the compressed+framed bytes and the compressed size (before framing).
pub fn encode_compressed_message(
    title: &str,
    data: &[u8],
    offset: usize,
    block_size: usize,
) -> Result<(Vec<u8>, usize), TransferError> {
    let compressed =
        super::compress::lzma_compress(data).map_err(TransferError::CompressionError)?;
    let compressed_size = compressed.len();
    let framed = encode_binary_message(title, &compressed, offset, block_size)?;
    Ok((framed, compressed_size))
}

/// Decode a LZMA-compressed FBB binary message.
///
/// Decodes the binary framing (0x01/0x02/0x04), then LZMA-decompresses the
/// body. Used for B2 (FC) proposals.
///
/// Returns `(title, decompressed_body, resume_offset)`.
pub fn decode_compressed_message(
    data: &[u8],
    max_decompressed_size: usize,
) -> Result<(String, Vec<u8>, usize), TransferError> {
    let (title, compressed_body, offset) = decode_binary_message(data)?;
    let decompressed = super::compress::lzma_decompress(&compressed_body, max_decompressed_size)
        .map_err(TransferError::CompressionError)?;
    Ok((title, decompressed, offset))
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
    fn offset_preservation() {
        let title = "Resume Test";
        let body = b"data";
        let encoded = encode_binary_message(title, body, 42, DEFAULT_BLOCK_SIZE).unwrap();
        let (_, _, offset) = decode_binary_message(&encoded).unwrap();
        assert_eq!(offset, 42);
    }

    #[test]
    fn large_offset() {
        let title = "Large Offset";
        let body = b"x";
        // 6-digit ASCII offset can hold up to 999999
        let offset = 70_000usize;
        let encoded = encode_binary_message(title, body, offset, DEFAULT_BLOCK_SIZE).unwrap();
        let (_, _, dec_offset) = decode_binary_message(&encoded).unwrap();
        assert_eq!(dec_offset, offset);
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
        let body = b"";
        let encoded = encode_binary_message(title, body, 123, DEFAULT_BLOCK_SIZE).unwrap();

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

    // --- Compressed transfer tests ---

    #[test]
    fn compressed_roundtrip_small() {
        let data = b"Hello, World! This is a B2 test message.";
        let (framed, comp_size) =
            encode_compressed_message("B2Test", data, 0, DEFAULT_BLOCK_SIZE).unwrap();
        assert!(comp_size > 0);
        let (title, decompressed, offset) =
            decode_compressed_message(&framed, data.len() * 2).unwrap();
        assert_eq!(title, "B2Test");
        assert_eq!(decompressed, data);
        assert_eq!(offset, 0);
    }

    #[test]
    fn compressed_roundtrip_large() {
        let data: Vec<u8> = (0..5000).map(|i| (i % 256) as u8).collect();
        let (framed, _) = encode_compressed_message("Large", &data, 0, 250).unwrap();
        let (_, decompressed, _) = decode_compressed_message(&framed, 10000).unwrap();
        assert_eq!(decompressed, data);
    }

    #[test]
    fn compressed_preserves_offset() {
        let data = b"offset test";
        let (framed, _) = encode_compressed_message("Off", data, 999, DEFAULT_BLOCK_SIZE).unwrap();
        let (_, _, offset) = decode_compressed_message(&framed, 1024).unwrap();
        assert_eq!(offset, 999);
    }

    #[test]
    fn compressed_empty_body() {
        let data = b"";
        let (framed, comp_size) =
            encode_compressed_message("Empty", data, 0, DEFAULT_BLOCK_SIZE).unwrap();
        assert!(comp_size > 0); // LZMA header even for empty
        let (_, decompressed, _) = decode_compressed_message(&framed, 1024).unwrap();
        assert!(decompressed.is_empty());
    }

    #[test]
    fn compressed_bad_data_returns_error() {
        // Construct a valid binary frame with invalid LZMA data inside
        let bad_lzma = vec![0xFF, 0xFE, 0xFD, 0xFC, 0xFB];
        let framed = encode_binary_message("Bad", &bad_lzma, 0, DEFAULT_BLOCK_SIZE).unwrap();
        let result = decode_compressed_message(&framed, 1024);
        assert!(result.is_err());
        match result.unwrap_err() {
            TransferError::CompressionError(_) => {}
            other => panic!("expected CompressionError, got {:?}", other),
        }
    }

    #[test]
    fn compressed_text_actually_compresses() {
        let text = "The quick brown fox jumps over the lazy dog. ".repeat(50);
        let (_, comp_size) =
            encode_compressed_message("Text", text.as_bytes(), 0, DEFAULT_BLOCK_SIZE).unwrap();
        assert!(comp_size < text.len());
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

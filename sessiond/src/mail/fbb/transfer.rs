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
    /// The title exceeds `MAX_TITLE_LEN` bytes.
    #[error("title exceeds {MAX_TITLE_LEN} bytes")]
    TitleTooLong,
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
pub(crate) struct Body {
    pub title: String,
    pub body: Vec<u8>,
    pub restart: usize,
}

/// Encode a message into FBB binary transfer frames.
///
/// Produces the full byte sequence: a `0x01` header frame, one or more `0x02`
/// data blocks (each up to 256 bytes of payload), a `0x04`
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
pub fn encode(title: &str, body: &[u8], offset: usize) -> Result<Vec<u8>, TransferError> {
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
    for chunk in rest.chunks(BLOCK) {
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
/// Returns the message and how many bytes of `data` were processed, which
/// is needed when multiple messages are concatenated in a single buffer.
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
pub(crate) fn decode(data: &[u8]) -> Result<(Body, usize), TransferError> {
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
    let restart: usize = offset_str.trim().parse().unwrap_or(0);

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
                    return Err(TransferError::ChecksumMismatch { sum: session_checksum });
                }
                break;
            }
            other => {
                return Err(TransferError::InvalidMarker(other));
            }
        }
    }

    Ok((Body { title, body, restart }, pos))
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
        let encoded = encode("Test Message", b"Hello, world!", 0).unwrap();
        assert_eq!(
            decoded(&encoded),
            Body { title: "Test Message".into(), body: b"Hello, world!".to_vec(), restart: 0 }
        );
    }

    #[test]
    fn roundtrip_multi_block() {
        let body: Vec<u8> = (0..1000).map(|i| (i % 256) as u8).collect();
        let encoded = encode("Big Message", &body, 0).unwrap();
        assert_eq!(decoded(&encoded), Body { title: "Big Message".into(), body, restart: 0 });
    }

    #[test]
    fn a_restart_sends_the_body_from_the_offset_and_says_so() {
        // LinBPQ skips RestartFrom bytes of the compressed body and the
        // receiver appends from there (FBBRoutines.c:1446-1463); sending
        // the whole body after that header corrupted the message.
        let encoded = encode("Resume Test", b"data", 2).unwrap();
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
        assert_eq!(
            decoded(&encoded),
            Body { title: "Resume Test".into(), body: b"ta".to_vec(), restart: 2 }
        );
    }

    #[test]
    fn a_restart_past_the_end_is_refused() {
        assert_eq!(
            encode("Resume Test", b"data", 5),
            Err(TransferError::RestartPastEnd { offset: 5, len: 4 })
        );
        assert_eq!(
            encode("Resume Test", b"data", 4).unwrap().len(),
            2 + 19 + 2,
            "a restart at the end sends the header and the end marker only"
        );
    }

    #[test]
    fn large_offset() {
        // 6-digit ASCII offset can hold up to 999999
        let offset = 70_000usize;
        let body = vec![b'x'; 70_003];
        let encoded = encode("Large Offset", &body, offset).unwrap();
        assert_eq!(
            decoded(&encoded),
            Body { title: "Large Offset".into(), body: b"xxx".to_vec(), restart: offset }
        );
    }

    #[test]
    fn empty_body() {
        let encoded = encode("Empty", b"", 0).unwrap();
        assert_eq!(decoded(&encoded), Body { title: "Empty".into(), body: vec![], restart: 0 });
    }

    #[test]
    fn checksum_mismatch_detected() {
        let mut encoded = encode("Bad Checksum", b"hello", 0).unwrap();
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
        assert_eq!(encode(&long_title, b"x", 0), Err(TransferError::TitleTooLong));
        assert_eq!(TransferError::TitleTooLong.to_string(), "title exceeds 247 bytes");
    }

    #[test]
    fn a_frame_cut_at_a_block_boundary_is_truncated_not_complete() {
        let body = vec![0x42; 300];
        let encoded = encode("Cut", &body, 0).unwrap();
        let first_block_end = 2 + 3 + 1 + 7 + 2 + 256;
        assert_eq!(decode(&encoded[..first_block_end]), Err(TransferError::TruncatedFrame));
        assert_eq!(decode(&encoded[..encoded.len() - 2]), Err(TransferError::TruncatedFrame));
    }

    #[test]
    fn the_longest_title_round_trips() {
        let title = "A".repeat(247);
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
        let encoded = encode("Full", &body, 0).unwrap();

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
        let encoded = encode("TwoFull", &body, 0).unwrap();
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
        let encoded = encode("Hello", &body, 123).unwrap();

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
        let encoded = encode("Multi", &body, 0).unwrap();

        let cksum_byte = *encoded.last().unwrap();
        let data_sum: u8 = body.iter().fold(0u8, |a, &b| a.wrapping_add(b));
        assert_eq!(data_sum.wrapping_add(cksum_byte), 0);
        assert_eq!(decoded(&encoded).body, body);
    }

    #[test]
    fn concatenated_messages_decode_one_at_a_time() {
        let enc1 = encode("Msg1", b"first message", 0).unwrap();
        let enc2 = encode("Msg2", b"second message", 0).unwrap();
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

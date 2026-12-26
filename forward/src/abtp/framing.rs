// SPDX-License-Identifier: ISC

//! COBS framing and stream reassembly.
//!
//! Wraps the [`cobs`] crate to provide frame-level encode/decode for ABTP.
//! Each frame is COBS-encoded and terminated by a `0x00` delimiter byte.
//!
//! [`frames`] extracts complete COBS-decoded frames from a streaming
//! `BytesMut` buffer.

use super::frame;
use urf::kiss::Delimited;

/// COBS-encode a payload and append the `0x00` delimiter.
///
/// Returns the framed bytes ready for transmission.
///
/// # Examples
///
/// ```
/// use urf_forward::abtp::framing;
///
/// let payload = b"hello";
/// let framed = framing::encode(payload);
/// assert!(*framed.last().unwrap() == 0x00);
///
/// let decoded = cobs::decode_vec(&framed[..framed.len() - 1]).unwrap();
/// assert_eq!(decoded, payload);
/// ```
pub fn encode(payload: &[u8]) -> Vec<u8> {
    let mut framed = cobs::encode_vec(payload);
    framed.push(COBS_DELIM);
    framed
}

/// COBS frame delimiter.
const COBS_DELIM: u8 = 0x00;

/// The frames of a COBS stream, each decoded and ended by `0x00`.
///
/// ```
/// use urf_forward::abtp::framing;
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
pub fn frames() -> Delimited<cobs::DecodeError> {
    Delimited::new(COBS_DELIM, cobs::max_encoding_length(frame::LONGEST), cobs::decode_vec)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    mod properties;

    use super::*;

    #[test]
    fn encode_decode_roundtrip() {
        let payloads: &[&[u8]] =
            &[b"a", b"hello world", &[0x00], &[0x00, 0x01, 0x00], &[0xFF; 300]];
        for payload in payloads {
            let framed = encode(payload);
            assert_eq!(*framed.last().unwrap(), 0x00);
            let decoded = cobs::decode_vec(&framed[..framed.len() - 1]).unwrap();
            assert_eq!(&decoded, payload, "roundtrip failed for {payload:?}");
        }
    }

    #[test]
    fn a_zero_byte_and_a_short_block_are_malformed_frames() {
        use tokio_util::codec::Decoder;
        let mut data = bytes::BytesMut::from(&[0xFF, 0x00][..]);
        data.extend_from_slice(&encode(b"valid"));
        assert_eq!(frames().decode(&mut data).unwrap(), Some(b"valid".to_vec()));
        assert!(cobs::decode_vec(&[0x00]).is_err());
    }

    #[test]
    fn a_stream_with_no_delimiter_is_an_error_past_the_longest_frame() {
        use tokio_util::codec::Decoder;
        let longest = vec![0xFF; 65_561];
        let mut data = bytes::BytesMut::from(&encode(&longest)[..]);
        assert_eq!(data.len(), 65_821);
        assert_eq!(frames().decode(&mut data).unwrap(), Some(longest));

        let mut data = bytes::BytesMut::from(&[0xFF; 65_821][..]);
        let refused = frames().decode(&mut data).unwrap_err();
        assert_eq!(refused.to_string(), "a frame is longer than 65820 octets");
    }
}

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

use crate::circuit::Delimited;
use crate::circuit::FEND;

/// The frames of a SLIP stream, each decoded and bookended by `FEND`.
///
/// ```
/// use urf::mail::didadit::framing;
/// use bytes::BytesMut;
/// use tokio_util::codec::Decoder;
///
/// let framed = urf::circuit::fended(b"test data");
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
pub fn frames() -> Delimited<std::convert::Infallible> {
    Delimited::new(FEND, |raw| Ok(crate::circuit::unescaped(raw)))
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::circuit::fended;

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
        let framed = fended(b"hello");
        let mut buf = bytes::BytesMut::new();
        let frames = feed(&mut buf, &framed);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0], b"hello");
    }

    #[test]
    fn deframer_split_across_feeds() {
        let framed = fended(b"split test");
        let mid = framed.len() / 2;

        let mut buf = bytes::BytesMut::new();
        assert!(feed(&mut buf, &framed[..mid]).is_empty());
        let frames = feed(&mut buf, &framed[mid..]);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0], b"split test");
    }

    #[test]
    fn deframer_multiple_frames() {
        let mut data = fended(b"frame1");
        data.extend_from_slice(&fended(b"frame2"));
        data.extend_from_slice(&fended(b"frame3"));

        let mut buf = bytes::BytesMut::new();
        let frames = feed(&mut buf, &data);
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[0], b"frame1");
        assert_eq!(frames[1], b"frame2");
        assert_eq!(frames[2], b"frame3");
    }

    #[test]
    fn deframer_byte_at_a_time() {
        let framed = fended(b"byte by byte");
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
        let mut data = vec![0xDB, FEND]; // Truncated escape → discard.
        data.extend_from_slice(&fended(b"valid"));
        let mut buf = bytes::BytesMut::new();
        let frames = feed(&mut buf, &data);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0], b"valid");
    }

    #[test]
    fn deframer_clear_discards_partial() {
        let framed = fended(b"partial");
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

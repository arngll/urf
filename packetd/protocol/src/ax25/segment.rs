//! AX.25 segmenter/reassembler (Section 6.6, PID 0x08).
//!
//! Splits payloads larger than N1 (max_info_len) into multiple I-frames
//! with a 2-byte segment header, and reassembles them at the receiver.
//! Pure data transformation — the state machine is segmentation-unaware.
//!
//! Design: [architecture](../../../docs/design/ax25-netrom-architecture.md)

use bytes::Bytes;

use bitfield_struct::bitfield;
use winnow::binary;
use winnow::error::EmptyError;
use winnow::prelude::*;

use super::frame::Pid;
use crate::wire::Input;

/// Segment header overhead: 1 byte control + 1 byte original PID (first segment)
/// or 1 byte control (continuation segments).
const FIRST_SEGMENT_OVERHEAD: usize = 2; // control byte + original PID
const CONTINUATION_OVERHEAD: usize = 1; // control byte only

/// Maximum segments per data unit (7-bit field).
const MAX_SEGMENTS: usize = 128; // 0..127 remaining

/// A segment's control octet: the segments remaining after this one
/// in bits 0-6, and F, whether this is the first, in bit 7.
#[bitfield(u8)]
#[derive(PartialEq, Eq)]
struct SegmentControl {
    #[bits(7)]
    remaining: u8,
    first: bool,
}

/// Segmentation error.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// Segment header is missing or truncated.
    #[error("segment header truncated")]
    HeaderTruncated,
    /// First segment flag expected but not set.
    #[error("expected first segment (F=1)")]
    ExpectedFirstSegment,
    /// Continuation received without a preceding first segment.
    #[error("continuation segment without active reassembly")]
    NoActiveReassembly,
    /// Segment count mismatch (received more segments than expected).
    #[error("segment count mismatch")]
    CountMismatch,
    /// A data unit whose own PID is the segment PID, which the
    /// receiver would take for a segment.
    #[error("a data unit cannot have the segment PID")]
    FragmentPid,
    /// Data unit too large to segment (would exceed 127 segments).
    #[error("data unit too large to segment")]
    TooLarge,
}

/// Result of feeding a frame to the reassembler.
#[derive(Debug, PartialEq, Eq)]
pub enum ReassembleResult {
    /// Non-segmented frame — pass through with original PID and data.
    Data(Pid, Bytes),
    /// Reassembly complete — deliver with the original PID.
    Reassembled(Pid, Bytes),
    /// Intermediate segment accumulated — no data to deliver yet.
    Accumulating,
    /// Protocol error.
    Error(Error),
}

/// Segmentation/reassembly session for a single AX.25 data link.
///
/// Sits between the upper protocol and the state machine, alongside
/// `CompressSession`.
#[derive(Debug, Clone, Default)]
pub struct SegmentSession {
    /// The reassembly in progress, while one is.
    reassembly: Option<Reassembly>,
}

/// A segmented data unit being put back together.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Reassembly {
    /// The PID the first segment said the whole has.
    pid: Pid,
    /// What has arrived so far.
    buf: Vec<u8>,
}

impl SegmentSession {
    /// Create a new session.
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether a reassembly is in progress.
    pub fn is_accumulating(&self) -> bool {
        self.reassembly.is_some()
    }

    /// Clear reassembly state.  Call on disconnect or link reset.
    pub fn reset(&mut self) {
        self.reassembly = None;
    }

    /// TX: segment outbound data if it exceeds `max_info_len`.
    ///
    /// Returns one or more `(Pid, Bytes)` pairs.  If the data fits in
    /// a single frame, returns it unchanged.  Otherwise, splits into
    /// segments with PID 0x08 and the 2-byte segment header.
    /// A unit whose own PID is the segment PID is refused: the
    /// receiver would take it for a segment.
    pub fn segment_outbound(
        &self,
        pid: Pid,
        data: &[u8],
        max_info_len: u16,
    ) -> Result<Vec<(Pid, Bytes)>, Error> {
        if pid == Pid::SegmentationFragment {
            return Err(Error::FragmentPid);
        }
        Self::cut(pid, data, max_info_len)
    }

    /// The unit as it goes out: whole when it fits, in segments when
    /// it does not.
    fn cut(pid: Pid, data: &[u8], max_info_len: u16) -> Result<Vec<(Pid, Bytes)>, Error> {
        let max = max_info_len as usize;
        if data.len() <= max {
            return Ok(vec![(pid, Bytes::copy_from_slice(data))]);
        }

        // First segment payload capacity: max - control byte - original PID byte.
        let first_capacity = max.saturating_sub(FIRST_SEGMENT_OVERHEAD);
        // Continuation payload capacity: max - control byte.
        let cont_capacity = max.saturating_sub(CONTINUATION_OVERHEAD);

        if first_capacity == 0 || cont_capacity == 0 {
            return Err(Error::TooLarge);
        }

        // Calculate segment count.
        let remaining_after_first = data.len().saturating_sub(first_capacity);
        let cont_count = remaining_after_first.div_ceil(cont_capacity);
        let total_segments = 1 + cont_count;

        if total_segments > MAX_SEGMENTS {
            return Err(Error::TooLarge);
        }

        let mut segments = Vec::with_capacity(total_segments);
        let segments_remaining =
            u8::try_from(total_segments - 1).expect("segments fit the count byte");

        // First segment: F=1, segments_remaining, original PID, data chunk.
        let first_data = &data[..first_capacity.min(data.len())];
        let mut first_info = Vec::with_capacity(FIRST_SEGMENT_OVERHEAD + first_data.len());
        first_info.push(
            SegmentControl::new()
                .with_first(true)
                .with_remaining(segments_remaining)
                .into_bits(),
        );
        first_info.push(pid.to_byte());
        first_info.extend_from_slice(first_data);
        segments.push((Pid::SegmentationFragment, Bytes::from(first_info)));

        // Continuation segments.
        let mut offset = first_capacity.min(data.len());
        for i in 0..cont_count {
            let end = (offset + cont_capacity).min(data.len());
            let chunk = &data[offset..end];
            let remaining = u8::try_from(cont_count - 1 - i).expect("segments fit the count byte");
            let mut info = Vec::with_capacity(CONTINUATION_OVERHEAD + chunk.len());
            info.push(SegmentControl::new().with_remaining(remaining).into_bits());
            info.extend_from_slice(chunk);
            segments.push((Pid::SegmentationFragment, Bytes::from(info)));
            offset = end;
        }

        Ok(segments)
    }

    /// RX: process a frame from `take_rx_data`.
    ///
    /// Non-0x08 PID frames pass through.  Segmented frames (PID 0x08)
    /// are accumulated until the final segment completes reassembly.
    pub fn reassemble_inbound(&mut self, pid: Pid, data: Bytes) -> ReassembleResult {
        if pid != Pid::SegmentationFragment {
            if self.is_accumulating() {
                // Non-segment frame while reassembling — protocol error.
                self.reset();
                return ReassembleResult::Error(Error::CountMismatch);
            }
            return ReassembleResult::Data(pid, data);
        }

        // PID 0x08: the segment header, then the segment's bytes.
        let mut input = Input::new(&data);
        let Ok(control) = binary::u8::<_, EmptyError>
            .map(SegmentControl::from_bits)
            .parse_next(&mut input)
        else {
            self.reset();
            return ReassembleResult::Error(Error::HeaderTruncated);
        };
        let first = control.first();
        let remaining = control.remaining();

        if first {
            // First segment: byte 1 is original PID, rest is data.
            let Ok(pid) = binary::u8::<_, EmptyError>
                .map(Pid::from_byte)
                .parse_next(&mut input)
            else {
                self.reset();
                return ReassembleResult::Error(Error::HeaderTruncated);
            };
            // Start fresh reassembly (discard any stale state).
            let reassembly = Reassembly {
                pid,
                buf: input.to_vec(),
            };
            if remaining == 0 {
                // Single-segment "segmented" frame (unusual but valid).
                return ReassembleResult::Reassembled(reassembly.pid, Bytes::from(reassembly.buf));
            }
            self.reassembly = Some(reassembly);
            ReassembleResult::Accumulating
        } else {
            // Continuation segment.
            let Some(mut reassembly) = self.reassembly.take() else {
                return ReassembleResult::Error(Error::NoActiveReassembly);
            };
            reassembly.buf.extend_from_slice(&input);
            if remaining == 0 {
                // Final segment.
                ReassembleResult::Reassembled(reassembly.pid, Bytes::from(reassembly.buf))
            } else {
                self.reassembly = Some(reassembly);
                ReassembleResult::Accumulating
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passthrough_when_data_fits() {
        let ss = SegmentSession::new();
        let data = b"hello";
        let result = ss.segment_outbound(Pid::NoLayer3, data, 256).unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].0, Pid::NoLayer3);
        assert_eq!(&result[0].1[..], b"hello");
    }

    #[test]
    fn segment_splits_large_payload() {
        let ss = SegmentSession::new();
        // max_info_len = 10, data = 20 bytes.
        // First segment: 10 - 2 (header) = 8 bytes of data.
        // Continuations: 10 - 1 (header) = 9 bytes each.
        // Remaining after first: 12, needs 2 continuations (9 + 3).
        // Total: 3 segments.
        let data = b"01234567890123456789";
        let segments = ss.segment_outbound(Pid::NoLayer3, data, 10).unwrap();
        assert_eq!(segments.len(), 3);

        // All segments have PID 0x08.
        for (pid, _) in &segments {
            assert_eq!(*pid, Pid::SegmentationFragment);
        }

        // First segment: F=1, remaining=2, original PID=0xF0.
        let first = &segments[0].1;
        assert_eq!(first[0] & 0x80, 0x80, "F=1");
        assert_eq!(first[0] & 0x7F, 2, "2 segments remaining");
        assert_eq!(first[1], Pid::NoLayer3.to_byte());
        assert_eq!(&first[2..], b"01234567");

        // Second: F=0, remaining=1.
        let second = &segments[1].1;
        assert_eq!(second[0] & 0x80, 0, "F=0");
        assert_eq!(second[0] & 0x7F, 1);
        assert_eq!(&second[1..], b"890123456");

        // Third: F=0, remaining=0.
        let third = &segments[2].1;
        assert_eq!(third[0] & 0x80, 0, "F=0");
        assert_eq!(third[0] & 0x7F, 0, "last segment");
        assert_eq!(&third[1..], b"789");
    }

    #[test]
    fn segment_reassemble_roundtrip() {
        let ss = SegmentSession::new();
        let original = b"The quick brown fox jumps over the lazy dog!!!!";
        let segments = ss.segment_outbound(Pid::NetRom, original, 12).unwrap();
        assert!(segments.len() > 1);

        let mut rs = SegmentSession::new();
        let mut result = None;
        for (pid, data) in segments {
            match rs.reassemble_inbound(pid, data) {
                ReassembleResult::Accumulating => {}
                ReassembleResult::Reassembled(pid, payload) => {
                    result = Some((pid, payload));
                }
                other => panic!("unexpected: {other:?}"),
            }
        }
        let (pid, payload) = result.expect("should have reassembled");
        assert_eq!(pid, Pid::NetRom);
        assert_eq!(&payload[..], original);
    }

    #[test]
    fn reassemble_passthrough_non_segment() {
        let mut ss = SegmentSession::new();
        match ss.reassemble_inbound(Pid::NoLayer3, Bytes::from_static(b"hello")) {
            ReassembleResult::Data(pid, data) => {
                assert_eq!(pid, Pid::NoLayer3);
                assert_eq!(&data[..], b"hello");
            }
            other => panic!("expected Data, got {other:?}"),
        }
    }

    #[test]
    fn reassemble_continuation_without_first_is_error() {
        let mut ss = SegmentSession::new();
        // F=0, remaining=1 — but no first segment received.
        let data = Bytes::from_static(&[0x01, b'x']);
        assert_eq!(
            ss.reassemble_inbound(Pid::SegmentationFragment, data),
            ReassembleResult::Error(Error::NoActiveReassembly),
        );
    }

    #[test]
    fn reassemble_truncated_header() {
        let mut ss = SegmentSession::new();
        assert_eq!(
            ss.reassemble_inbound(Pid::SegmentationFragment, Bytes::new()),
            ReassembleResult::Error(Error::HeaderTruncated),
        );
    }

    #[test]
    fn reassemble_first_segment_truncated_no_pid() {
        let mut ss = SegmentSession::new();
        // F=1 but only 1 byte (no original PID).
        assert_eq!(
            ss.reassemble_inbound(Pid::SegmentationFragment, Bytes::from_static(&[0x81])),
            ReassembleResult::Error(Error::HeaderTruncated),
        );
    }

    #[test]
    fn reset_clears_partial_reassembly() {
        let mut ss = SegmentSession::new();
        // First segment with remaining=1.
        let first = Bytes::from(vec![0x81, Pid::NoLayer3.to_byte(), b'A']);
        assert_eq!(
            ss.reassemble_inbound(Pid::SegmentationFragment, first),
            ReassembleResult::Accumulating,
        );
        assert!(ss.is_accumulating());

        ss.reset();
        assert!(!ss.is_accumulating());

        // Normal frame should work after reset.
        match ss.reassemble_inbound(Pid::NoLayer3, Bytes::from_static(b"ok")) {
            ReassembleResult::Data(pid, data) => {
                assert_eq!(pid, Pid::NoLayer3);
                assert_eq!(&data[..], b"ok");
            }
            other => panic!("expected Data after reset, got {other:?}"),
        }
    }

    #[test]
    fn non_segment_while_reassembling_is_error() {
        let mut ss = SegmentSession::new();
        // Start reassembly.
        let first = Bytes::from(vec![0x81, Pid::NoLayer3.to_byte(), b'A']);
        assert_eq!(
            ss.reassemble_inbound(Pid::SegmentationFragment, first),
            ReassembleResult::Accumulating,
        );

        // Non-segment frame interrupts — error.
        assert_eq!(
            ss.reassemble_inbound(Pid::NoLayer3, Bytes::from_static(b"oops")),
            ReassembleResult::Error(Error::CountMismatch),
        );
        assert!(!ss.is_accumulating());
    }

    #[test]
    fn boundary_data_exactly_n1() {
        let ss = SegmentSession::new();
        let data = vec![b'A'; 256];
        let result = ss.segment_outbound(Pid::NoLayer3, &data, 256).unwrap();
        assert_eq!(result.len(), 1, "exactly N1 should not segment");
        assert_eq!(result[0].0, Pid::NoLayer3);
    }

    #[test]
    fn boundary_data_n1_plus_one() {
        let ss = SegmentSession::new();
        let data = vec![b'A'; 257];
        let segments = ss.segment_outbound(Pid::NoLayer3, &data, 256).unwrap();
        assert_eq!(segments.len(), 2, "N1+1 should split into 2 segments");

        // Roundtrip.
        let mut rs = SegmentSession::new();
        let mut result = None;
        for (pid, seg_data) in segments {
            match rs.reassemble_inbound(pid, seg_data) {
                ReassembleResult::Reassembled(pid, payload) => result = Some((pid, payload)),
                ReassembleResult::Accumulating => {}
                other => panic!("unexpected: {other:?}"),
            }
        }
        let (pid, payload) = result.unwrap();
        assert_eq!(pid, Pid::NoLayer3);
        assert_eq!(&payload[..], &data[..]);
    }

    #[test]
    fn too_large_returns_error() {
        let ss = SegmentSession::new();
        // max_info_len = 3 → first capacity = 1, cont capacity = 2.
        // 128 * 2 + 1 = 257 bytes would need 129 segments > 128.
        let data = vec![b'X'; 257];
        assert_eq!(
            ss.segment_outbound(Pid::NoLayer3, &data, 3),
            Err(Error::TooLarge),
        );
    }

    #[test]
    fn preserves_original_pid() {
        let ss = SegmentSession::new();
        let data = vec![b'N'; 20];
        let segments = ss.segment_outbound(Pid::NetRom, &data, 10).unwrap();

        // First segment has the NetRom PID in byte 1.
        assert_eq!(segments[0].1[1], Pid::NetRom.to_byte());

        // Roundtrip preserves PID.
        let mut rs = SegmentSession::new();
        let mut final_pid = None;
        for (pid, seg_data) in segments {
            if let ReassembleResult::Reassembled(pid, _) = rs.reassemble_inbound(pid, seg_data) {
                final_pid = Some(pid);
            }
        }
        assert_eq!(final_pid, Some(Pid::NetRom));
    }
}

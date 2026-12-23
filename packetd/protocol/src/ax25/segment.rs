//! AX.25 segmenter/reassembler (Section 6.6, PID 0x08).
//!
//! Splits payloads larger than N1 (max_info_len) into multiple I-frames
//! with a 2-byte segment header, and reassembles them at the receiver.
//! Pure data transformation — the state machine is segmentation-unaware.
//!
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md)

use std::fmt;
use std::num::NonZeroU8;

use bytes::Bytes;

use bitfield_struct::bitfield;
use winnow::binary;
use winnow::error::EmptyError;
use winnow::prelude::*;

use urf::codec::wire::Input;
use urf_protocol::ax25::Pid;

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
    remaining: Remaining,
    first: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Remaining(u8);

impl Remaining {
    const fn from_bits(bits: u8) -> Self {
        Self(bits & 0x7f)
    }

    const fn into_bits(self) -> u8 {
        self.0
    }
}

impl fmt::Display for Remaining {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Outstanding(NonZeroU8);

impl Outstanding {
    fn after(remaining: Remaining) -> Option<Self> {
        NonZeroU8::new(remaining.0).map(Self)
    }

    fn next(self) -> Remaining {
        Remaining(self.0.get() - 1)
    }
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
    #[error("segment with {got} remaining where {expected} was due")]
    OutOfSequence { expected: Remaining, got: Remaining },
    /// A frame ended a unit being put together before its last
    /// segment: a frame that is not a segment, or another first
    /// segment (AX.25 2.2 C6.3.2, error Z).
    #[error("a unit cut off before its last segment")]
    CutOff,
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
    /// The unit being put together is lost, cut off by this frame;
    /// `then` is what the frame itself gives, if anything yet.
    Abandoned {
        /// Why the unit is lost.
        lost: Error,
        /// What the frame that cut it off gives.
        then: Option<(Pid, Bytes)>,
    },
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
    awaiting: Outstanding,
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

    pub fn pid_under_way(&self) -> Option<Pid> {
        self.reassembly.as_ref().map(|reassembly| reassembly.pid)
    }

    /// Clear reassembly state.  Call on disconnect or link reset.
    pub fn reset(&mut self) {
        self.reassembly = None;
    }

    pub fn largest_unit(max_info_len: u16) -> usize {
        let max = usize::from(max_info_len);
        let first = max.saturating_sub(FIRST_SEGMENT_OVERHEAD);
        let rest = max.saturating_sub(CONTINUATION_OVERHEAD) * (MAX_SEGMENTS - 1);
        if first == 0 { max } else { first + rest }
    }

    pub fn shortest_piece(len: usize) -> usize {
        const OVERHEAD: usize = FIRST_SEGMENT_OVERHEAD + CONTINUATION_OVERHEAD * (MAX_SEGMENTS - 1);
        (len + OVERHEAD).div_ceil(MAX_SEGMENTS).max(FIRST_SEGMENT_OVERHEAD + 1)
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
        let segments_remaining = Remaining::from_bits(
            u8::try_from(total_segments - 1).expect("segments fit the count byte"),
        );

        // First segment: F=1, segments_remaining, original PID, data chunk.
        let first_data = &data[..first_capacity.min(data.len())];
        let mut first_info = Vec::with_capacity(FIRST_SEGMENT_OVERHEAD + first_data.len());
        first_info.push(
            SegmentControl::new().with_first(true).with_remaining(segments_remaining).into_bits(),
        );
        first_info.push(u8::from(pid));
        first_info.extend_from_slice(first_data);
        segments.push((Pid::SegmentationFragment, Bytes::from(first_info)));

        // Continuation segments.
        let mut offset = first_capacity.min(data.len());
        for i in 0..cont_count {
            let end = (offset + cont_capacity).min(data.len());
            let chunk = &data[offset..end];
            let remaining = Remaining::from_bits(
                u8::try_from(cont_count - 1 - i).expect("segments fit the count byte"),
            );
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
    /// A frame that is not a segment, or a first segment, cuts off a
    /// reassembly in progress: that unit is lost, and the frame is
    /// then taken as it would have been (AX.25 2.2 C6.3.2).
    pub fn reassemble_inbound(&mut self, pid: Pid, data: Bytes) -> ReassembleResult {
        if pid != Pid::SegmentationFragment {
            let result = ReassembleResult::Data(pid, data);
            return match self.reassembly.take() {
                Some(_) => result.cutting_off(),
                None => result,
            };
        }

        // PID 0x08: the segment header, then the segment's bytes.
        let mut input = Input::new(&data);
        let Ok(control) =
            binary::u8::<_, EmptyError>.map(SegmentControl::from_bits).parse_next(&mut input)
        else {
            self.reset();
            return ReassembleResult::Error(Error::HeaderTruncated);
        };
        if control.first() {
            let cut_off = self.reassembly.take().is_some();
            let result = self.first(control.remaining(), &mut input);
            return if cut_off { result.cutting_off() } else { result };
        }
        self.continuation(control.remaining(), &input)
    }

    /// A first segment: byte 1 is the original PID, the rest is data.
    fn first(&mut self, remaining: Remaining, input: &mut Input<'_>) -> ReassembleResult {
        let Ok(pid) = binary::u8::<_, EmptyError>.map(Pid::from).parse_next(input) else {
            return ReassembleResult::Error(Error::HeaderTruncated);
        };
        let Some(awaiting) = Outstanding::after(remaining) else {
            // Single-segment "segmented" frame (unusual but valid).
            return ReassembleResult::Reassembled(pid, Bytes::copy_from_slice(input));
        };
        self.reassembly = Some(Reassembly { pid, buf: input.to_vec(), awaiting });
        ReassembleResult::Accumulating
    }

    /// A continuation segment of the reassembly in progress.
    fn continuation(&mut self, remaining: Remaining, input: &Input<'_>) -> ReassembleResult {
        let Some(reassembly) = self.reassembly.take() else {
            return ReassembleResult::Error(Error::NoActiveReassembly);
        };
        reassembly
            .continued(remaining, input)
            .map_or_else(ReassembleResult::Error, |progress| self.hold(progress))
    }

    fn hold(&mut self, progress: Progress) -> ReassembleResult {
        match progress {
            Progress::Whole(pid, data) => ReassembleResult::Reassembled(pid, data),
            Progress::Partial(reassembly) => {
                self.reassembly = Some(reassembly);
                ReassembleResult::Accumulating
            }
        }
    }
}

enum Progress {
    Whole(Pid, Bytes),
    Partial(Reassembly),
}

impl Reassembly {
    fn continued(mut self, remaining: Remaining, input: &[u8]) -> Result<Progress, Error> {
        let expected = self.awaiting.next();
        if remaining != expected {
            return Err(Error::OutOfSequence { expected, got: remaining });
        }
        self.buf.extend_from_slice(input);
        Ok(match Outstanding::after(remaining) {
            None => Progress::Whole(self.pid, Bytes::from(self.buf)),
            Some(awaiting) => Progress::Partial(Self { awaiting, ..self }),
        })
    }
}

impl ReassembleResult {
    /// What this frame gives, after it cut off a unit in progress.
    fn cutting_off(self) -> Self {
        let then = match self {
            Self::Data(pid, data) | Self::Reassembled(pid, data) => Some((pid, data)),
            Self::Accumulating => None,
            lost @ (Self::Error(_) | Self::Abandoned { .. }) => return lost,
        };
        Self::Abandoned { lost: Error::CutOff, then }
    }
}

#[cfg(test)]
mod tests;

//! Protocol logic for AX.25, ARNGLL, and NET/ROM.
//!
//! Design: [architecture](../../docs/design/ax25-netrom-architecture.md)

#![warn(
    missing_docs,
    clippy::return_self_not_must_use,
    clippy::cast_lossless,
    clippy::manual_let_else,
    clippy::map_unwrap_or,
    clippy::single_match_else,
    clippy::unused_self,
    clippy::unnecessary_wraps,
    clippy::struct_excessive_bools,
    clippy::needless_pass_by_value
)]

pub mod callsign;
pub use callsign::Callsign;

pub mod station;
pub mod timers;
pub(crate) mod wire;

pub mod arngll;
pub mod ax25;
pub mod netrom;
pub mod rose;
pub mod seq;
#[cfg(test)]
mod strategy;

pub mod fcs;
pub mod hamaddr;

// ---------------------------------------------------------------------------
// Frame classifier
// ---------------------------------------------------------------------------

/// A classified link-layer frame: either AX.25 or ARNGLL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkFrame {
    /// An AX.25 frame, parsed to its addresses.  The control field's
    /// width is the link's modulus, which only the link knows.
    Ax25(ax25::Addressed),
    /// An ARNGLL frame (header + payload).
    Arngll(arngll::FrameInfo, Vec<u8>),
}

/// Error returned when raw bytes cannot be classified as any supported protocol.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ClassifyError {
    /// Frame is too short for any protocol.
    #[error("frame too short to classify: {0} bytes")]
    TooShort(usize),
    /// Neither parser accepted the bytes.
    #[error("unrecognized frame format")]
    Unrecognized,
}

// Shortest valid frame: ARNGLL (1-byte FCF MSB + 2-byte src + 2-byte CRC).
// AX.25 requires at least 15 bytes; its parser rejects short inputs.
const MIN_FRAME_LEN: usize = 5;

/// Classify raw bytes (after HDLC deframing) as AX.25 or ARNGLL.
///
/// Uses a discriminating heuristic based on byte patterns, not
/// sequential try-and-fallback.  If the primary guess fails,
/// falls back to the other parser.
pub fn classify(raw: &[u8]) -> Result<LinkFrame, ClassifyError> {
    if raw.len() < MIN_FRAME_LEN {
        return Err(ClassifyError::TooShort(raw.len()));
    }

    let try_ax25 = || ax25::Addressed::parse(raw).ok().map(LinkFrame::Ax25);
    let try_arngll = || {
        arngll::FrameInfo::parse(raw)
            .ok()
            .map(|(info, payload)| LinkFrame::Arngll(info, payload.to_vec()))
    };

    // AX.25 shifted-ASCII destination bytes have bit 0 = 0 and values >= 0x82.
    // ARNGLL v0 (first byte 0x00-0x3F) never overlaps.  ARNGLL v1 (0x40-0x7F)
    // overlaps AX.25 shifted digits/space; the second byte disambiguates
    // because AX.25 address bytes always have bit 0 = 0.
    let arngll_first = match raw[0] >> 6 {
        0 => true,
        1 => raw[1] & 1 != 0,
        _ => false,
    };

    if arngll_first {
        try_arngll().or_else(try_ax25)
    } else {
        try_ax25().or_else(try_arngll)
    }
    .ok_or(ClassifyError::Unrecognized)
}

#[cfg(test)]
mod classify_tests;

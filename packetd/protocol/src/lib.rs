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
mod classify_tests {
    use super::*;

    // Known AX.25 frame (Figure 3.4 from Task 6): NJ7P ← N7LEM, I frame.
    const AX25_FRAME: [u8; 16] = [
        0x9C, 0x94, 0x6E, 0xA0, 0x40, 0x40, 0xE0, 0x9C, 0x6E, 0x98, 0x8A, 0x9A, 0x40, 0x61, 0x3E,
        0xF0,
    ];

    // Known ARNGLL beacon (spec vector from Task 11).
    const ARNGLL_FRAME: [u8; 26] = [
        0x05, 0x40, 0x13, 0x37, 0x5C, 0xAC, 0x70, 0xF8, 0x5C, 0xB6, 0x26, 0xE8, 0x06, 0x28, 0x39,
        0x41, 0x4D, 0x2D, 0x54, 0x41, 0x4B, 0x00, 0x29, 0x18, 0xFA, 0x9C,
    ];

    #[test]
    fn classify_ax25() {
        let result = classify(&AX25_FRAME).unwrap();
        let LinkFrame::Ax25(frame) = result else {
            panic!("expected Ax25 variant");
        };
        assert_eq!(frame.path.dst.id, station::Id::try_from("NJ7P").unwrap());
        assert_eq!(frame.path.src.id, station::Id::try_from("N7LEM").unwrap());
    }

    #[test]
    fn classify_arngll() {
        let result = classify(&ARNGLL_FRAME).unwrap();
        let LinkFrame::Arngll(info, _payload) = result else {
            panic!("expected Arngll variant");
        };
        assert_eq!(info.frame_type, arngll::FrameType::Beacon);
        assert_eq!(info.network_id, Some(arngll::NetworkId(0x1337)));
    }

    #[test]
    fn classify_too_short() {
        assert_eq!(classify(&[0x05, 0x40]), Err(ClassifyError::TooShort(2)));
    }

    #[test]
    fn classify_arngll_v0_not_misclassified_as_ax25() {
        let arngll_v0 = arngll::FrameInfo::data(
            hamaddr::HamAddr::try_from_callsign("X1X").unwrap(),
            hamaddr::HamAddr::try_from_callsign("N6DRC").unwrap(),
            None,
        );
        let bytes = arngll_v0.to_vec(b"test");
        let result = classify(&bytes).unwrap();
        let LinkFrame::Arngll(info, payload) = result else {
            panic!("expected Arngll variant");
        };
        assert_eq!(info.frame_type, arngll::FrameType::Data);
        assert_eq!(payload, b"test");
    }

    #[test]
    fn classify_unrecognized() {
        assert_eq!(
            classify(&[0xFF, 0xFF, 0xFF, 0xFF, 0xFF]),
            Err(ClassifyError::Unrecognized)
        );
    }

    #[test]
    fn odd_second_octet_prefers_arngll_when_both_parsers_accept() {
        let raw = [
            0x60, 0x61, 0x9C, 0x94, 0x6E, 0xA0, 0xE0, 0x9C, 0x6E, 0x98, 0x8A, 0x9A, 0x40, 0x61,
            0x3E, 0xF0,
        ];
        let info = arngll::FrameInfo {
            version: 1,
            frame_type: arngll::FrameType::Ack,
            ack_requested: false,
            network_id: None,
            dst: hamaddr::HamAddr::EMPTY,
            src: hamaddr::HamAddr::try_from_callsign("OX1").unwrap(),
            relay: None,
            security: None,
            ack_crc: 0x946E,
        };
        let payload = [
            0xA0, 0xE0, 0x9C, 0x6E, 0x98, 0x8A, 0x9A, 0x40, 0x61, 0x3E, 0xF0,
        ];
        assert!(ax25::Addressed::parse(&raw).is_ok());
        assert_eq!(
            arngll::FrameInfo::parse(&raw),
            Ok((info.clone(), payload.as_slice()))
        );
        assert_eq!(
            classify(&raw),
            Ok(LinkFrame::Arngll(info, payload.to_vec()))
        );
    }

    #[test]
    fn even_second_octet_prefers_ax25_when_both_parsers_accept() {
        let raw = [
            0x60, 0x60, 0x9C, 0x94, 0x6E, 0xA0, 0xE0, 0x9C, 0x6E, 0x98, 0x8A, 0x9A, 0x40, 0x61,
            0x3E, 0xF0,
        ];
        let addressed = ax25::Addressed {
            path: ax25::frame::Path::command(
                station::Id::try_from("00NJ7P").unwrap(),
                station::Id::try_from("N7LEM").unwrap(),
            ),
            rest: bytes::Bytes::from_static(&[0x3E, 0xF0]),
        };
        assert!(arngll::FrameInfo::parse(&raw).is_ok());
        assert_eq!(ax25::Addressed::parse(&raw), Ok(addressed.clone()));
        assert_eq!(classify(&raw), Ok(LinkFrame::Ax25(addressed)));
    }
}

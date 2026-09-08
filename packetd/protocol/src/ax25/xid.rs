//! XID (Exchange Identification) parameter negotiation.
//!
//! After v2.2 connection setup (SABME → UA), both sides exchange XID
//! frames to negotiate operational parameters: modulus, window size,
//! I-field length, ack timer, retries, and HDLC optional functions.
//!
//! The info field of an XID U-frame uses ISO 8885 encoding:
//! FI (0x82) + GI (0x80) + 2-byte group length + PI/PL/PV tuples.
//!
//! Reference: AX.25 v2.2 spec section 4.3.3.7, figure 4.5.

use std::time::Duration;

use super::Modulus;
use super::state::{NegotiatedParams, RejectMode, WindowSize};

// Wire format constants.
const FORMAT_IDENTIFIER: u8 = 0x82; // ISO 8885
const GROUP_IDENTIFIER: u8 = 0x80; // Parameter negotiation

// Parameter identifiers (PI).
const PI_CLASSES: u8 = 0x02;
const PI_HDLC_OPTIONS: u8 = 0x03;
const PI_I_FIELD_LENGTH_RX: u8 = 0x06;
const PI_WINDOW_SIZE_RX: u8 = 0x08;
const PI_ACK_TIMER: u8 = 0x09;
const PI_RETRIES: u8 = 0x0A;
const PI_CAN_COMPRESS: u8 = 0x10;
const PI_COMPRESS_OK: u8 = 0x11;

// Classes of Procedures (PI 0x02) bit masks — 2-byte big-endian.
const CLASS_ABM: u16 = 1 << 0; // Balanced ABM
const CLASS_HALF_DUPLEX: u16 = 1 << 5; // Half duplex (radio)
const CLASS_MOD128: u16 = 1 << 9; // Modulo-128 capable

// HDLC Optional Functions (PI 0x03) bit masks — 3-byte big-endian as u32.
const HDLC_REJ: u32 = 1 << 1;
const HDLC_SREJ: u32 = 1 << 2;
const HDLC_MOD128: u32 = 1 << 8;
const HDLC_TEST: u32 = 1 << 10;
const HDLC_FCS16: u32 = 1 << 11;
const HDLC_SBM: u32 = 1 << 15;
const HDLC_SABME: u32 = 1 << 21;
const HDLC_UI: u32 = 1 << 23;

/// Error returned when XID info bytes cannot be parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// Info field too short for the FI/GI/GL header.
    TooShort,
    /// Format identifier is not 0x82.
    BadFormatIdentifier(u8),
    /// Group identifier is not 0x80.
    BadGroupIdentifier(u8),
    /// Group length exceeds available data.
    Truncated,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooShort => f.write_str("XID info too short"),
            Self::BadFormatIdentifier(b) => {
                write!(f, "bad XID format identifier: 0x{b:02X}")
            }
            Self::BadGroupIdentifier(b) => write!(f, "bad XID group identifier: 0x{b:02X}"),
            Self::Truncated => f.write_str("XID group length exceeds data"),
        }
    }
}

impl std::error::Error for Error {}

/// Parameters extracted from an XID frame's info field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XidParams {
    /// Classes of Procedures (PI 0x02), raw 2-byte bitmap.
    pub(crate) classes: u16,
    /// HDLC Optional Functions (PI 0x03), raw 3-byte bitmap as u32.
    pub(crate) hdlc_options: u32,
    /// Maximum I-field length this station can receive, in octets.
    pub(crate) i_field_length_rx: u16,
    /// Maximum window size this station can handle.
    pub(crate) window_size_rx: u8,
    /// Suggested acknowledgment timer (T1), in milliseconds.
    pub(crate) ack_timer_ms: u32,
    /// Maximum retries (N2).
    pub(crate) retries: u8,
    /// Whether this station supports data compression (PI 0x10/0x11).
    pub(crate) can_compress: bool,
}

impl XidParams {
    /// Build XID parameters from our negotiated params.
    pub(crate) fn from_params(params: &NegotiatedParams) -> Self {
        let mut classes = CLASS_ABM | CLASS_HALF_DUPLEX;
        if params.modulus == Modulus::Mod128 {
            classes |= CLASS_MOD128;
        }

        let mut hdlc = HDLC_REJ | HDLC_TEST | HDLC_FCS16 | HDLC_SBM | HDLC_UI;
        if params.modulus == Modulus::Mod128 {
            hdlc |= HDLC_MOD128 | HDLC_SABME;
        }
        if params.reject_mode == RejectMode::Srej {
            hdlc |= HDLC_SREJ;
        }

        Self {
            classes,
            hdlc_options: hdlc,
            i_field_length_rx: params.max_info_len,
            window_size_rx: params.window_size.get(),
            ack_timer_ms: params.ack_timeout.as_millis() as u32,
            retries: params.max_retries,
            can_compress: params.compression,
        }
    }

    /// What this station can do, rather than what a link is running.
    ///
    /// The answer to an XID command that arrives with no link: the
    /// peer is asking what we would agree to before it opens one, and
    /// the modulus is not settled until its SABM(E) says so.  `v22`
    /// is whether we would take a v2.2 link with this peer at all.
    pub(crate) fn capabilities(params: &NegotiatedParams, v22: bool) -> Self {
        Self::from_params(&NegotiatedParams {
            modulus: if v22 { Modulus::Mod128 } else { Modulus::Mod8 },
            ..*params
        })
    }

    /// Whether this station advertises modulo-128 capability.
    pub(crate) fn supports_mod128(&self) -> bool {
        self.classes & CLASS_MOD128 != 0
    }

    /// Whether this station advertises SREJ capability.
    pub(crate) fn supports_srej(&self) -> bool {
        self.hdlc_options & HDLC_SREJ != 0
    }

    /// Whether this station supports data compression.
    pub(crate) fn supports_compress(&self) -> bool {
        self.can_compress
    }

    /// Parse XID parameters from the info field of an XID frame.
    pub(crate) fn parse(info: &[u8]) -> Result<Self, Error> {
        if info.len() < 4 {
            return Err(Error::TooShort);
        }
        if info[0] != FORMAT_IDENTIFIER {
            return Err(Error::BadFormatIdentifier(info[0]));
        }
        if info[1] != GROUP_IDENTIFIER {
            return Err(Error::BadGroupIdentifier(info[1]));
        }
        let group_len = u16::from_be_bytes([info[2], info[3]]) as usize;
        if info.len() < 4 + group_len {
            return Err(Error::Truncated);
        }

        let mut params = Self {
            classes: CLASS_ABM,
            hdlc_options: HDLC_REJ | HDLC_FCS16,
            i_field_length_rx: 256,
            window_size_rx: 4,
            ack_timer_ms: 3000,
            retries: 10,
            can_compress: false,
        };

        let mut pos = 4;
        let end = 4 + group_len;
        while pos + 2 <= end {
            let pi = info[pos];
            let pl = info[pos + 1] as usize;
            pos += 2;
            if pos + pl > end {
                break;
            }
            let pv = &info[pos..pos + pl];
            pos += pl;

            match pi {
                PI_CLASSES if pl >= 2 => {
                    params.classes = u16::from_be_bytes([pv[0], pv[1]]);
                }
                PI_HDLC_OPTIONS if pl >= 3 => {
                    params.hdlc_options = u32::from_be_bytes([0, pv[0], pv[1], pv[2]]);
                }
                PI_I_FIELD_LENGTH_RX if pl >= 4 => {
                    let bits = u32::from_be_bytes([pv[0], pv[1], pv[2], pv[3]]);
                    params.i_field_length_rx = (bits / 8) as u16;
                }
                PI_WINDOW_SIZE_RX if pl >= 1 => {
                    params.window_size_rx = pv[0];
                }
                PI_ACK_TIMER if pl >= 4 => {
                    params.ack_timer_ms = u32::from_be_bytes([pv[0], pv[1], pv[2], pv[3]]);
                }
                PI_RETRIES if pl >= 1 => {
                    params.retries = pv[0];
                }
                PI_CAN_COMPRESS | PI_COMPRESS_OK => {
                    params.can_compress = true;
                }
                _ => {} // Unknown parameter — skip.
            }
        }

        Ok(params)
    }

    /// Encode to XID info field bytes.
    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut params_buf = Vec::new();

        // PI 0x02: Classes of Procedures.
        params_buf.extend_from_slice(&[PI_CLASSES, 2]);
        params_buf.extend_from_slice(&self.classes.to_be_bytes());

        // PI 0x03: HDLC Optional Functions (3 bytes).
        params_buf.extend_from_slice(&[PI_HDLC_OPTIONS, 3]);
        let hdlc_bytes = self.hdlc_options.to_be_bytes();
        params_buf.extend_from_slice(&hdlc_bytes[1..4]); // 3 bytes

        // PI 0x06: I Field Length Receive (in bits).
        params_buf.extend_from_slice(&[PI_I_FIELD_LENGTH_RX, 4]);
        let bits = (self.i_field_length_rx as u32) * 8;
        params_buf.extend_from_slice(&bits.to_be_bytes());

        // PI 0x08: Window Size Receive.
        params_buf.extend_from_slice(&[PI_WINDOW_SIZE_RX, 1, self.window_size_rx]);

        // PI 0x09: Ack Timer (milliseconds).
        params_buf.extend_from_slice(&[PI_ACK_TIMER, 4]);
        params_buf.extend_from_slice(&self.ack_timer_ms.to_be_bytes());

        // PI 0x0A: Retries.
        params_buf.extend_from_slice(&[PI_RETRIES, 1, self.retries]);

        // PI 0x10: Compression capability.
        if self.can_compress {
            params_buf.extend_from_slice(&[PI_CAN_COMPRESS, 0x00]);
        }

        // Build complete info field.
        let group_len = params_buf.len() as u16;
        let mut out = Vec::with_capacity(4 + params_buf.len());
        out.push(FORMAT_IDENTIFIER);
        out.push(GROUP_IDENTIFIER);
        out.extend_from_slice(&group_len.to_be_bytes());
        out.extend(params_buf);
        out
    }

    /// Negotiate parameters with the peer's XID.
    ///
    /// Sizes use the minimum (honour receiver limits).
    /// Capabilities use intersection (both must support).
    pub(crate) fn negotiate(&self, peer: &XidParams) -> NegotiatedParams {
        let both_mod128 = self.supports_mod128() && peer.supports_mod128();
        let modulus = if both_mod128 {
            Modulus::Mod128
        } else {
            Modulus::Mod8
        };

        let both_srej = self.supports_srej() && peer.supports_srej();
        let reject_mode = if both_srej {
            RejectMode::Srej
        } else {
            RejectMode::Rej
        };

        let max_window = modulus.max_window();
        let raw_window = self.window_size_rx.min(peer.window_size_rx).min(max_window);
        // Clamp to 1 if both peers advertised 0 (defensive).
        let window_size = WindowSize::new(raw_window, modulus).unwrap_or_else(WindowSize::one);

        NegotiatedParams {
            modulus,
            window_size,
            max_info_len: self.i_field_length_rx.min(peer.i_field_length_rx),
            ack_timeout: Duration::from_millis(self.ack_timer_ms.max(peer.ack_timer_ms) as u64),
            resp_delay: Duration::from_millis(500),
            idle_timeout: Duration::from_secs(180),
            max_retries: self.retries.max(peer.retries),
            sabme_max_retries: NegotiatedParams::DEFAULT_SABME_MAX_RETRIES,
            reject_mode,
            tolerant_nr: true,
            compression: self.supports_compress() && peer.supports_compress(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v22_params() -> XidParams {
        XidParams::from_params(&NegotiatedParams {
            modulus: Modulus::Mod128,
            window_size: WindowSize::new(7, Modulus::Mod128).unwrap(),
            max_info_len: 256,
            ack_timeout: Duration::from_millis(3000),
            resp_delay: Duration::from_millis(500),
            idle_timeout: Duration::from_secs(180),
            max_retries: 10,
            sabme_max_retries: NegotiatedParams::DEFAULT_SABME_MAX_RETRIES,
            reject_mode: RejectMode::Rej,
            tolerant_nr: true,
            compression: false,
        })
    }

    #[test]
    fn roundtrip() {
        let original = v22_params();
        let encoded = original.encode();
        let parsed = XidParams::parse(&encoded).unwrap();
        assert_eq!(parsed, original);
    }

    #[test]
    fn parse_header_validation() {
        assert_eq!(XidParams::parse(&[]), Err(Error::TooShort));
        assert_eq!(
            XidParams::parse(&[0x00, 0x80, 0x00, 0x00]),
            Err(Error::BadFormatIdentifier(0x00))
        );
        assert_eq!(
            XidParams::parse(&[0x82, 0x00, 0x00, 0x00]),
            Err(Error::BadGroupIdentifier(0x00))
        );
    }

    #[test]
    fn parse_truncated() {
        // GL says 10 bytes but only 2 follow.
        assert_eq!(
            XidParams::parse(&[0x82, 0x80, 0x00, 0x0A, 0x00, 0x00]),
            Err(Error::Truncated)
        );
    }

    #[test]
    fn parse_unknown_parameters_skipped() {
        let mut data = vec![0x82, 0x80, 0x00, 0x00];
        // Unknown PI 0xFF with 2 bytes of value.
        data.extend_from_slice(&[0xFF, 0x02, 0xAA, 0xBB]);
        // Known PI 0x08 (window size).
        data.extend_from_slice(&[PI_WINDOW_SIZE_RX, 0x01, 0x05]);
        // Fix group length.
        let gl = (data.len() - 4) as u16;
        data[2..4].copy_from_slice(&gl.to_be_bytes());

        let parsed = XidParams::parse(&data).unwrap();
        assert_eq!(parsed.window_size_rx, 5);
    }

    #[test]
    fn from_params_mod128() {
        let xid = v22_params();
        assert!(xid.supports_mod128());
        assert!(!xid.supports_srej());
        assert_eq!(xid.i_field_length_rx, 256);
        assert_eq!(xid.window_size_rx, 7);
        assert_eq!(xid.ack_timer_ms, 3000);
        assert_eq!(xid.retries, 10);
    }

    #[test]
    fn negotiate_uses_min_window() {
        let ours = XidParams {
            window_size_rx: 7,
            ..v22_params()
        };
        let theirs = XidParams {
            window_size_rx: 2,
            ..v22_params()
        };
        let result = ours.negotiate(&theirs);
        assert_eq!(result.window_size.get(), 2);
    }

    #[test]
    fn negotiate_uses_min_i_field() {
        let ours = XidParams {
            i_field_length_rx: 256,
            ..v22_params()
        };
        let theirs = XidParams {
            i_field_length_rx: 128,
            ..v22_params()
        };
        let result = ours.negotiate(&theirs);
        assert_eq!(result.max_info_len, 128);
    }

    #[test]
    fn negotiate_mod128_requires_both() {
        let mod128 = v22_params();
        let mut mod8_only = v22_params();
        mod8_only.classes &= !CLASS_MOD128;

        let result = mod128.negotiate(&mod8_only);
        assert_eq!(result.modulus, Modulus::Mod8);
    }

    #[test]
    fn negotiate_srej_requires_both() {
        let mut with_srej = v22_params();
        with_srej.hdlc_options |= HDLC_SREJ;

        let without_srej = v22_params();
        assert_eq!(
            with_srej.negotiate(&without_srej).reject_mode,
            RejectMode::Rej
        );

        let mut both_srej = v22_params();
        both_srej.hdlc_options |= HDLC_SREJ;
        assert_eq!(
            with_srej.negotiate(&both_srej).reject_mode,
            RejectMode::Srej
        );
    }

    #[test]
    fn negotiate_uses_max_timer() {
        let ours = XidParams {
            ack_timer_ms: 3000,
            ..v22_params()
        };
        let theirs = XidParams {
            ack_timer_ms: 5000,
            ..v22_params()
        };
        let result = ours.negotiate(&theirs);
        assert_eq!(result.ack_timeout, Duration::from_millis(5000));
    }

    #[test]
    fn roundtrip_with_compression() {
        let original = XidParams {
            can_compress: true,
            ..v22_params()
        };
        let encoded = original.encode();
        let parsed = XidParams::parse(&encoded).unwrap();
        assert!(parsed.can_compress);
        assert_eq!(parsed, original);
    }

    #[test]
    fn negotiate_compression_requires_both() {
        let with = XidParams {
            can_compress: true,
            ..v22_params()
        };
        let without = v22_params();
        assert!(!without.can_compress);

        // One side only — no compression.
        assert!(!with.negotiate(&without).compression);
        assert!(!without.negotiate(&with).compression);

        // Both sides — compression enabled.
        let both = XidParams {
            can_compress: true,
            ..v22_params()
        };
        assert!(with.negotiate(&both).compression);
    }

    #[test]
    fn parse_linbpq_compression_pi() {
        // Hand-craft XID with PI 0x10 (can_compress), length 0.
        let mut data = vec![0x82, 0x80, 0x00, 0x00];
        data.extend_from_slice(&[PI_CAN_COMPRESS, 0x00]);
        // Fix group length.
        let gl = (data.len() - 4) as u16;
        data[2..4].copy_from_slice(&gl.to_be_bytes());

        let parsed = XidParams::parse(&data).unwrap();
        assert!(parsed.can_compress);
    }
}

//! AX.25 control field and protocol-identifier types.
//!
//! `ControlField` models the three AX.25 frame classes (I, S, U) parsed from
//! a single byte (mod-8) or two bytes (mod-128, future).  `Pid` models the
//! protocol-identifier octet carried in I and UI frames.
//!
//! All decoding follows AX.25 v2.2 spec figures 4.1a/4.1b (control field
//! formats), figure 4.4 (U frame control-field encodings), and figure 3.2
//! (PID definitions).  Bit 0 is the LSB — the first bit transmitted.

use std::fmt;

// ---------------------------------------------------------------------------
// DecodeError
// ---------------------------------------------------------------------------

/// Error returned when a byte cannot be decoded as a valid `ControlField`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    /// The M-bits in a U frame do not match any known frame type.
    UnknownUFrame(u8),
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownUFrame(b) => write!(f, "unknown U-frame control byte: 0x{b:02X}"),
        }
    }
}

impl std::error::Error for DecodeError {}

// ---------------------------------------------------------------------------
// SupervisoryKind
// ---------------------------------------------------------------------------

/// The supervisory-frame sub-type, encoded in bits 2–3 of S-frame control bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SupervisoryKind {
    /// Receive Ready (SS = 00).
    Rr,
    /// Receive Not Ready (SS = 01).
    Rnr,
    /// Reject (SS = 10).
    Rej,
    /// Selective Reject (SS = 11).
    Srej,
}

// ---------------------------------------------------------------------------
// UnnumberedKind
// ---------------------------------------------------------------------------

/// The unnumbered-frame sub-type, encoded in the M-bits of U-frame control bytes.
///
/// The M-bits occupy positions 7–5 and 3–2 (5 bits total), with bit 4 being
/// the P/F bit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnnumberedKind {
    /// Set Asynchronous Balanced Mode (SABM).
    Sabm,
    /// Set Asynchronous Balanced Mode Extended (SABME).
    Sabme,
    /// Disconnect (DISC).
    Disc,
    /// Disconnected Mode (DM).
    Dm,
    /// Unnumbered Acknowledgment (UA).
    Ua,
    /// Frame Reject (FRMR).
    Frmr,
    /// Unnumbered Information (UI).
    Ui,
    /// Exchange Identification (XID).
    Xid,
    /// Test (TEST).
    Test,
}

// ---------------------------------------------------------------------------
// ControlField
// ---------------------------------------------------------------------------

/// An AX.25 control field, parsed from one byte (mod-8) or two bytes (mod-128).
///
/// The three frame classes are:
/// - `I` — Information frame (bit 0 = 0).
/// - `S` — Supervisory frame (bit 0 = 1, bit 1 = 0).
/// - `U` — Unnumbered frame (bits 0–1 = 11).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlField {
    /// Information frame: carries sequence numbers and a poll bit.
    I {
        /// Send sequence number N(S), bits 1–3.
        ns: u8,
        /// Receive sequence number N(R), bits 5–7.
        nr: u8,
        /// Poll bit (bit 4).
        poll: bool,
    },
    /// Supervisory frame: flow control and acknowledgment.
    S {
        /// Sub-type (RR/RNR/REJ/SREJ), from bits 2–3.
        kind: SupervisoryKind,
        /// Receive sequence number N(R), bits 5–7.
        nr: u8,
        /// Poll/Final bit (bit 4).
        poll_final: bool,
    },
    /// Unnumbered frame: connection management and UI.
    U {
        /// Sub-type, from the 5 M-bits (bits 7–5 and 3–2).
        kind: UnnumberedKind,
        /// Poll/Final bit (bit 4).
        poll_final: bool,
    },
}

/// Mask that strips the P/F bit (bit 4) from a U-frame byte, leaving only
/// the type-determining bits (bits 7–5, 3–2, 1–0).
const U_TYPE_MASK: u8 = 0b1110_1111;

impl ControlField {
    /// Decode a single byte as a mod-8 control field.
    pub fn decode_mod8(byte: u8) -> Result<Self, DecodeError> {
        if byte & 0x01 == 0 {
            // I frame: bit 0 = 0.
            let ns = (byte >> 1) & 0b111;
            let poll = (byte >> 4) & 1 == 1;
            let nr = (byte >> 5) & 0b111;
            Ok(ControlField::I { ns, nr, poll })
        } else if byte & 0x03 == 0x01 {
            // S frame: bit 0 = 1, bit 1 = 0.
            let kind = match (byte >> 2) & 0b11 {
                0b00 => SupervisoryKind::Rr,
                0b01 => SupervisoryKind::Rnr,
                0b10 => SupervisoryKind::Rej,
                0b11 => SupervisoryKind::Srej,
                _ => unreachable!(),
            };
            let poll_final = (byte >> 4) & 1 == 1;
            let nr = (byte >> 5) & 0b111;
            Ok(ControlField::S {
                kind,
                nr,
                poll_final,
            })
        } else {
            // U frame: bits 0–1 = 11.
            let poll_final = (byte >> 4) & 1 == 1;
            // Strip the P/F bit to identify the frame type.
            let kind_byte = byte & U_TYPE_MASK;
            let kind = match kind_byte {
                0x2F => UnnumberedKind::Sabm,
                0x6F => UnnumberedKind::Sabme,
                0x43 => UnnumberedKind::Disc,
                0x0F => UnnumberedKind::Dm,
                0x63 => UnnumberedKind::Ua,
                0x87 => UnnumberedKind::Frmr,
                0x03 => UnnumberedKind::Ui,
                0xAF => UnnumberedKind::Xid,
                0xE3 => UnnumberedKind::Test,
                _ => return Err(DecodeError::UnknownUFrame(byte)),
            };
            Ok(ControlField::U { kind, poll_final })
        }
    }

    /// Encode as a single byte (mod-8).
    pub fn encode_mod8(&self) -> u8 {
        match self {
            ControlField::I { ns, nr, poll } => {
                // bit 0 = 0 (I frame marker)
                // bits 1–3 = N(S)
                // bit 4 = P
                // bits 5–7 = N(R)
                ((*nr & 0b111) << 5) | ((*poll as u8) << 4) | ((*ns & 0b111) << 1)
            }
            ControlField::S {
                kind,
                nr,
                poll_final,
            } => {
                let ss: u8 = match kind {
                    SupervisoryKind::Rr => 0b00,
                    SupervisoryKind::Rnr => 0b01,
                    SupervisoryKind::Rej => 0b10,
                    SupervisoryKind::Srej => 0b11,
                };
                // bit 0 = 1, bit 1 = 0 (S frame markers)
                // bits 2–3 = SS
                // bit 4 = P/F
                // bits 5–7 = N(R)
                ((*nr & 0b111) << 5) | ((*poll_final as u8) << 4) | (ss << 2) | 0b01
            }
            ControlField::U { kind, poll_final } => {
                let base: u8 = match kind {
                    UnnumberedKind::Sabm => 0x2F,
                    UnnumberedKind::Sabme => 0x6F,
                    UnnumberedKind::Disc => 0x43,
                    UnnumberedKind::Dm => 0x0F,
                    UnnumberedKind::Ua => 0x63,
                    UnnumberedKind::Frmr => 0x87,
                    UnnumberedKind::Ui => 0x03,
                    UnnumberedKind::Xid => 0xAF,
                    UnnumberedKind::Test => 0xE3,
                };
                // Set or clear the P/F bit (bit 4) on the base value.
                if *poll_final { base | 0x10 } else { base }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Pid
// ---------------------------------------------------------------------------

/// Protocol-identifier octet carried in I and UI frames (AX.25 spec figure 3.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pid {
    /// ISO 8208 / CCITT X.25 PLP (0x01).
    X25Plp,
    /// Compressed TCP/IP, RFC 1144 (0x06).
    CompressedTcpIp,
    /// Uncompressed TCP/IP, RFC 1144 (0x07).
    UncompressedTcpIp,
    /// Segmentation Fragment (0x08).
    SegmentationFragment,
    /// TEXNET (0xC3).
    Texnet,
    /// Link Quality Protocol (0xC4).
    LinkQuality,
    /// Appletalk (0xCA).
    Appletalk,
    /// Appletalk ARP (0xCB).
    AppletalkArp,
    /// ARPA Internet Protocol (0xCC).
    ArpaInternet,
    /// ARPA Address Resolution (0xCD).
    ArpaAddress,
    /// FlexNet (0xCE).
    FlexNet,
    /// NET/ROM (0xCF).
    NetRom,
    /// No Layer 3 Protocol (0xF0).
    NoLayer3,
    /// Escape — next byte carries further layer-3 info (0xFF).
    Escape,
    /// An unrecognised PID value.
    Other(u8),
}

impl Pid {
    /// Decode a byte as a PID.
    pub fn from_byte(b: u8) -> Self {
        match b {
            0x01 => Pid::X25Plp,
            0x06 => Pid::CompressedTcpIp,
            0x07 => Pid::UncompressedTcpIp,
            0x08 => Pid::SegmentationFragment,
            0xC3 => Pid::Texnet,
            0xC4 => Pid::LinkQuality,
            0xCA => Pid::Appletalk,
            0xCB => Pid::AppletalkArp,
            0xCC => Pid::ArpaInternet,
            0xCD => Pid::ArpaAddress,
            0xCE => Pid::FlexNet,
            0xCF => Pid::NetRom,
            0xF0 => Pid::NoLayer3,
            0xFF => Pid::Escape,
            other => Pid::Other(other),
        }
    }

    /// Encode as a byte.
    pub fn to_byte(self) -> u8 {
        match self {
            Pid::X25Plp => 0x01,
            Pid::CompressedTcpIp => 0x06,
            Pid::UncompressedTcpIp => 0x07,
            Pid::SegmentationFragment => 0x08,
            Pid::Texnet => 0xC3,
            Pid::LinkQuality => 0xC4,
            Pid::Appletalk => 0xCA,
            Pid::AppletalkArp => 0xCB,
            Pid::ArpaInternet => 0xCC,
            Pid::ArpaAddress => 0xCD,
            Pid::FlexNet => 0xCE,
            Pid::NetRom => 0xCF,
            Pid::NoLayer3 => 0xF0,
            Pid::Escape => 0xFF,
            Pid::Other(b) => b,
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    // --- ControlField decode (mod-8) spec vectors ---

    // 0x3E = 0b00111110
    // Bit 0 = 0 → I frame.
    // Bits 1–3 (N(S)) = 0b111 = 7.
    // Bit 4 (P) = 1.
    // Bits 5–7 (N(R)) = 0b001 = 1.
    #[test]
    fn decode_i_frame_0x3e() {
        assert_eq!(
            ControlField::decode_mod8(0x3E),
            Ok(ControlField::I {
                ns: 7,
                nr: 1,
                poll: true
            })
        );
    }

    // 0x01 = 0b00000001: S/RR, nr=0, P/F=false.
    #[test]
    fn decode_s_rr_0x01() {
        assert_eq!(
            ControlField::decode_mod8(0x01),
            Ok(ControlField::S {
                kind: SupervisoryKind::Rr,
                nr: 0,
                poll_final: false,
            })
        );
    }

    // 0x05 = 0b00000101: S/RNR (bits 2-3 = 01), nr=0, P/F=false.
    #[test]
    fn decode_s_rnr_0x05() {
        assert_eq!(
            ControlField::decode_mod8(0x05),
            Ok(ControlField::S {
                kind: SupervisoryKind::Rnr,
                nr: 0,
                poll_final: false,
            })
        );
    }

    // 0x09 = 0b00001001: S/REJ (bits 2-3 = 10), nr=0, P/F=false.
    #[test]
    fn decode_s_rej_0x09() {
        assert_eq!(
            ControlField::decode_mod8(0x09),
            Ok(ControlField::S {
                kind: SupervisoryKind::Rej,
                nr: 0,
                poll_final: false,
            })
        );
    }

    // 0x0D = 0b00001101: S/SREJ (bits 2-3 = 11), nr=0, P/F=false.
    #[test]
    fn decode_s_srej_0x0d() {
        assert_eq!(
            ControlField::decode_mod8(0x0D),
            Ok(ControlField::S {
                kind: SupervisoryKind::Srej,
                nr: 0,
                poll_final: false,
            })
        );
    }

    // 0x2F: SABM, P/F=false.
    #[test]
    fn decode_u_sabm_0x2f() {
        assert_eq!(
            ControlField::decode_mod8(0x2F),
            Ok(ControlField::U {
                kind: UnnumberedKind::Sabm,
                poll_final: false,
            })
        );
    }

    // 0x3F: SABM, P/F=true (bit 4 set on 0x2F).
    #[test]
    fn decode_u_sabm_with_poll_0x3f() {
        assert_eq!(
            ControlField::decode_mod8(0x3F),
            Ok(ControlField::U {
                kind: UnnumberedKind::Sabm,
                poll_final: true,
            })
        );
    }

    // 0x6F: SABME, P/F=false.
    #[test]
    fn decode_u_sabme_0x6f() {
        assert_eq!(
            ControlField::decode_mod8(0x6F),
            Ok(ControlField::U {
                kind: UnnumberedKind::Sabme,
                poll_final: false,
            })
        );
    }

    // 0x7F: SABME, P/F=true.
    #[test]
    fn decode_u_sabme_with_poll_0x7f() {
        assert_eq!(
            ControlField::decode_mod8(0x7F),
            Ok(ControlField::U {
                kind: UnnumberedKind::Sabme,
                poll_final: true,
            })
        );
    }

    // 0x43: DISC, P/F=false.
    #[test]
    fn decode_u_disc_0x43() {
        assert_eq!(
            ControlField::decode_mod8(0x43),
            Ok(ControlField::U {
                kind: UnnumberedKind::Disc,
                poll_final: false,
            })
        );
    }

    // 0x53: DISC, P/F=true.
    #[test]
    fn decode_u_disc_with_poll_0x53() {
        assert_eq!(
            ControlField::decode_mod8(0x53),
            Ok(ControlField::U {
                kind: UnnumberedKind::Disc,
                poll_final: true,
            })
        );
    }

    // 0x0F: DM, P/F=false.
    #[test]
    fn decode_u_dm_0x0f() {
        assert_eq!(
            ControlField::decode_mod8(0x0F),
            Ok(ControlField::U {
                kind: UnnumberedKind::Dm,
                poll_final: false,
            })
        );
    }

    // 0x1F: DM, P/F=true.
    #[test]
    fn decode_u_dm_with_final_0x1f() {
        assert_eq!(
            ControlField::decode_mod8(0x1F),
            Ok(ControlField::U {
                kind: UnnumberedKind::Dm,
                poll_final: true,
            })
        );
    }

    // 0x63: UA, P/F=false.
    #[test]
    fn decode_u_ua_0x63() {
        assert_eq!(
            ControlField::decode_mod8(0x63),
            Ok(ControlField::U {
                kind: UnnumberedKind::Ua,
                poll_final: false,
            })
        );
    }

    // 0x73: UA, P/F=true.
    #[test]
    fn decode_u_ua_with_final_0x73() {
        assert_eq!(
            ControlField::decode_mod8(0x73),
            Ok(ControlField::U {
                kind: UnnumberedKind::Ua,
                poll_final: true,
            })
        );
    }

    // 0x03: UI, P/F=false.
    #[test]
    fn decode_u_ui_0x03() {
        assert_eq!(
            ControlField::decode_mod8(0x03),
            Ok(ControlField::U {
                kind: UnnumberedKind::Ui,
                poll_final: false,
            })
        );
    }

    // 0xAF: XID, P/F=false.
    #[test]
    fn decode_u_xid_0xaf() {
        assert_eq!(
            ControlField::decode_mod8(0xAF),
            Ok(ControlField::U {
                kind: UnnumberedKind::Xid,
                poll_final: false,
            })
        );
    }

    // 0xBF: XID, P/F=true.
    #[test]
    fn decode_u_xid_with_poll_0xbf() {
        assert_eq!(
            ControlField::decode_mod8(0xBF),
            Ok(ControlField::U {
                kind: UnnumberedKind::Xid,
                poll_final: true,
            })
        );
    }

    // 0xE3: TEST, P/F=false.
    #[test]
    fn decode_u_test_0xe3() {
        assert_eq!(
            ControlField::decode_mod8(0xE3),
            Ok(ControlField::U {
                kind: UnnumberedKind::Test,
                poll_final: false,
            })
        );
    }

    // 0xF3: TEST, P/F=true.
    #[test]
    fn decode_u_test_with_poll_0xf3() {
        assert_eq!(
            ControlField::decode_mod8(0xF3),
            Ok(ControlField::U {
                kind: UnnumberedKind::Test,
                poll_final: true,
            })
        );
    }

    // 0x87: FRMR, P/F=false.
    #[test]
    fn decode_u_frmr_0x87() {
        assert_eq!(
            ControlField::decode_mod8(0x87),
            Ok(ControlField::U {
                kind: UnnumberedKind::Frmr,
                poll_final: false,
            })
        );
    }

    // 0x97: FRMR, P/F=true.
    #[test]
    fn decode_u_frmr_with_final_0x97() {
        assert_eq!(
            ControlField::decode_mod8(0x97),
            Ok(ControlField::U {
                kind: UnnumberedKind::Frmr,
                poll_final: true,
            })
        );
    }

    // --- ControlField encode (mod-8): roundtrip decode→encode == original byte ---

    fn roundtrip(byte: u8) {
        let cf = ControlField::decode_mod8(byte).expect("valid test byte");
        assert_eq!(cf.encode_mod8(), byte, "roundtrip failed for 0x{byte:02X}");
    }

    #[test]
    fn roundtrip_i_frame_0x3e() {
        roundtrip(0x3E);
    }

    #[test]
    fn roundtrip_s_rr_0x01() {
        roundtrip(0x01);
    }

    #[test]
    fn roundtrip_s_rnr_0x05() {
        roundtrip(0x05);
    }

    #[test]
    fn roundtrip_s_rej_0x09() {
        roundtrip(0x09);
    }

    #[test]
    fn roundtrip_s_srej_0x0d() {
        roundtrip(0x0D);
    }

    #[test]
    fn roundtrip_u_sabm_0x2f() {
        roundtrip(0x2F);
    }

    #[test]
    fn roundtrip_u_sabm_0x3f() {
        roundtrip(0x3F);
    }

    #[test]
    fn roundtrip_u_sabme_0x6f() {
        roundtrip(0x6F);
    }

    #[test]
    fn roundtrip_u_sabme_0x7f() {
        roundtrip(0x7F);
    }

    #[test]
    fn roundtrip_u_disc_0x43() {
        roundtrip(0x43);
    }

    #[test]
    fn roundtrip_u_disc_0x53() {
        roundtrip(0x53);
    }

    #[test]
    fn roundtrip_u_dm_0x0f() {
        roundtrip(0x0F);
    }

    #[test]
    fn roundtrip_u_dm_0x1f() {
        roundtrip(0x1F);
    }

    #[test]
    fn roundtrip_u_ua_0x63() {
        roundtrip(0x63);
    }

    #[test]
    fn roundtrip_u_ua_0x73() {
        roundtrip(0x73);
    }

    #[test]
    fn roundtrip_u_ui_0x03() {
        roundtrip(0x03);
    }

    #[test]
    fn roundtrip_u_xid_0xaf() {
        roundtrip(0xAF);
    }

    #[test]
    fn roundtrip_u_xid_0xbf() {
        roundtrip(0xBF);
    }

    #[test]
    fn roundtrip_u_test_0xe3() {
        roundtrip(0xE3);
    }

    #[test]
    fn roundtrip_u_test_0xf3() {
        roundtrip(0xF3);
    }

    #[test]
    fn roundtrip_u_frmr_0x87() {
        roundtrip(0x87);
    }

    #[test]
    fn roundtrip_u_frmr_0x97() {
        roundtrip(0x97);
    }

    // --- Pid decode ---

    #[test]
    fn pid_no_layer3() {
        assert_eq!(Pid::from_byte(0xF0), Pid::NoLayer3);
    }

    #[test]
    fn pid_net_rom() {
        assert_eq!(Pid::from_byte(0xCF), Pid::NetRom);
    }

    #[test]
    fn pid_segmentation_fragment() {
        assert_eq!(Pid::from_byte(0x08), Pid::SegmentationFragment);
    }

    #[test]
    fn pid_arpa_internet() {
        assert_eq!(Pid::from_byte(0xCC), Pid::ArpaInternet);
    }

    #[test]
    fn pid_other() {
        assert_eq!(Pid::from_byte(0x42), Pid::Other(0x42));
    }

    #[test]
    fn pid_roundtrip_all_named() {
        let named = [
            (0x01u8, Pid::X25Plp),
            (0x06, Pid::CompressedTcpIp),
            (0x07, Pid::UncompressedTcpIp),
            (0x08, Pid::SegmentationFragment),
            (0xC3, Pid::Texnet),
            (0xC4, Pid::LinkQuality),
            (0xCA, Pid::Appletalk),
            (0xCB, Pid::AppletalkArp),
            (0xCC, Pid::ArpaInternet),
            (0xCD, Pid::ArpaAddress),
            (0xCE, Pid::FlexNet),
            (0xCF, Pid::NetRom),
            (0xF0, Pid::NoLayer3),
            (0xFF, Pid::Escape),
        ];
        for (byte, expected) in named {
            assert_eq!(Pid::from_byte(byte), expected, "decode 0x{byte:02X}");
            assert_eq!(expected.to_byte(), byte, "encode 0x{byte:02X}");
        }
    }
}

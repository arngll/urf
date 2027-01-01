// SPDX-License-Identifier: ISC

use std::fmt;

// ---------------------------------------------------------------------------
// Modulus
// ---------------------------------------------------------------------------

/// The operational modulus of an AX.25 link.
///
/// Determines sequence number range and control field encoding:
/// - `Mod8`: 3-bit sequence numbers (0–7), single-byte control field (v2.0).
/// - `Mod128`: 7-bit sequence numbers (0–127), two-byte control field (v2.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Modulus {
    /// Modulo-8 operation (AX.25 v2.0).
    Mod8,
    /// Modulo-128 operation (AX.25 v2.2).
    Mod128,
}

impl Modulus {
    /// The numeric modulus value: 8 or 128.
    pub fn value(self) -> u8 {
        match self {
            Self::Mod8 => 8,
            Self::Mod128 => 128,
        }
    }

    /// Maximum window size for this modulus: 7 or 127.
    pub const fn max_window(self) -> u8 {
        match self {
            Self::Mod8 => 7,
            Self::Mod128 => 127,
        }
    }
}

// ---------------------------------------------------------------------------
// Poll / Final
// ---------------------------------------------------------------------------

/// The P bit on a command frame: whether it demands a response.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Poll {
    /// P=1: demanding a response with F=1.
    Poll,
    /// P=0: no response demanded.
    NoPoll,
}

impl Poll {
    pub fn is_set(self) -> bool {
        matches!(self, Self::Poll)
    }

    pub fn from_bit(set: bool) -> Self {
        if set { Self::Poll } else { Self::NoPoll }
    }
}

/// The F bit on a response frame: whether it answers a poll.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Final {
    /// F=1: this is the response to a Poll.
    Final,
    /// F=0: unsolicited response.
    NotFinal,
}

impl Final {
    pub fn is_set(self) -> bool {
        matches!(self, Self::Final)
    }

    /// Convert a raw P/F bit (e.g. from an incoming frame) to Final.
    pub fn from_bit(set: bool) -> Self {
        if set { Self::Final } else { Self::NotFinal }
    }
}

/// The P/F bit, typed by command/response context.
///
/// Preserves the distinction between Poll (command) and Final (response),
/// which a raw bool loses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PollFinal {
    /// Command frame: P bit.
    Poll(Poll),
    /// Response frame: F bit.
    Final(Final),
}

impl PollFinal {
    /// True if the P or F bit is set.
    pub fn is_set(self) -> bool {
        match self {
            Self::Poll(p) => p.is_set(),
            Self::Final(f) => f.is_set(),
        }
    }

    pub fn from_bit(set: bool, command: bool) -> Self {
        if command { Self::Poll(Poll::from_bit(set)) } else { Self::Final(Final::from_bit(set)) }
    }
}

impl fmt::Display for PollFinal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Poll(Poll::Poll) => f.write_str(" p"),
            Self::Final(Final::Final) => f.write_str(" f"),
            Self::Poll(Poll::NoPoll) | Self::Final(Final::NotFinal) => Ok(()),
        }
    }
}

// ---------------------------------------------------------------------------
// Seq
// ---------------------------------------------------------------------------

/// An AX.25 sequence number, composed with its modulus.
///
/// The modulus determines the valid range and wrapping behavior:
/// - Mod-8: values 0-7, used in single-byte control fields (v2.0).
/// - Mod-128: values 0-127, used in two-byte control fields (v2.2).
pub type Seq = crate::seq::Seq<Modulus>;

impl crate::seq::Modulo for Modulus {
    fn count(self) -> u16 {
        u16::from(self.value())
    }
}

// ---------------------------------------------------------------------------
// SupervisoryKind
// ---------------------------------------------------------------------------

/// The supervisory-frame sub-type, encoded in bits 2–3 of S-frame control bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::Display)]
#[strum(serialize_all = "UPPERCASE")]
#[repr(u8)]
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
/// The M-bits occupy positions 7–5 and 3–2 (5 bits total), and bit 4 is the
/// P/F bit.  Each variant's value is its control byte with bit 4 clear.
#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::Display, strum::FromRepr)]
#[strum(serialize_all = "UPPERCASE")]
#[repr(u8)]
pub enum UnnumberedKind {
    /// Set Asynchronous Balanced Mode (SABM).
    Sabm = 0x2F,
    /// Set Asynchronous Balanced Mode Extended (SABME).
    Sabme = 0x6F,
    /// Disconnect (DISC).
    Disc = 0x43,
    /// Disconnected Mode (DM).
    Dm = 0x0F,
    /// Unnumbered Acknowledgment (UA).
    Ua = 0x63,
    /// Frame Reject (FRMR).
    Frmr = 0x87,
    /// Unnumbered Information (UI).
    Ui = 0x03,
    /// Exchange Identification (XID).
    Xid = 0xAF,
    /// Test (TEST).
    Test = 0xE3,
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
    /// Information frame: has sequence numbers and a poll bit.
    /// I-frames are always commands, so the P/F bit is always Poll.
    I {
        /// Send sequence number N(S).
        ns: Seq,
        /// Receive sequence number N(R).
        nr: Seq,
        /// Poll bit — I-frames are always commands.
        poll: Poll,
    },
    /// Supervisory frame: flow control and acknowledgment.
    S {
        /// Sub-type (RR/RNR/REJ/SREJ), from bits 2–3.
        kind: SupervisoryKind,
        /// Receive sequence number N(R).
        nr: Seq,
        /// Poll/Final bit (bit 4), typed by command/response context.
        poll_final: PollFinal,
    },
    /// Unnumbered frame: connection management and UI.
    U {
        /// Sub-type, from the 5 M-bits (bits 7–5 and 3–2).
        kind: UnnumberedKind,
        /// Poll/Final bit (bit 4), typed by command/response context.
        poll_final: PollFinal,
    },
}

impl ControlField {
    pub fn modulus(&self) -> Option<Modulus> {
        match self {
            Self::I { ns, .. } => Some(ns.modulus()),
            Self::S { nr, .. } => Some(nr.modulus()),
            Self::U { .. } => None,
        }
    }
}

impl fmt::Display for ControlField {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::I { ns, nr, poll } => {
                write!(f, "I s{} r{}{}", ns.value(), nr.value(), PollFinal::Poll(*poll))
            }
            Self::S { kind, nr, poll_final } => write!(f, "{kind} r{}{poll_final}", nr.value()),
            Self::U { kind, poll_final } => write!(f, "{kind}{poll_final}"),
        }
    }
}

// ---------------------------------------------------------------------------
// Pid
// ---------------------------------------------------------------------------

/// Protocol-identifier octet of I and UI frames (AX.25 spec figure 3.2).
/// Each variant's value is its byte, and `Other` holds any other byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq, num_enum::IntoPrimitive, num_enum::FromPrimitive)]
#[repr(u8)]
pub enum Pid {
    /// ISO 8208 / CCITT X.25 PLP (0x01).
    X25Plp = 0x01,
    /// Compressed TCP/IP, RFC 1144 (0x06).
    CompressedTcpIp = 0x06,
    /// Uncompressed TCP/IP, RFC 1144 (0x07).
    UncompressedTcpIp = 0x07,
    /// Segmentation Fragment (0x08).
    SegmentationFragment = 0x08,
    /// TEXNET (0xC3).
    Texnet = 0xC3,
    /// Link Quality Protocol (0xC4).
    LinkQuality = 0xC4,
    /// Appletalk (0xCA).
    Appletalk = 0xCA,
    /// Appletalk ARP (0xCB).
    AppletalkArp = 0xCB,
    /// ARPA Internet Protocol (0xCC).
    ArpaInternet = 0xCC,
    /// ARPA Address Resolution (0xCD).
    ArpaAddress = 0xCD,
    /// FlexNet (0xCE).
    FlexNet = 0xCE,
    /// NET/ROM (0xCF).
    NetRom = 0xCF,
    /// No Layer 3 Protocol (0xF0).
    NoLayer3 = 0xF0,
    /// Last or only fragment of a compressed batch (0xF1).
    CompressedFinal = 0xF1,
    /// Intermediate compressed fragment (0xF2).
    CompressedMore = 0xF2,
    /// Escape — the next byte holds further layer-3 info (0xFF).
    Escape = 0xFF,
    /// An unrecognized PID value, held in the field.  The discriminant is a
    /// placeholder that nothing reads.
    #[num_enum(catch_all)]
    Other(u8) = 0x00,
}

impl Pid {
    pub fn owner(self) -> Option<&'static str> {
        match self {
            Self::X25Plp => Some("ROSE"),
            Self::SegmentationFragment => Some("segmentation"),
            Self::NetRom => Some("NET/ROM"),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seq(n: u8, modulus: Modulus) -> Seq {
        Seq::new(n, modulus).unwrap()
    }

    #[test]
    fn a_control_field_displays_its_kind_its_numbers_and_its_bit() {
        let i = ControlField::I {
            ns: seq(2, Modulus::Mod8),
            nr: seq(5, Modulus::Mod8),
            poll: Poll::Poll,
        };
        assert_eq!(i.to_string(), "I s2 r5 p");
        let i = ControlField::I {
            ns: seq(100, Modulus::Mod128),
            nr: seq(5, Modulus::Mod128),
            poll: Poll::NoPoll,
        };
        assert_eq!(i.to_string(), "I s100 r5");
        let rr = ControlField::S {
            kind: SupervisoryKind::Rr,
            nr: seq(3, Modulus::Mod8),
            poll_final: PollFinal::Final(Final::Final),
        };
        assert_eq!(rr.to_string(), "RR r3 f");
        let rej = ControlField::S {
            kind: SupervisoryKind::Rej,
            nr: seq(7, Modulus::Mod8),
            poll_final: PollFinal::Poll(Poll::NoPoll),
        };
        assert_eq!(rej.to_string(), "REJ r7");
        let sabm =
            ControlField::U { kind: UnnumberedKind::Sabm, poll_final: PollFinal::Poll(Poll::Poll) };
        assert_eq!(sabm.to_string(), "SABM p");
        let ua = ControlField::U {
            kind: UnnumberedKind::Ua,
            poll_final: PollFinal::Final(Final::NotFinal),
        };
        assert_eq!(ua.to_string(), "UA");
    }

    #[test]
    fn the_poll_and_final_bits_come_from_a_bit_and_the_command_bit() {
        assert_eq!(Poll::from_bit(true), Poll::Poll);
        assert_eq!(Poll::from_bit(false), Poll::NoPoll);
        assert_eq!(PollFinal::from_bit(true, true), PollFinal::Poll(Poll::Poll));
        assert_eq!(PollFinal::from_bit(false, true), PollFinal::Poll(Poll::NoPoll));
        assert_eq!(PollFinal::from_bit(true, false), PollFinal::Final(Final::Final));
        assert_eq!(PollFinal::from_bit(false, false), PollFinal::Final(Final::NotFinal));
    }

    #[test]
    fn the_pids_the_implementation_owns_name_their_owner() {
        assert_eq!(Pid::X25Plp.owner(), Some("ROSE"));
        assert_eq!(Pid::SegmentationFragment.owner(), Some("segmentation"));
        assert_eq!(Pid::FlexNet.owner(), None);
        assert_eq!(Pid::NetRom.owner(), Some("NET/ROM"));
        assert_eq!(Pid::NoLayer3.owner(), None);
        assert_eq!(Pid::ArpaInternet.owner(), None);
        assert_eq!(Pid::Other(0x42).owner(), None);
    }

    #[test]
    fn a_pid_is_its_byte() {
        assert_eq!(Pid::from(0xF0), Pid::NoLayer3);
        assert_eq!(Pid::from(0x42), Pid::Other(0x42));
        assert_eq!(u8::from(Pid::NetRom), 0xCF);
        assert_eq!(u8::from(Pid::Other(0x42)), 0x42);
    }
}

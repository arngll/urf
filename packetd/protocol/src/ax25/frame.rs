//! AX.25 frame types: full-frame parsing/encoding and field types.
//!
//! `Frame` parses raw bytes (after HDLC deframing and FCS verification) into
//! structured fields: address chain, control, optional PID, optional info.
//! `ControlField` models the three frame classes (I, S, U) from one byte
//! (mod-8) or two (mod-128, future).  `Pid` models the protocol-identifier.
//!
//! All decoding follows AX.25 v2.2 spec sections 3.12 (address field),
//! figures 4.1a/4.1b (control field), figure 4.4 (U frame encodings),
//! and figure 3.2 (PID definitions).  Bit 0 is the LSB — first bit transmitted.
//!
//! Design: [architecture](../../../docs/design/ax25-netrom-architecture.md)

use bitfield_struct::bitfield;

use bytes::Bytes;

use winnow::combinator::peek;
use winnow::error::{FromExternalError, ParserError};
use winnow::prelude::*;
use winnow::{binary, token};

use crate::station::{self, WireId};
use crate::wire::{self, Input};

// ---------------------------------------------------------------------------
// ControlDecodeError
// ---------------------------------------------------------------------------

/// Error returned when a byte cannot be decoded as a valid `ControlField`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ControlDecodeError {
    /// The M-bits in a U frame do not match any known frame type.
    #[error("unknown U-frame control byte: 0x{0:02X}")]
    UnknownUFrame(u8),
}

// ---------------------------------------------------------------------------
// Seq
// ---------------------------------------------------------------------------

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

/// The P bit on a command frame: are we demanding a response?
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Poll {
    /// P=1: demanding a response with F=1.
    Poll,
    /// P=0: no response demanded.
    NoPoll,
}

impl Poll {
    pub(crate) fn is_set(self) -> bool {
        matches!(self, Self::Poll)
    }
}

/// The F bit on a response frame: are we answering a demand?
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Final {
    /// F=1: this is the response to a Poll.
    Final,
    /// F=0: unsolicited response.
    NotFinal,
}

impl Final {
    pub(crate) fn is_set(self) -> bool {
        matches!(self, Self::Final)
    }

    /// Convert a raw P/F bit (e.g. from an incoming frame) to Final.
    pub(crate) fn from_bit(set: bool) -> Self {
        if set { Self::Final } else { Self::NotFinal }
    }
}

/// The P/F bit, typed by command/response context.
///
/// Preserves the semantic distinction between Poll (command) and
/// Final (response) that the raw bool erases.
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

    /// Build from a raw bool and command/response context.
    pub(crate) fn from_bit(set: bool, cr: CommandResponse) -> Self {
        match cr {
            CommandResponse::Command | CommandResponse::OldVersion => {
                Self::Poll(if set { Poll::Poll } else { Poll::NoPoll })
            }
            CommandResponse::Response => Self::Final(Final::from_bit(set)),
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::Display)]
#[strum(serialize_all = "UPPERCASE")]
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

/// A control field on the wire: one byte, or two for an I or S frame
/// at modulo 128.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlBytes {
    /// At modulo 8, or a U frame.
    One(u8),
    /// An I or S frame at modulo 128.
    Two([u8; 2]),
}

impl ControlBytes {
    /// The bytes.
    pub fn as_bytes(&self) -> &[u8] {
        match self {
            Self::One(byte) => std::slice::from_ref(byte),
            Self::Two(bytes) => bytes,
        }
    }
}

/// Mask that strips the P/F bit (bit 4) from a U-frame byte, leaving only
/// the type-determining bits (bits 7–5, 3–2, 1–0).
const U_TYPE_MASK: u8 = 0b1110_1111;

/// Map 2-bit SS code to supervisory frame kind.
fn supervisory_from_ss(ss: u8) -> SupervisoryKind {
    match ss {
        0b00 => SupervisoryKind::Rr,
        0b01 => SupervisoryKind::Rnr,
        0b10 => SupervisoryKind::Rej,
        0b11 => SupervisoryKind::Srej,
        _ => unreachable!("SS is 2 bits"),
    }
}

/// Map supervisory frame kind to 2-bit SS code.
fn ss_from_supervisory(kind: SupervisoryKind) -> u8 {
    match kind {
        SupervisoryKind::Rr => 0b00,
        SupervisoryKind::Rnr => 0b01,
        SupervisoryKind::Rej => 0b10,
        SupervisoryKind::Srej => 0b11,
    }
}

// ---------------------------------------------------------------------------
// Control field bitfield types
// ---------------------------------------------------------------------------

/// Mod-8 I-frame control byte: `[N(R):3][P:1][N(S):3][0:1]`.
#[bitfield(u8)]
#[derive(PartialEq, Eq)]
pub(crate) struct IControlMod8 {
    #[bits(1)]
    pub i_marker: u8, // bit 0 = 0 for I-frame
    #[bits(3)]
    pub ns: u8, // bits 1-3: send sequence
    pub poll: bool, // bit 4: poll
    #[bits(3)]
    pub nr: u8, // bits 5-7: receive sequence
}

/// Mod-8 S-frame control byte: `[N(R):3][P/F:1][SS:2][01:2]`.
#[bitfield(u8)]
#[derive(PartialEq, Eq)]
pub(crate) struct SControlMod8 {
    #[bits(2)]
    pub s_marker: u8, // bits 0-1 = 01 for S-frame
    #[bits(2)]
    pub ss: u8, // bits 2-3: supervisory kind
    pub poll_final: bool, // bit 4: poll/final
    #[bits(3)]
    pub nr: u8, // bits 5-7: receive sequence
}

/// Mod-128 I-frame control field byte 0: `[N(S):7][0:1]`.
#[bitfield(u8)]
#[derive(PartialEq, Eq)]
pub(crate) struct IControlMod128B0 {
    #[bits(1)]
    pub i_marker: u8, // bit 0 = 0 for I-frame
    #[bits(7)]
    pub ns: u8, // bits 1-7: send sequence
}

/// Mod-128 I/S-frame control field byte 1: `[N(R):7][P/F:1]`.
#[bitfield(u8)]
#[derive(PartialEq, Eq)]
pub(crate) struct ControlMod128B1 {
    pub poll_final: bool, // bit 0: poll/final
    #[bits(7)]
    pub nr: u8, // bits 1-7: receive sequence
}

/// Mod-128 S-frame control field byte 0: `[0:4][SS:2][01:2]`.
#[bitfield(u8)]
#[derive(PartialEq, Eq)]
pub(crate) struct SControlMod128B0 {
    #[bits(2)]
    pub s_marker: u8, // bits 0-1 = 01
    #[bits(2)]
    pub ss: u8, // bits 2-3: supervisory kind
    #[bits(4)]
    __: u8, // bits 4-7: unused
}

impl ControlField {
    /// Decode a single byte as a mod-8 control field.
    pub(crate) fn decode_mod8(byte: u8, cr: CommandResponse) -> Result<Self, ControlDecodeError> {
        if byte & 0x01 == 0 {
            // I frame: bit 0 = 0.
            let ctl = IControlMod8::from_bits(byte);
            debug_assert_eq!(ctl.i_marker(), 0);
            let ns = Seq {
                value: ctl.ns(),
                modulus: Modulus::Mod8,
            };
            let nr = Seq {
                value: ctl.nr(),
                modulus: Modulus::Mod8,
            };
            let poll = if ctl.poll() { Poll::Poll } else { Poll::NoPoll };
            Ok(ControlField::I { ns, nr, poll })
        } else if byte & 0x03 == 0x01 {
            // S frame: bits 0-1 = 01.
            let ctl = SControlMod8::from_bits(byte);
            debug_assert_eq!(ctl.s_marker(), 1);
            let kind = supervisory_from_ss(ctl.ss());
            let nr = Seq {
                value: ctl.nr(),
                modulus: Modulus::Mod8,
            };
            Ok(ControlField::S {
                kind,
                nr,
                poll_final: PollFinal::from_bit(ctl.poll_final(), cr),
            })
        } else {
            // U frame: bits 0-1 = 11.  M-bits are scattered, use lookup.
            let pf_bit = (byte >> 4) & 1 == 1;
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
                _ => return Err(ControlDecodeError::UnknownUFrame(byte)),
            };
            Ok(ControlField::U {
                kind,
                poll_final: PollFinal::from_bit(pf_bit, cr),
            })
        }
    }

    /// The bytes on the wire: two for an I or S frame at modulo 128,
    /// whose sequence numbers are seven bits wide, and one otherwise.
    /// A U frame has no sequence numbers and is one byte at either
    /// modulus.
    pub fn encode(&self) -> ControlBytes {
        match self {
            ControlField::I { ns, nr, poll } => match ns.modulus() {
                Modulus::Mod8 => ControlBytes::One(
                    IControlMod8::new()
                        .with_ns(ns.value)
                        .with_poll(poll.is_set())
                        .with_nr(nr.value)
                        .into_bits(),
                ),
                Modulus::Mod128 => ControlBytes::Two([
                    IControlMod128B0::new().with_ns(ns.value).into_bits(),
                    ControlMod128B1::new()
                        .with_poll_final(poll.is_set())
                        .with_nr(nr.value)
                        .into_bits(),
                ]),
            },
            ControlField::S {
                kind,
                nr,
                poll_final,
            } => match nr.modulus() {
                Modulus::Mod8 => ControlBytes::One(
                    SControlMod8::new()
                        .with_s_marker(1)
                        .with_ss(ss_from_supervisory(*kind))
                        .with_poll_final(poll_final.is_set())
                        .with_nr(nr.value)
                        .into_bits(),
                ),
                Modulus::Mod128 => ControlBytes::Two([
                    SControlMod128B0::new()
                        .with_s_marker(1)
                        .with_ss(ss_from_supervisory(*kind))
                        .into_bits(),
                    ControlMod128B1::new()
                        .with_poll_final(poll_final.is_set())
                        .with_nr(nr.value)
                        .into_bits(),
                ]),
            },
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
                ControlBytes::One(if poll_final.is_set() {
                    base | 0x10
                } else {
                    base
                })
            }
        }
    }

    /// Decode two bytes as a mod-128 control field.
    ///
    /// U-frames are always 1 byte — use `decode_mod8` for those.
    pub(crate) fn decode_mod128(
        bytes: [u8; 2],
        cr: CommandResponse,
    ) -> Result<Self, ControlDecodeError> {
        if bytes[0] & 0x01 == 0 {
            // I frame.
            let b0 = IControlMod128B0::from_bits(bytes[0]);
            debug_assert_eq!(b0.i_marker(), 0);
            let b1 = ControlMod128B1::from_bits(bytes[1]);
            let ns = Seq {
                value: b0.ns(),
                modulus: Modulus::Mod128,
            };
            let nr = Seq {
                value: b1.nr(),
                modulus: Modulus::Mod128,
            };
            let poll = if b1.poll_final() {
                Poll::Poll
            } else {
                Poll::NoPoll
            };
            Ok(ControlField::I { ns, nr, poll })
        } else if bytes[0] & 0x03 == 0x01 {
            // S frame.
            let b0 = SControlMod128B0::from_bits(bytes[0]);
            debug_assert_eq!(b0.s_marker(), 1);
            let b1 = ControlMod128B1::from_bits(bytes[1]);
            let kind = supervisory_from_ss(b0.ss());
            let nr = Seq {
                value: b1.nr(),
                modulus: Modulus::Mod128,
            };
            Ok(ControlField::S {
                kind,
                nr,
                poll_final: PollFinal::from_bit(b1.poll_final(), cr),
            })
        } else {
            // U-frames are 1 byte — decode byte 0 for robustness.
            Self::decode_mod8(bytes[0], cr)
        }
    }
}

// ---------------------------------------------------------------------------
// Pid
// ---------------------------------------------------------------------------

/// Protocol-identifier octet of I and UI frames (AX.25 spec figure 3.2).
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
    /// Last or only fragment of a compressed batch (0xF1).
    CompressedFinal,
    /// Intermediate compressed fragment (0xF2).
    CompressedMore,
    /// Escape — the next byte holds further layer-3 info (0xFF).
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
            0xF1 => Pid::CompressedFinal,
            0xF2 => Pid::CompressedMore,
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
            Pid::CompressedFinal => 0xF1,
            Pid::CompressedMore => 0xF2,
            Pid::Escape => 0xFF,
            Pid::Other(b) => b,
        }
    }
}

// ---------------------------------------------------------------------------
// Error
// ---------------------------------------------------------------------------

/// Error returned when raw bytes cannot be parsed as an AX.25 frame.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// Frame is too short to contain the minimum address + control fields
    /// (14 address bytes + 1 control byte = 15).
    #[error("frame too short: {0} bytes (minimum 15)")]
    TooShort(usize),
    /// An address subfield could not be decoded.
    #[error("address decode error: {0}")]
    Address(#[from] station::DecodeError),
    /// The extension bit was never set — the address chain has no terminator.
    #[error("address chain has no extension-bit terminator")]
    UnterminatedAddressChain,
    /// The control field byte could not be decoded.
    #[error("control field error: {0}")]
    Control(#[from] ControlDecodeError),
}

// ---------------------------------------------------------------------------
// CommandResponse
// ---------------------------------------------------------------------------

/// Command/response classification derived from the C bits in the destination
/// and source address subfields (AX.25 v2.2 section 6.1.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandResponse {
    /// Destination C=1, Source C=0: a command frame.
    Command,
    /// Destination C=0, Source C=1: a response frame.
    Response,
    /// Both C bits have the same value: pre-v2.0 or old-version compatibility.
    OldVersion,
}

// ---------------------------------------------------------------------------
// Frame
// ---------------------------------------------------------------------------

/// The address field of an AX.25 frame: whom it is for, whom it is
/// from, and the digipeaters between, in the order it visits them.
///
/// The addresses come first on the wire and read the same under
/// either modulus, so a [`Frame`] and an [`Addressed`] hold the same
/// path; what differs is how much of the rest has been read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Path {
    /// Destination address subfield.
    pub(crate) dst: WireId,
    /// Source address subfield.
    pub(crate) src: WireId,
    /// Digipeater address subfields (0–8 per spec, but we accept any count).
    pub(crate) digipeaters: Vec<WireId>,
}

impl Path {
    /// A command's path: dst C=1, src C=0, no digipeaters.
    pub(crate) fn command(dst: station::Id, src: station::Id) -> Self {
        Self {
            dst: WireId::new(dst, true),
            src: WireId::new(src, false),
            digipeaters: vec![],
        }
    }

    /// A response's path: dst C=0, src C=1, no digipeaters.
    pub(crate) fn response(dst: station::Id, src: station::Id) -> Self {
        Self {
            dst: WireId::new(dst, false),
            src: WireId::new(src, true),
            digipeaters: vec![],
        }
    }

    /// The address field: destination, source, digipeaters until the
    /// extension bit.  A chain that ends inside a digipeater is
    /// unterminated; a frame that ends inside the first two addresses
    /// is too short at its length.
    fn parser(input: &mut Input<'_>) -> Result<Self, Error> {
        let (dst, dst_ext) = WireId::parser::<Error>(input)?;
        if dst_ext {
            return Err(Error::TooShort(wire::whole(input)));
        }
        let (src, mut last) = WireId::parser::<Error>(input)?;
        let mut digipeaters = Vec::new();
        while !last {
            let (digi, ext) = WireId::parser::<Error>(input).map_err(|e| match e {
                Error::TooShort(_) => Error::UnterminatedAddressChain,
                other => other,
            })?;
            digipeaters.push(digi);
            last = ext;
        }
        Ok(Self {
            dst,
            src,
            digipeaters,
        })
    }

    /// How many bytes [`encode`](Self::encode) gives.
    fn encoded_len(&self) -> usize {
        (2 + self.digipeaters.len()) * 7
    }

    /// The address field as it goes on the wire: the extension bit
    /// set on the last address only.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.encoded_len());
        out.extend_from_slice(&self.dst.encode(false));
        out.extend_from_slice(&self.src.encode(self.digipeaters.is_empty()));
        for (i, digi) in self.digipeaters.iter().enumerate() {
            out.extend_from_slice(&digi.encode(i + 1 == self.digipeaters.len()));
        }
        out
    }

    /// Destination station identity.
    pub fn dst_id(&self) -> &station::Id {
        &self.dst.id
    }

    /// Source station identity.
    pub fn src_id(&self) -> &station::Id {
        &self.src.id
    }

    /// The digipeaters, in order.
    pub fn digipeaters(&self) -> Vec<station::Id> {
        self.digipeaters.iter().map(|d| d.id).collect()
    }

    /// The digipeaters in order, each with whether it has repeated
    /// the frame.
    pub fn hops(&self) -> impl Iterator<Item = (station::Id, bool)> + '_ {
        self.digipeaters.iter().map(|d| (d.id, d.c_or_h))
    }

    /// Go by way of `via`, in the order given.
    ///
    /// Every hop is unrepeated: the H bit belongs to whoever repeats
    /// it.
    pub fn through(&mut self, via: &[station::Id]) {
        self.digipeaters = via.iter().map(|id| WireId::new(*id, false)).collect();
    }

    /// Whether every digipeater has repeated the frame, or there are
    /// none.
    pub fn complete(&self) -> bool {
        self.digipeaters.iter().all(|d| d.c_or_h)
    }

    /// Whether the frame reached here through a digipeater: some hop
    /// has been repeated.
    pub fn digipeated(&self) -> bool {
        self.digipeaters.iter().any(|d| d.c_or_h)
    }

    /// Mark the next hop repeated, if it is one of `our_ids`, and
    /// say which it was; `None` leaves the path as it was, and the
    /// frame is not ours to repeat.
    pub fn repeat(&mut self, our_ids: &[station::Id]) -> Option<station::Id> {
        let next = self.digipeaters.iter_mut().find(|d| !d.c_or_h)?;
        if !our_ids.contains(&next.id) {
            return None;
        }
        next.c_or_h = true;
        Some(next.id)
    }

    /// The command/response bit, read from the C bits of the addresses.
    pub fn command_response(&self) -> CommandResponse {
        match (self.dst.c_or_h, self.src.c_or_h) {
            (true, false) => CommandResponse::Command,
            (false, true) => CommandResponse::Response,
            _ => CommandResponse::OldVersion,
        }
    }

    /// Whether a DAMA master sent the frame, which its source address
    /// says: a master clears the low reserved bit of its SSID byte,
    /// where every other station sets both (ukza-aqi.23).
    pub fn from_dama_master(&self) -> bool {
        self.src.reserved & 0b01 == 0
    }
}

/// A parsed AX.25 frame.
///
/// The [`Path`] says whom it is for and from; the `control` field
/// identifies the frame class (I/S/U), and I and UI frames have a
/// `Pid` and optional info payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    /// The address field.
    pub(crate) path: Path,
    /// Control field (I, S, or U).
    pub(crate) control: ControlField,
    /// Protocol identifier (present for I and UI frames).
    pub(crate) pid: Option<Pid>,
    /// Information field (may be empty).
    pub(crate) info: Bytes,
}

impl Frame {
    /// The address field.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Address this frame through `via`, as [`Path::through`] does.
    pub fn through(&mut self, via: &[station::Id]) {
        self.path.through(via);
    }

    /// Parse raw bytes (after HDLC deframing) as a mod-8 frame.
    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        Self::parse_with_modulus(bytes, Modulus::Mod8)
    }

    /// Parse raw bytes with a specific modulus for the control field.
    pub fn parse_with_modulus(bytes: &[u8], modulus: Modulus) -> Result<Self, Error> {
        Addressed::parse(bytes)?
            .into_frame(modulus)
            .map_err(|e| match e {
                Error::TooShort(_) => Error::TooShort(bytes.len()),
                other => other,
            })
    }

    /// Encode the frame back to bytes.
    pub fn encode(&self) -> Bytes {
        let mut out = Vec::with_capacity(self.path.encoded_len() + 2 + self.info.len());
        out.extend_from_slice(&self.path.encode());
        out.extend_from_slice(self.control.encode().as_bytes());
        if let Some(pid) = self.pid {
            out.push(pid.to_byte());
        }
        out.extend_from_slice(&self.info);

        out.into()
    }

    /// The command/response classification, from the addresses' C bits.
    pub fn command_response(&self) -> CommandResponse {
        self.path.command_response()
    }

    /// Whether a DAMA master sent this frame: what its source address
    /// says (ukza-aqi.23).
    pub fn from_dama_master(&self) -> bool {
        self.path.from_dama_master()
    }

    /// Whether the frame is a poll: a command with P set, which is
    /// what a DAMA master gives a station its turn with, and what any
    /// station answers at once (ukza-aqi.23).
    pub fn is_poll(&self) -> bool {
        if self.command_response() != CommandResponse::Command {
            return false;
        }
        match self.control {
            ControlField::I { poll, .. } => poll == Poll::Poll,
            ControlField::S {
                poll_final: PollFinal::Poll(poll),
                ..
            }
            | ControlField::U {
                poll_final: PollFinal::Poll(poll),
                ..
            } => poll == Poll::Poll,
            ControlField::S { .. } | ControlField::U { .. } => false,
        }
    }

    /// The same frame, as a DAMA master sends it: its source address
    /// says so (ukza-aqi.23).
    #[must_use]
    pub fn as_dama_master(mut self) -> Self {
        self.path.src.reserved &= !0b01;
        self
    }

    /// Build a command U-frame (dst C=1, src C=0).
    pub fn command_u(dst: station::Id, src: station::Id, kind: UnnumberedKind, poll: Poll) -> Self {
        Self {
            path: Path::command(dst, src),
            control: ControlField::U {
                kind,
                poll_final: PollFinal::Poll(poll),
            },
            pid: None,
            info: Bytes::new(),
        }
    }

    /// Build a response U-frame (dst C=0, src C=1).
    pub fn response_u(
        dst: station::Id,
        src: station::Id,
        kind: UnnumberedKind,
        final_bit: Final,
    ) -> Self {
        Self {
            path: Path::response(dst, src),
            control: ControlField::U {
                kind,
                poll_final: PollFinal::Final(final_bit),
            },
            pid: None,
            info: Bytes::new(),
        }
    }

    /// The P/F bit from the control field.
    pub fn poll_final(&self) -> bool {
        match self.control {
            ControlField::I { poll, .. } => poll.is_set(),
            ControlField::S { poll_final, .. } | ControlField::U { poll_final, .. } => {
                poll_final.is_set()
            }
        }
    }

    /// Build a command I-frame (dst C=1, src C=0).
    pub fn command_i(
        dst: station::Id,
        src: station::Id,
        ns: Seq,
        nr: Seq,
        poll: Poll,
        pid: Pid,
        info: Bytes,
    ) -> Self {
        debug_assert_eq!(ns.modulus(), nr.modulus());
        Self {
            path: Path::command(dst, src),
            control: ControlField::I { ns, nr, poll },
            pid: Some(pid),
            info,
        }
    }

    /// Build a response S-frame (dst C=0, src C=1).
    pub fn response_s(
        dst: station::Id,
        src: station::Id,
        kind: SupervisoryKind,
        nr: Seq,
        final_bit: Final,
    ) -> Self {
        Self {
            path: Path::response(dst, src),
            control: ControlField::S {
                kind,
                nr,
                poll_final: PollFinal::Final(final_bit),
            },
            pid: None,
            info: Bytes::new(),
        }
    }

    /// Build a command S-frame (dst C=1, src C=0).
    pub fn command_s(
        dst: station::Id,
        src: station::Id,
        kind: SupervisoryKind,
        nr: Seq,
        poll: Poll,
    ) -> Self {
        Self {
            path: Path::command(dst, src),
            control: ControlField::S {
                kind,
                nr,
                poll_final: PollFinal::Poll(poll),
            },
            pid: None,
            info: Bytes::new(),
        }
    }

    /// Destination station identity.
    pub fn dst_id(&self) -> &station::Id {
        self.path.dst_id()
    }

    /// Source station identity.
    pub fn src_id(&self) -> &station::Id {
        self.path.src_id()
    }

    /// The control field.
    pub fn control(&self) -> &ControlField {
        &self.control
    }

    /// The PID, on an I or UI frame.
    pub fn pid(&self) -> Option<Pid> {
        self.pid
    }

    /// The information field payload.
    pub fn info(&self) -> &Bytes {
        &self.info
    }

    /// A UI frame: `info` under `pid`, from `src` to `dst` by way of
    /// `via`, as a datagram goes.
    pub fn ui(
        dst: station::Id,
        src: station::Id,
        via: &[station::Id],
        pid: Pid,
        info: &[u8],
    ) -> Self {
        let mut frame =
            Self::command_u(dst, src, UnnumberedKind::Ui, Poll::NoPoll).with_digipeaters(via);
        frame.pid = Some(pid);
        frame.info = Bytes::copy_from_slice(info);
        frame
    }

    /// The digipeaters, in order.
    pub fn digipeaters(&self) -> Vec<station::Id> {
        self.path.digipeaters()
    }

    /// This frame, by way of `via`, as [`Path::through`] has it.
    #[must_use]
    pub fn with_digipeaters(mut self, via: &[station::Id]) -> Self {
        self.through(via);
        self
    }

    /// Whether the digipeater path is fully traversed.
    pub fn path_complete(&self) -> bool {
        self.path.complete()
    }
}

// ---------------------------------------------------------------------------
// Parsing
// ---------------------------------------------------------------------------

impl<'a> ParserError<Input<'a>> for Error {
    type Inner = Self;

    /// Reached only when a byte of the frame is wanted and none is
    /// left: the frame is this long.
    fn from_input(input: &Input<'a>) -> Self {
        Self::TooShort(wire::whole(input))
    }

    fn into_inner(self) -> Result<Self, Self> {
        Ok(self)
    }
}

impl<'a> FromExternalError<Input<'a>, station::DecodeError> for Error {
    fn from_external_error(_: &Input<'a>, error: station::DecodeError) -> Self {
        Self::Address(error)
    }
}

/// The control field: one byte for a U frame under either modulus,
/// one or two for an I or S frame as `modulus` says.
fn control(
    input: &mut Input<'_>,
    cr: CommandResponse,
    modulus: Modulus,
) -> Result<ControlField, Error> {
    let first = binary::u8::<_, Error>.parse_next(input)?;
    if first & 0x03 == 0x03 || modulus == Modulus::Mod8 {
        return Ok(ControlField::decode_mod8(first, cr)?);
    }
    let second = binary::u8::<_, Error>.parse_next(input)?;
    Ok(ControlField::decode_mod128([first, second], cr)?)
}

/// What follows the addresses: the control field, the PID an I or UI
/// frame carries, and the information.
fn body(
    input: &mut Input<'_>,
    cr: CommandResponse,
    modulus: Modulus,
) -> Result<(ControlField, Option<Pid>, Bytes), Error> {
    let control = control(input, cr, modulus)?;
    let has_pid = matches!(
        control,
        ControlField::I { .. }
            | ControlField::U {
                kind: UnnumberedKind::Ui,
                ..
            }
    );
    let pid = if has_pid && !input.is_empty() {
        Some(Pid::from_byte(binary::u8::<_, Error>.parse_next(input)?))
    } else {
        None
    };
    let info = Bytes::copy_from_slice(token::rest::<_, Error>.parse_next(input)?);
    Ok((control, pid, info))
}

/// An AX.25 frame parsed to its addresses, the rest held as it came.
///
/// The [`Path`] is all a switch may know of a frame before a link
/// claims it: whom it is for, whom it is from, which digipeaters it
/// has passed, and, since a U-frame's control field is one byte
/// under either modulus, whether it asks for a connection.  The width
/// of an I- or S-frame's control field is the link's negotiated
/// modulus, so it and everything after it stay bytes until
/// [`into_frame`](Self::into_frame).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Addressed {
    /// The address field.
    pub(crate) path: Path,
    /// The control field and everything after it, uninterpreted.
    /// Never empty.
    pub(crate) rest: Bytes,
}

impl Addressed {
    /// Parse the addresses of `bytes` and keep the rest.
    ///
    /// Rejects what [`Frame::parse`] rejected before the rest was
    /// left alone: too few bytes for two addresses and a control
    /// byte, a bad address, and a U-frame of a kind this crate does
    /// not know.  Telling AX.25 from ARNGLL rests on this.
    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        Self::parser(&mut Input::new(bytes))
    }

    /// The addresses, then the rest as it came.
    fn parser(input: &mut Input<'_>) -> Result<Self, Error> {
        // Two addresses and a control byte, before any is read: less
        // is too short, not a bad address.
        if input.len() < 15 {
            return Err(Error::TooShort(wire::whole(input)));
        }
        let path = Path::parser(input)?;
        let first = peek(binary::u8::<_, Error>).parse_next(input)?;
        let rest = token::rest::<_, Error>.parse_next(input)?;
        let addressed = Self {
            path,
            rest: Bytes::copy_from_slice(rest),
        };
        if first & 0x03 == 0x03 {
            ControlField::decode_mod8(first, addressed.command_response())?;
        }
        Ok(addressed)
    }

    /// The address field.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Destination station identity.
    pub fn dst_id(&self) -> &station::Id {
        self.path.dst_id()
    }

    /// Source station identity.
    pub fn src_id(&self) -> &station::Id {
        self.path.src_id()
    }

    /// Whether the digipeater path is fully traversed.
    pub fn path_complete(&self) -> bool {
        self.path.complete()
    }

    /// Whether the frame reached here through a digipeater: some hop
    /// has been repeated.
    pub fn digipeated(&self) -> bool {
        self.path.digipeated()
    }

    /// The digipeaters, in order.
    pub fn digipeaters(&self) -> Vec<station::Id> {
        self.path.digipeaters()
    }

    /// The command/response classification, from the addresses' C bits.
    pub fn command_response(&self) -> CommandResponse {
        self.path.command_response()
    }

    /// Whether a DAMA master sent this frame: what its source address
    /// says (ukza-aqi.23).
    pub fn from_dama_master(&self) -> bool {
        self.path.from_dama_master()
    }

    /// Repeat this frame, if its next hop is one of `our_ids`: the
    /// hop is marked repeated and named, and the rest goes out as it
    /// came.  `None` is a frame that is not ours to repeat, left as
    /// it was.  A digipeater's business ends at the addresses, so
    /// this is [`Path::repeat`] on a frame parsed no further.
    pub fn digipeat(&mut self, our_ids: &[station::Id]) -> Option<station::Id> {
        self.path.repeat(our_ids)
    }

    /// The kind of U-frame this is, if it is one.
    ///
    /// A U-frame's control field is one byte under either modulus, so
    /// this is known before any link claims the frame.
    pub fn unnumbered(&self) -> Option<UnnumberedKind> {
        let first = *self.rest.first()?;
        if first & 0x03 != 0x03 {
            return None;
        }
        match ControlField::decode_mod8(first, self.command_response()) {
            Ok(ControlField::U { kind, .. }) => Some(kind),
            _ => None,
        }
    }

    /// Encode back to bytes: the addresses as they now are, then the
    /// rest as it came.
    pub fn encode(&self) -> Bytes {
        let mut out = self.path.encode();
        out.extend_from_slice(&self.rest);
        out.into()
    }

    /// Read the rest under the link's modulus, giving the whole frame.
    pub fn into_frame(self, modulus: Modulus) -> Result<Frame, Error> {
        let cr = self.command_response();
        let (control, pid, info) = body(&mut Input::new(&self.rest), cr, modulus)?;
        Ok(Frame {
            path: self.path,
            control,
            pid,
            info,
        })
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// Shorthand for mod-8 sequence numbers in tests.
    fn s8(v: u8) -> Seq {
        Seq::new(v, Modulus::Mod8).unwrap()
    }

    /// Shorthand for mod-128 sequence numbers in tests.
    fn s128(v: u8) -> Seq {
        Seq::new(v, Modulus::Mod128).unwrap()
    }

    // --- ControlField decode (mod-8) spec vectors ---

    // 0x3E = 0b00111110
    // Bit 0 = 0 → I frame.
    // Bits 1–3 (N(S)) = 0b111 = 7.
    // Bit 4 (P) = 1.
    // Bits 5–7 (N(R)) = 0b001 = 1.
    #[test]
    fn decode_i_frame_0x3e() {
        assert_eq!(
            ControlField::decode_mod8(0x3E, CommandResponse::Command),
            Ok(ControlField::I {
                ns: s8(7),
                nr: s8(1),
                poll: Poll::Poll
            })
        );
    }

    // 0x01 = 0b00000001: S/RR, nr=0, P/F=false.
    #[test]
    fn decode_s_rr_0x01() {
        assert_eq!(
            ControlField::decode_mod8(0x01, CommandResponse::Command),
            Ok(ControlField::S {
                kind: SupervisoryKind::Rr,
                nr: s8(0),
                poll_final: PollFinal::Poll(Poll::NoPoll),
            })
        );
    }

    // 0x05 = 0b00000101: S/RNR (bits 2-3 = 01), nr=0, P/F=false.
    #[test]
    fn decode_s_rnr_0x05() {
        assert_eq!(
            ControlField::decode_mod8(0x05, CommandResponse::Command),
            Ok(ControlField::S {
                kind: SupervisoryKind::Rnr,
                nr: s8(0),
                poll_final: PollFinal::Poll(Poll::NoPoll),
            })
        );
    }

    // 0x09 = 0b00001001: S/REJ (bits 2-3 = 10), nr=0, P/F=false.
    #[test]
    fn decode_s_rej_0x09() {
        assert_eq!(
            ControlField::decode_mod8(0x09, CommandResponse::Command),
            Ok(ControlField::S {
                kind: SupervisoryKind::Rej,
                nr: s8(0),
                poll_final: PollFinal::Poll(Poll::NoPoll),
            })
        );
    }

    // 0x0D = 0b00001101: S/SREJ (bits 2-3 = 11), nr=0, P/F=false.
    #[test]
    fn decode_s_srej_0x0d() {
        assert_eq!(
            ControlField::decode_mod8(0x0D, CommandResponse::Command),
            Ok(ControlField::S {
                kind: SupervisoryKind::Srej,
                nr: s8(0),
                poll_final: PollFinal::Poll(Poll::NoPoll),
            })
        );
    }

    // 0x2F: SABM, P/F=false.
    #[test]
    fn decode_u_sabm_0x2f() {
        assert_eq!(
            ControlField::decode_mod8(0x2F, CommandResponse::Command),
            Ok(ControlField::U {
                kind: UnnumberedKind::Sabm,
                poll_final: PollFinal::Poll(Poll::NoPoll),
            })
        );
    }

    // 0x3F: SABM, P/F=true (bit 4 set on 0x2F).
    #[test]
    fn decode_u_sabm_with_poll_0x3f() {
        assert_eq!(
            ControlField::decode_mod8(0x3F, CommandResponse::Command),
            Ok(ControlField::U {
                kind: UnnumberedKind::Sabm,
                poll_final: PollFinal::Poll(Poll::Poll),
            })
        );
    }

    // 0x6F: SABME, P/F=false.
    #[test]
    fn decode_u_sabme_0x6f() {
        assert_eq!(
            ControlField::decode_mod8(0x6F, CommandResponse::Command),
            Ok(ControlField::U {
                kind: UnnumberedKind::Sabme,
                poll_final: PollFinal::Poll(Poll::NoPoll),
            })
        );
    }

    // 0x7F: SABME, P/F=true.
    #[test]
    fn decode_u_sabme_with_poll_0x7f() {
        assert_eq!(
            ControlField::decode_mod8(0x7F, CommandResponse::Command),
            Ok(ControlField::U {
                kind: UnnumberedKind::Sabme,
                poll_final: PollFinal::Poll(Poll::Poll),
            })
        );
    }

    // 0x43: DISC, P/F=false.
    #[test]
    fn decode_u_disc_0x43() {
        assert_eq!(
            ControlField::decode_mod8(0x43, CommandResponse::Command),
            Ok(ControlField::U {
                kind: UnnumberedKind::Disc,
                poll_final: PollFinal::Poll(Poll::NoPoll),
            })
        );
    }

    // 0x53: DISC, P/F=true.
    #[test]
    fn decode_u_disc_with_poll_0x53() {
        assert_eq!(
            ControlField::decode_mod8(0x53, CommandResponse::Command),
            Ok(ControlField::U {
                kind: UnnumberedKind::Disc,
                poll_final: PollFinal::Poll(Poll::Poll),
            })
        );
    }

    // 0x0F: DM, P/F=false.
    #[test]
    fn decode_u_dm_0x0f() {
        assert_eq!(
            ControlField::decode_mod8(0x0F, CommandResponse::Command),
            Ok(ControlField::U {
                kind: UnnumberedKind::Dm,
                poll_final: PollFinal::Poll(Poll::NoPoll),
            })
        );
    }

    // 0x1F: DM, P/F=true.
    #[test]
    fn decode_u_dm_with_final_0x1f() {
        assert_eq!(
            ControlField::decode_mod8(0x1F, CommandResponse::Command),
            Ok(ControlField::U {
                kind: UnnumberedKind::Dm,
                poll_final: PollFinal::Poll(Poll::Poll),
            })
        );
    }

    // 0x63: UA, P/F=false.
    #[test]
    fn decode_u_ua_0x63() {
        assert_eq!(
            ControlField::decode_mod8(0x63, CommandResponse::Command),
            Ok(ControlField::U {
                kind: UnnumberedKind::Ua,
                poll_final: PollFinal::Poll(Poll::NoPoll),
            })
        );
    }

    // 0x73: UA, P/F=true.
    #[test]
    fn decode_u_ua_with_final_0x73() {
        assert_eq!(
            ControlField::decode_mod8(0x73, CommandResponse::Command),
            Ok(ControlField::U {
                kind: UnnumberedKind::Ua,
                poll_final: PollFinal::Poll(Poll::Poll),
            })
        );
    }

    // 0x03: UI, P/F=false.
    #[test]
    fn decode_u_ui_0x03() {
        assert_eq!(
            ControlField::decode_mod8(0x03, CommandResponse::Command),
            Ok(ControlField::U {
                kind: UnnumberedKind::Ui,
                poll_final: PollFinal::Poll(Poll::NoPoll),
            })
        );
    }

    // 0xAF: XID, P/F=false.
    #[test]
    fn decode_u_xid_0xaf() {
        assert_eq!(
            ControlField::decode_mod8(0xAF, CommandResponse::Command),
            Ok(ControlField::U {
                kind: UnnumberedKind::Xid,
                poll_final: PollFinal::Poll(Poll::NoPoll),
            })
        );
    }

    // 0xBF: XID, P/F=true.
    #[test]
    fn decode_u_xid_with_poll_0xbf() {
        assert_eq!(
            ControlField::decode_mod8(0xBF, CommandResponse::Command),
            Ok(ControlField::U {
                kind: UnnumberedKind::Xid,
                poll_final: PollFinal::Poll(Poll::Poll),
            })
        );
    }

    // 0xE3: TEST, P/F=false.
    #[test]
    fn decode_u_test_0xe3() {
        assert_eq!(
            ControlField::decode_mod8(0xE3, CommandResponse::Command),
            Ok(ControlField::U {
                kind: UnnumberedKind::Test,
                poll_final: PollFinal::Poll(Poll::NoPoll),
            })
        );
    }

    // 0xF3: TEST, P/F=true.
    #[test]
    fn decode_u_test_with_poll_0xf3() {
        assert_eq!(
            ControlField::decode_mod8(0xF3, CommandResponse::Command),
            Ok(ControlField::U {
                kind: UnnumberedKind::Test,
                poll_final: PollFinal::Poll(Poll::Poll),
            })
        );
    }

    // 0x87: FRMR, P/F=false.
    #[test]
    fn decode_u_frmr_0x87() {
        assert_eq!(
            ControlField::decode_mod8(0x87, CommandResponse::Command),
            Ok(ControlField::U {
                kind: UnnumberedKind::Frmr,
                poll_final: PollFinal::Poll(Poll::NoPoll),
            })
        );
    }

    // 0x97: FRMR, P/F=true.
    #[test]
    fn decode_u_frmr_with_final_0x97() {
        assert_eq!(
            ControlField::decode_mod8(0x97, CommandResponse::Command),
            Ok(ControlField::U {
                kind: UnnumberedKind::Frmr,
                poll_final: PollFinal::Poll(Poll::Poll),
            })
        );
    }

    // --- ControlField encode (mod-8): roundtrip decode→encode == original byte ---

    fn roundtrip(byte: u8) {
        let cf =
            ControlField::decode_mod8(byte, CommandResponse::Command).expect("valid test byte");
        assert_eq!(
            cf.encode(),
            ControlBytes::One(byte),
            "roundtrip failed for 0x{byte:02X}"
        );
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
            (0xF1, Pid::CompressedFinal),
            (0xF2, Pid::CompressedMore),
            (0xFF, Pid::Escape),
        ];
        for (byte, expected) in named {
            assert_eq!(Pid::from_byte(byte), expected, "decode 0x{byte:02X}");
            assert_eq!(expected.to_byte(), byte, "encode 0x{byte:02X}");
        }
    }

    // =========================================================================
    // Frame tests — spec vectors from AX.25 v2.2 figures 3.4 and 3.8
    // =========================================================================

    // Wire encoding (verified by passing WireId tests in station.rs):
    //   NJ7P-0 dest (C=1, ext=0): 9C 94 6E A0 40 40 E0
    //   N7LEM-0 src  (C=0, ext=1): 9C 6E 98 8A 9A 40 61

    // Figure 3.4: N7LEM → NJ7P, I frame, N(S)=7, N(R)=1, P=1, PID=F0, no info.
    // Wire: dest(7) + src(7) + control(1) + PID(1) = 16 bytes.
    const FIG34: [u8; 16] = [
        0x9C, 0x94, 0x6E, 0xA0, 0x40, 0x40, 0xE0, // dest NJ7P-0, C=1, ext=0
        0x9C, 0x6E, 0x98, 0x8A, 0x9A, 0x40, 0x61, // src  N7LEM-0, C=0, ext=1
        0x3E, // control: I, N(S)=7, N(R)=1, P=1
        0xF0, // PID: No Layer 3
    ];

    // Figure 3.8: same frame with digipeater N7OO-1 (H=1).
    // Source ext bit changes to 0 (not last); digi has ext=1 (last).
    // N7OO-1 digi (H=1, reserved=11, SSID=1, ext=1):
    //   'N'<<1=9C '7'<<1=6E 'O'<<1=9E 'O'<<1=9E ' '<<1=40 ' '<<1=40
    //   SSID byte: H=1 | reserved=11 | SSID=0001 | ext=1 = 0xE3
    const FIG38: [u8; 23] = [
        0x9C, 0x94, 0x6E, 0xA0, 0x40, 0x40, 0xE0, // dest NJ7P-0, C=1, ext=0
        0x9C, 0x6E, 0x98, 0x8A, 0x9A, 0x40, 0x60, // src  N7LEM-0, C=0, ext=0
        0x9C, 0x6E, 0x9E, 0x9E, 0x40, 0x40, 0xE3, // digi N7OO-1, H=1, ext=1
        0x3E, // control: I, N(S)=7, N(R)=1, P=1
        0xF0, // PID: No Layer 3
    ];

    #[test]
    fn a_frame_a_dama_master_sent_says_so_in_its_source_address() {
        // A DAMA master clears the low reserved bit of its source
        // SSID byte, where every other station sets both.
        let mut master = FIG34;
        master[13] &= !0x20;
        assert!(Frame::parse(&master).unwrap().from_dama_master());
        assert!(Addressed::parse(&master).unwrap().from_dama_master());
        assert!(!Frame::parse(&FIG34).unwrap().from_dama_master());
        assert!(!Addressed::parse(&FIG34).unwrap().from_dama_master());

        // What we send never claims to be a master's.
        let ours = Frame::ui(
            station::Id::try_from("NJ7P").unwrap(),
            station::Id::try_from("N7LEM").unwrap(),
            &[],
            Pid::NoLayer3,
            b"x",
        );
        assert!(!ours.from_dama_master());
        assert_eq!(ours.encode()[13] & 0x60, 0x60, "both reserved bits set");
    }

    // --- Frame::parse ---

    #[test]
    fn parse_fig34_no_digi() {
        let frame = Frame::parse(&FIG34).unwrap();
        assert_eq!(frame.path.dst.id, station::Id::try_from("NJ7P").unwrap());
        assert_eq!(frame.path.src.id, station::Id::try_from("N7LEM").unwrap());
        assert!(frame.path.digipeaters.is_empty());
        assert_eq!(
            frame.control,
            ControlField::I {
                ns: s8(7),
                nr: s8(1),
                poll: Poll::Poll,
            }
        );
        assert_eq!(frame.pid, Some(Pid::NoLayer3));
        assert!(frame.info.is_empty());
    }

    #[test]
    fn parse_fig34_c_bits() {
        let frame = Frame::parse(&FIG34).unwrap();
        assert!(frame.path.dst.c_or_h, "destination C bit must be 1");
        assert!(!frame.path.src.c_or_h, "source C bit must be 0");
    }

    #[test]
    fn parse_fig34_command_response() {
        let frame = Frame::parse(&FIG34).unwrap();
        assert_eq!(frame.command_response(), CommandResponse::Command);
    }

    #[test]
    fn parse_fig38_with_digi() {
        let frame = Frame::parse(&FIG38).unwrap();
        assert_eq!(frame.path.dst.id, station::Id::try_from("NJ7P").unwrap());
        assert_eq!(frame.path.src.id, station::Id::try_from("N7LEM").unwrap());
        assert_eq!(frame.path.digipeaters.len(), 1);
        assert_eq!(
            frame.path.digipeaters[0].id,
            station::Id::try_from("N7OO-1").unwrap()
        );
        assert!(
            frame.path.digipeaters[0].c_or_h,
            "digipeater H bit must be set"
        );
        assert_eq!(
            frame.control,
            ControlField::I {
                ns: s8(7),
                nr: s8(1),
                poll: Poll::Poll,
            }
        );
        assert_eq!(frame.pid, Some(Pid::NoLayer3));
        assert!(frame.info.is_empty());
    }

    // --- Frame::encode roundtrip ---

    #[test]
    fn roundtrip_fig34() {
        let frame = Frame::parse(&FIG34).unwrap();
        assert_eq!(frame.encode(), &FIG34[..]);
    }

    #[test]
    fn roundtrip_fig38() {
        let frame = Frame::parse(&FIG38).unwrap();
        assert_eq!(frame.encode(), &FIG38[..]);
    }

    // --- SABM frame (U frame, no PID, no info, minimum 15 bytes) ---

    const SABM_FRAME: [u8; 15] = [
        0x9C, 0x94, 0x6E, 0xA0, 0x40, 0x40, 0xE0, // dest NJ7P-0, C=1, ext=0
        0x9C, 0x6E, 0x98, 0x8A, 0x9A, 0x40, 0x61, // src  N7LEM-0, C=0, ext=1
        0x3F, // control: SABM, P=1
    ];

    #[test]
    fn parse_sabm_no_pid_no_info() {
        let frame = Frame::parse(&SABM_FRAME).unwrap();
        assert_eq!(
            frame.control,
            ControlField::U {
                kind: UnnumberedKind::Sabm,
                poll_final: PollFinal::Poll(Poll::Poll),
            }
        );
        assert_eq!(frame.pid, None);
        assert!(frame.info.is_empty());
    }

    #[test]
    fn roundtrip_sabm() {
        let frame = Frame::parse(&SABM_FRAME).unwrap();
        assert_eq!(frame.encode(), &SABM_FRAME[..]);
    }

    // --- UI frame with info payload ---

    const UI_HELLO: [u8; 21] = [
        0x9C, 0x94, 0x6E, 0xA0, 0x40, 0x40, 0xE0, // dest NJ7P-0, C=1, ext=0
        0x9C, 0x6E, 0x98, 0x8A, 0x9A, 0x40, 0x61, // src  N7LEM-0, C=0, ext=1
        0x03, // control: UI, P/F=0
        0xF0, // PID: No L3
        b'H', b'e', b'l', b'l', b'o',
    ];

    #[test]
    fn parse_ui_with_info() {
        let frame = Frame::parse(&UI_HELLO).unwrap();
        assert_eq!(
            frame.control,
            ControlField::U {
                kind: UnnumberedKind::Ui,
                poll_final: PollFinal::Poll(Poll::NoPoll),
            }
        );
        assert_eq!(frame.pid, Some(Pid::NoLayer3));
        assert_eq!(&frame.info[..], b"Hello");
    }

    #[test]
    fn roundtrip_ui_hello() {
        let frame = Frame::parse(&UI_HELLO).unwrap();
        assert_eq!(frame.encode(), &UI_HELLO[..]);
    }

    // --- CommandResponse ---

    #[test]
    fn command_response_response() {
        // Swap C bits: dst.C=0, src.C=1 → Response.
        let mut bytes = FIG34;
        bytes[6] = 0x60; // dest SSID byte: C=0, reserved=11, SSID=0, ext=0
        bytes[13] = 0xE1; // src SSID byte: C=1, reserved=11, SSID=0, ext=1
        let frame = Frame::parse(&bytes).unwrap();
        assert_eq!(frame.command_response(), CommandResponse::Response);
    }

    #[test]
    fn command_response_old_version() {
        // Both C=0 → OldVersion.
        let mut bytes = FIG34;
        bytes[6] = 0x60; // dest C=0
        bytes[13] = 0x61; // src C=0
        let frame = Frame::parse(&bytes).unwrap();
        assert_eq!(frame.command_response(), CommandResponse::OldVersion);
    }

    // --- Error cases ---

    #[test]
    fn parse_too_short() {
        assert_eq!(Frame::parse(&[0u8; 14]), Err(Error::TooShort(14)));
    }

    #[test]
    fn parse_empty() {
        assert_eq!(Frame::parse(&[]), Err(Error::TooShort(0)));
    }

    // --- S frame (no PID, no info) ---

    const RR_FRAME: [u8; 15] = [
        0x9C, 0x94, 0x6E, 0xA0, 0x40, 0x40, 0xE0, // dest NJ7P-0, C=1, ext=0
        0x9C, 0x6E, 0x98, 0x8A, 0x9A, 0x40, 0x61, // src  N7LEM-0, C=0, ext=1
        0x01, // control: S/RR, N(R)=0, P/F=0
    ];

    #[test]
    fn parse_s_frame_no_pid() {
        let frame = Frame::parse(&RR_FRAME).unwrap();
        assert_eq!(
            frame.control,
            ControlField::S {
                kind: SupervisoryKind::Rr,
                nr: s8(0),
                poll_final: PollFinal::Poll(Poll::NoPoll),
            }
        );
        assert_eq!(frame.pid, None, "S frames must not have PID");
        assert!(frame.info.is_empty());
    }

    #[test]
    fn roundtrip_rr() {
        let frame = Frame::parse(&RR_FRAME).unwrap();
        assert_eq!(frame.encode(), &RR_FRAME[..]);
    }

    // --- Seq arithmetic ---

    #[test]
    fn seq_next_mod8_wraps() {
        assert_eq!(s8(7).next(), s8(0));
    }

    #[test]
    fn seq_next_mod8_increments() {
        assert_eq!(s8(3).next(), s8(4));
    }

    #[test]
    fn seq_next_mod128_wraps() {
        assert_eq!(s128(127).next(), s128(0));
    }

    #[test]
    fn seq_in_window_simple() {
        // va=2, vs=5: N(R) in {2,3,4,5} are valid.
        assert!(s8(2).in_window(s8(2), s8(5)));
        assert!(s8(3).in_window(s8(2), s8(5)));
        assert!(s8(5).in_window(s8(2), s8(5)));
        assert!(!s8(6).in_window(s8(2), s8(5)));
        assert!(!s8(1).in_window(s8(2), s8(5)));
    }

    #[test]
    fn seq_in_window_wrapping() {
        // va=6, vs=2 (wrapped): valid N(R) = {6,7,0,1,2}.
        assert!(s8(6).in_window(s8(6), s8(2)));
        assert!(s8(7).in_window(s8(6), s8(2)));
        assert!(s8(0).in_window(s8(6), s8(2)));
        assert!(s8(2).in_window(s8(6), s8(2)));
        assert!(!s8(3).in_window(s8(6), s8(2)));
        assert!(!s8(5).in_window(s8(6), s8(2)));
    }

    #[test]
    fn seq_in_window_equal() {
        // va == vs: only N(R) == va is valid (empty window).
        assert!(s8(3).in_window(s8(3), s8(3)));
        assert!(!s8(4).in_window(s8(3), s8(3)));
    }

    // --- Modulus ---

    #[test]
    fn modulus_mod8_value_is_8() {
        assert_eq!(Modulus::Mod8.value(), 8);
    }

    #[test]
    fn modulus_mod128_value_is_128() {
        assert_eq!(Modulus::Mod128.value(), 128);
    }

    #[test]
    fn modulus_mod8_max_window_is_7() {
        assert_eq!(Modulus::Mod8.max_window(), 7);
    }

    #[test]
    fn modulus_mod128_max_window_is_127() {
        assert_eq!(Modulus::Mod128.max_window(), 127);
    }

    // --- Mod-128 control field ---

    #[test]
    fn decode_mod128_i_frame() {
        // N(S)=42, P=1, N(R)=99.
        // Byte 0: 42 << 1 = 84 (0x54), bit 0 = 0.
        // Byte 1: 99 << 1 | 1 = 199 (0xC7).
        let cf = ControlField::decode_mod128([0x54, 0xC7], CommandResponse::Command).unwrap();
        assert_eq!(
            cf,
            ControlField::I {
                ns: s128(42),
                nr: s128(99),
                poll: Poll::Poll,
            }
        );
    }

    #[test]
    fn decode_mod128_s_frame_rr() {
        // RR: SS=00, P/F=0, N(R)=50.
        // Byte 0: (00 << 2) | 01 = 0x01.
        // Byte 1: 50 << 1 | 0 = 100 (0x64).
        let cf = ControlField::decode_mod128([0x01, 0x64], CommandResponse::Command).unwrap();
        assert_eq!(
            cf,
            ControlField::S {
                kind: SupervisoryKind::Rr,
                nr: s128(50),
                poll_final: PollFinal::Poll(Poll::NoPoll),
            }
        );
    }

    #[test]
    fn encode_mod128_i_frame_roundtrip() {
        let cf = ControlField::I {
            ns: s128(42),
            nr: s128(99),
            poll: Poll::Poll,
        };
        let ControlBytes::Two(encoded) = cf.encode() else {
            panic!("two bytes at modulo 128");
        };
        let decoded = ControlField::decode_mod128(encoded, CommandResponse::Command).unwrap();
        assert_eq!(decoded, cf);
    }

    #[test]
    fn encode_mod128_s_frame_roundtrip() {
        let cf = ControlField::S {
            kind: SupervisoryKind::Srej,
            nr: s128(100),
            poll_final: PollFinal::Poll(Poll::Poll),
        };
        let ControlBytes::Two(encoded) = cf.encode() else {
            panic!("two bytes at modulo 128");
        };
        let decoded = ControlField::decode_mod128(encoded, CommandResponse::Command).unwrap();
        assert_eq!(decoded, cf);
    }

    // --- Frame::parse_with_modulus Mod128 ---

    #[test]
    fn parse_mod128_i_frame_two_byte_control() {
        // Build a mod-128 I-frame: NJ7P ← N7LEM, N(S)=42, N(R)=99, P=1.
        let i_ctrl = ControlField::I {
            ns: s128(42),
            nr: s128(99),
            poll: Poll::Poll,
        };
        let frame = Frame {
            path: Path::command(
                station::Id::try_from("NJ7P").unwrap(),
                station::Id::try_from("N7LEM").unwrap(),
            ),
            control: i_ctrl,
            pid: Some(Pid::NoLayer3),
            info: Bytes::from_static(b"mod128"),
        };
        let encoded = frame.encode();

        // Parse with Mod128 — should recover the 2-byte control field.
        let parsed = Frame::parse_with_modulus(&encoded, Modulus::Mod128).unwrap();
        assert_eq!(parsed.control, i_ctrl);
        assert_eq!(parsed.pid, Some(Pid::NoLayer3));
        assert_eq!(&parsed.info[..], b"mod128");
    }

    #[test]
    fn parse_mod128_u_frame_still_one_byte() {
        // U-frames are always 1-byte control regardless of modulus.
        let frame = Frame::parse_with_modulus(&SABM_FRAME, Modulus::Mod128).unwrap();
        assert_eq!(
            frame.control,
            ControlField::U {
                kind: UnnumberedKind::Sabm,
                poll_final: PollFinal::Poll(Poll::Poll),
            }
        );
    }

    #[test]
    fn parse_mod128_too_short_for_control() {
        // 14 address bytes + 1 byte = 15, but mod-128 I/S needs 2 control bytes.
        // Craft a byte stream that looks like an I-frame (bit 0 = 0) but
        // has only 1 byte after the address.
        let mut bytes = [0u8; 15];
        // Destination: NJ7P-0, C=1, ext=0
        bytes[0..7].copy_from_slice(&[0x9C, 0x94, 0x6E, 0xA0, 0x40, 0x40, 0xE0]);
        // Source: N7LEM-0, C=0, ext=1
        bytes[7..14].copy_from_slice(&[0x9C, 0x6E, 0x98, 0x8A, 0x9A, 0x40, 0x61]);
        // Single control byte: 0x00 → looks like I-frame (bit 0 = 0).
        bytes[14] = 0x00;

        let result = Frame::parse_with_modulus(&bytes, Modulus::Mod128);
        assert_eq!(result, Err(Error::TooShort(15)));
    }

    // --- Control field bitfield layout verification ---

    #[test]
    fn i_control_mod8_layout() {
        // I-frame: N(R)=3, P=1, N(S)=5 → 0x7A
        let ctl = IControlMod8::from_bits(0x7A);
        assert_eq!(ctl.i_marker(), 0);
        assert_eq!(ctl.ns(), 5);
        assert!(ctl.poll());
        assert_eq!(ctl.nr(), 3);
    }

    #[test]
    fn i_control_mod8_roundtrip() {
        let ctl = IControlMod8::new().with_ns(2).with_poll(true).with_nr(7);
        // (7<<5)|(1<<4)|(2<<1)|0 = 0xF4
        assert_eq!(ctl.into_bits(), 0xF4);
    }

    #[test]
    fn s_control_mod8_layout() {
        // S-frame: 0x2F decoded as mod-8 → SABM (that's U, wrong test)
        // RR: N(R)=4, P/F=0, SS=00 → (4<<5)|(0<<4)|(0<<2)|01 = 0x81
        let ctl = SControlMod8::from_bits(0x81);
        assert_eq!(ctl.s_marker(), 1); // bits 0-1 = 01
        assert_eq!(ctl.ss(), 0); // RR
        assert!(!ctl.poll_final());
        assert_eq!(ctl.nr(), 4);
    }

    #[test]
    fn s_control_mod8_roundtrip() {
        // REJ: SS=10, N(R)=6, P/F=1 → (6<<5)|(1<<4)|(2<<2)|01 = 0xC0|0x10|0x08|0x01 = 0xD9
        let ctl = SControlMod8::new()
            .with_s_marker(1)
            .with_ss(2)
            .with_poll_final(true)
            .with_nr(6);
        assert_eq!(ctl.into_bits(), 0xD9);
    }

    #[test]
    fn i_control_mod128_layout() {
        // Byte 0: N(S)=42 → (42<<1)|0 = 0x54
        let b0 = IControlMod128B0::from_bits(0x54);
        assert_eq!(b0.i_marker(), 0);
        assert_eq!(b0.ns(), 42);

        // Byte 1: N(R)=100, P=1 → (100<<1)|1 = 0xC9
        let b1 = ControlMod128B1::from_bits(0xC9);
        assert!(b1.poll_final());
        assert_eq!(b1.nr(), 100);
    }

    #[test]
    fn s_control_mod128_layout() {
        // Byte 0: SS=11(SREJ), marker=01 → (3<<2)|01 = 0x0D
        let b0 = SControlMod128B0::from_bits(0x0D);
        assert_eq!(b0.s_marker(), 1);
        assert_eq!(b0.ss(), 3);

        // Byte 1: N(R)=50, P/F=0 → (50<<1)|0 = 0x64
        let b1 = ControlMod128B1::from_bits(0x64);
        assert!(!b1.poll_final());
        assert_eq!(b1.nr(), 50);
    }

    // --- Display impls ---

    #[test]
    fn control_decode_error_display_unknown_u_frame() {
        let e = ControlDecodeError::UnknownUFrame(0xAB);
        assert_eq!(e.to_string(), "unknown U-frame control byte: 0xAB");
    }

    #[test]
    fn frame_error_display_too_short() {
        let e = Error::TooShort(5);
        assert_eq!(e.to_string(), "frame too short: 5 bytes (minimum 15)");
    }

    #[test]
    fn frame_error_display_address() {
        let e = Error::Address(station::DecodeError::InvalidChar {
            byte_index: 2,
            raw: 0x01,
        });
        assert_eq!(
            e.to_string(),
            "address decode error: invalid character byte 0x01 at index 2"
        );
    }

    #[test]
    fn frame_error_display_unterminated_chain() {
        let e = Error::UnterminatedAddressChain;
        assert_eq!(
            e.to_string(),
            "address chain has no extension-bit terminator"
        );
    }

    #[test]
    fn frame_error_display_control() {
        let e = Error::Control(ControlDecodeError::UnknownUFrame(0xFF));
        assert_eq!(
            e.to_string(),
            "control field error: unknown U-frame control byte: 0xFF"
        );
    }

    #[test]
    fn frame_error_source_address() {
        use std::error::Error as StdError;
        let e = Error::Address(station::DecodeError::InvalidChar {
            byte_index: 0,
            raw: 0x01,
        });
        assert!(e.source().is_some());
    }

    #[test]
    fn frame_error_source_control() {
        use std::error::Error as StdError;
        let e = Error::Control(ControlDecodeError::UnknownUFrame(0xFF));
        assert!(e.source().is_some());
    }

    #[test]
    fn frame_error_source_too_short_is_none() {
        use std::error::Error as StdError;
        let e = Error::TooShort(0);
        assert!(e.source().is_none());
    }

    #[test]
    fn frame_error_source_unterminated_is_none() {
        use std::error::Error as StdError;
        let e = Error::UnterminatedAddressChain;
        assert!(e.source().is_none());
    }

    // --- Frame accessor methods ---

    #[test]
    fn frame_dst_id_returns_destination() {
        let frame = Frame::parse(&FIG34).unwrap();
        assert_eq!(*frame.dst_id(), station::Id::try_from("NJ7P").unwrap());
    }

    #[test]
    fn frame_src_id_returns_source() {
        let frame = Frame::parse(&FIG34).unwrap();
        assert_eq!(*frame.src_id(), station::Id::try_from("N7LEM").unwrap());
    }

    #[test]
    fn frame_control_accessor() {
        let frame = Frame::parse(&SABM_FRAME).unwrap();
        assert_eq!(
            *frame.control(),
            ControlField::U {
                kind: UnnumberedKind::Sabm,
                poll_final: PollFinal::Poll(Poll::Poll),
            }
        );
    }

    #[test]
    fn frame_info_accessor_empty() {
        let frame = Frame::parse(&FIG34).unwrap();
        assert!(frame.info().is_empty());
    }

    #[test]
    fn frame_info_accessor_with_payload() {
        let frame = Frame::parse(&UI_HELLO).unwrap();
        assert_eq!(&frame.info()[..], b"Hello");
    }

    // --- Frame::parse edge cases ---

    #[test]
    fn parse_unknown_control_field() {
        // Build a valid address chain then put an unknown U-frame byte.
        // 0xC3 with bits 0-1 = 11 (U-frame), M-bits don't match any known type.
        // 0x23 = 0b00100011: bits 0-1 = 11 (U), M-bits = 00-01-0 → not a known U-frame.
        let mut bytes = SABM_FRAME;
        bytes[14] = 0x23; // Unknown U-frame M-bits.
        let result = Frame::parse(&bytes);
        assert_eq!(
            result,
            Err(Error::Control(ControlDecodeError::UnknownUFrame(0x23)))
        );
    }

    #[test]
    fn parse_unterminated_digipeater_chain() {
        // Source ext=0 (has digipeaters) but the frame ends before digipeater data.
        let mut bytes = [0u8; 15];
        // Destination: NJ7P-0, C=1, ext=0
        bytes[0..7].copy_from_slice(&[0x9C, 0x94, 0x6E, 0xA0, 0x40, 0x40, 0xE0]);
        // Source: N7LEM-0, C=0, ext=0 (signals digipeaters follow)
        bytes[7..14].copy_from_slice(&[0x9C, 0x6E, 0x98, 0x8A, 0x9A, 0x40, 0x60]);
        // Only 1 byte left, need 7 for digipeater.
        bytes[14] = 0x00;
        let result = Frame::parse(&bytes);
        assert_eq!(result, Err(Error::UnterminatedAddressChain));
    }

    #[test]
    fn parse_destination_ext_bit_set_rejects() {
        // If destination has extension bit set, the frame is malformed
        // (too few addresses).
        let mut bytes = SABM_FRAME;
        bytes[6] |= 0x01; // Set destination extension bit.
        let result = Frame::parse(&bytes);
        // Destination ext=1 triggers the TooShort early return.
        assert_eq!(result, Err(Error::TooShort(15)));
    }

    #[test]
    fn parse_two_digipeaters() {
        // Build a frame with two digipeaters in the chain.
        let mut bytes = Vec::with_capacity(30);
        // Destination: NJ7P-0, C=1, ext=0
        bytes.extend_from_slice(&[0x9C, 0x94, 0x6E, 0xA0, 0x40, 0x40, 0xE0]);
        // Source: N7LEM-0, C=0, ext=0 (digipeaters follow)
        bytes.extend_from_slice(&[0x9C, 0x6E, 0x98, 0x8A, 0x9A, 0x40, 0x60]);
        // Digi 1: N7OO-1, H=1, ext=0 (not last)
        bytes.extend_from_slice(&[0x9C, 0x6E, 0x9E, 0x9E, 0x40, 0x40, 0xE2]);
        // Digi 2: NJ7P-2, H=0, ext=1 (last)
        bytes.extend_from_slice(&[0x9C, 0x94, 0x6E, 0xA0, 0x40, 0x40, 0x65]);
        // Control: SABM with P=1
        bytes.push(0x3F);

        let frame = Frame::parse(&bytes).unwrap();
        assert_eq!(frame.path.digipeaters.len(), 2);
        assert_eq!(
            frame.path.digipeaters[0].id,
            station::Id::try_from("N7OO-1").unwrap()
        );
        assert_eq!(
            frame.path.digipeaters[1].id,
            station::Id::try_from("NJ7P-2").unwrap()
        );
    }

    #[test]
    fn parse_frame_no_control_byte_after_address() {
        // Exactly 14 bytes of valid addresses but source ext=1 means
        // we expect a control byte at position 14 — but frame is exactly 14 bytes.
        // This triggers TooShort(14) before even getting to the address.
        let result = Frame::parse(&FIG34[..14]);
        assert_eq!(result, Err(Error::TooShort(14)));
    }

    // --- Poll/Final helpers ---

    #[test]
    fn poll_is_set_true() {
        assert!(Poll::Poll.is_set());
    }

    #[test]
    fn poll_is_set_false() {
        assert!(!Poll::NoPoll.is_set());
    }

    #[test]
    fn final_is_set_true() {
        assert!(Final::Final.is_set());
    }

    #[test]
    fn final_is_set_false() {
        assert!(!Final::NotFinal.is_set());
    }

    #[test]
    fn final_from_bit_true() {
        assert_eq!(Final::from_bit(true), Final::Final);
    }

    #[test]
    fn final_from_bit_false() {
        assert_eq!(Final::from_bit(false), Final::NotFinal);
    }

    // --- poll_final accessor on Frame ---

    #[test]
    fn frame_poll_final_i_frame() {
        let frame = Frame::parse(&FIG34).unwrap();
        // FIG34 has P=1.
        assert!(frame.poll_final());
    }

    #[test]
    fn frame_poll_final_s_frame() {
        let frame = Frame::parse(&RR_FRAME).unwrap();
        // RR_FRAME has P/F=0.
        assert!(!frame.poll_final());
    }

    #[test]
    fn frame_poll_final_u_frame() {
        let frame = Frame::parse(&SABM_FRAME).unwrap();
        // SABM_FRAME has P=1.
        assert!(frame.poll_final());
    }

    // --- Seq Display ---

    #[test]
    fn seq_display() {
        assert_eq!(s8(5).to_string(), "5");
        assert_eq!(s128(100).to_string(), "100");
    }

    // --- Seq::new rejects out of range ---

    #[test]
    fn seq_new_rejects_out_of_range_mod8() {
        assert!(Seq::new(8, Modulus::Mod8).is_none());
    }

    #[test]
    fn seq_new_rejects_out_of_range_mod128() {
        assert!(Seq::new(128, Modulus::Mod128).is_none());
    }

    // --- Seq distance_from ---

    #[test]
    fn seq_distance_from_no_wrap() {
        assert_eq!(s8(5).distance_from(s8(2)), 3);
    }

    #[test]
    fn seq_distance_from_with_wrap() {
        // 1 - 6 mod 8 = 3
        assert_eq!(s8(1).distance_from(s8(6)), 3);
    }

    #[test]
    fn a_control_field_is_one_byte_at_modulo_8_two_at_modulo_128_and_a_u_frame_one_at_either() {
        let i = |ns, nr| ControlField::I {
            ns,
            nr,
            poll: Poll::Poll,
        };
        assert_eq!(i(s8(1), s8(2)).encode(), ControlBytes::One(0x52));
        assert_eq!(
            i(s128(42), s128(99)).encode(),
            ControlBytes::Two([0x54, 0xC7])
        );
        let s = |nr| ControlField::S {
            kind: SupervisoryKind::Srej,
            nr,
            poll_final: PollFinal::Poll(Poll::Poll),
        };
        assert_eq!(s(s8(5)).encode(), ControlBytes::One(0xBD));
        assert_eq!(s(s128(100)).encode(), ControlBytes::Two([0x0D, 0xC9]));
        let u = ControlField::U {
            kind: UnnumberedKind::Sabm,
            poll_final: PollFinal::Poll(Poll::Poll),
        };
        assert_eq!(u.encode(), ControlBytes::One(0x3F));
        assert_eq!(u.encode().as_bytes(), &[0x3F]);
        assert_eq!(s(s128(100)).encode().as_bytes(), &[0x0D, 0xC9]);
    }

    // --- From impls for Error ---

    #[test]
    fn error_from_decode_error() {
        let de = station::DecodeError::InvalidChar {
            byte_index: 0,
            raw: 0x01,
        };
        let e: Error = de.into();
        assert!(matches!(e, Error::Address(_)));
    }

    #[test]
    fn error_from_control_decode_error() {
        let cde = ControlDecodeError::UnknownUFrame(0xFF);
        let e: Error = cde.into();
        assert!(matches!(e, Error::Control(_)));
    }

    // --- parsing ---

    #[test]
    fn parse_sabm_frame() {
        // Known SABM frame from earlier tests.
        let frame = Frame::command_u(
            station::Id::try_from("NJ7P").unwrap(),
            station::Id::try_from("N7LEM").unwrap(),
            UnnumberedKind::Sabm,
            Poll::Poll,
        );
        let bytes = frame.encode();
        let parsed = Frame::parse(&bytes).unwrap();
        assert_eq!(parsed.path.dst.id, station::Id::try_from("NJ7P").unwrap());
        assert_eq!(parsed.path.src.id, station::Id::try_from("N7LEM").unwrap());
        assert!(parsed.path.digipeaters.is_empty());
        assert_eq!(
            parsed.control,
            ControlField::U {
                kind: UnnumberedKind::Sabm,
                poll_final: PollFinal::Poll(Poll::Poll),
            }
        );
        assert!(parsed.info.is_empty());
    }

    #[test]
    fn parse_i_frame_with_info() {
        let frame = Frame::command_i(
            station::Id::try_from("NJ7P").unwrap(),
            station::Id::try_from("N7LEM").unwrap(),
            s8(0),
            s8(0),
            Poll::NoPoll,
            Pid::NoLayer3,
            Bytes::from_static(b"Hello"),
        );
        let bytes = frame.encode();
        let parsed = Frame::parse(&bytes).unwrap();
        assert_eq!(parsed.pid, Some(Pid::NoLayer3));
        assert_eq!(&parsed.info[..], b"Hello");
    }

    #[test]
    fn parse_too_short_at_the_control_field() {
        assert_eq!(Frame::parse(&[0x00; 10]), Err(Error::TooShort(10)));
    }

    // --- The addresses are one path, whichever way the frame is held ---

    #[test]
    fn the_addresses_are_one_path_whichever_way_the_frame_is_held() {
        let bytes = v22_i_frame().encode();
        let addressed = Addressed::parse(&bytes).unwrap();
        let frame = Frame::parse_with_modulus(&bytes, Modulus::Mod128).unwrap();
        assert_eq!(addressed.path(), frame.path());
        let path = frame.path();
        assert_eq!(path.dst_id(), &station::Id::try_from("NJ7P").unwrap());
        assert_eq!(path.src_id(), &station::Id::try_from("N7LEM").unwrap());
        assert_eq!(path.digipeaters(), vec![]);
        assert_eq!(path.command_response(), CommandResponse::Command);
        assert!(path.complete());
        assert!(!path.digipeated());
        assert!(!path.from_dama_master());
        assert_eq!(
            path.encode(),
            &bytes[..14],
            "the address field, as it went out"
        );
    }

    // --- Digipeating: the next unrepeated hop, if it is ours ---

    fn wire(s: &str, c_or_h: bool) -> WireId {
        WireId::new(station::Id::try_from(s).unwrap(), c_or_h)
    }

    fn id(s: &str) -> station::Id {
        station::Id::try_from(s).unwrap()
    }

    /// NJ7P <- N7LEM, with `digipeaters` on the way.
    fn path(digipeaters: Vec<WireId>) -> Path {
        Path {
            dst: wire("NJ7P", true),
            src: wire("N7LEM", false),
            digipeaters,
        }
    }

    #[test]
    fn the_next_hop_is_repeated_when_it_is_ours() {
        let mut path = path(vec![wire("VK3XX-1", false)]);
        assert_eq!(path.repeat(&[id("VK3XX-1")]), Some(id("VK3XX-1")));
        assert!(path.digipeaters[0].c_or_h, "H bit set");
        assert_eq!(path.dst, wire("NJ7P", true), "the ends are untouched");
        assert_eq!(path.src, wire("N7LEM", false));
        assert!(path.complete());
    }

    #[test]
    fn a_hop_that_is_not_ours_is_left_alone() {
        let mut path = path(vec![wire("OTHER", false)]);
        assert_eq!(path.repeat(&[id("VK3XX-1")]), None);
        assert!(!path.digipeaters[0].c_or_h, "H bit stays clear");
    }

    #[test]
    fn an_alias_is_ours_too() {
        let mut path = path(vec![wire("RELAY", false)]);
        assert_eq!(path.repeat(&[id("RELAY")]), Some(id("RELAY")));
        assert!(path.digipeaters[0].c_or_h);
    }

    #[test]
    fn the_second_hop_is_repeated_once_the_first_has_been() {
        let mut path = path(vec![wire("A", true), wire("B", false)]);
        assert_eq!(path.repeat(&[id("B")]), Some(id("B")));
        assert!(path.digipeaters[0].c_or_h, "first H stays set");
        assert!(path.digipeaters[1].c_or_h, "second H set");
    }

    #[test]
    fn a_later_hop_of_ours_waits_for_the_one_before_it() {
        let mut path = path(vec![wire("A", false), wire("B", false)]);
        assert_eq!(path.repeat(&[id("B")]), None, "A must repeat first");
    }

    #[test]
    fn nothing_to_repeat_with_no_digipeaters_or_all_repeated() {
        assert_eq!(path(vec![]).repeat(&[id("VK3XX-1")]), None);
        let mut done = path(vec![wire("A", true), wire("B", true)]);
        assert_eq!(done.repeat(&[id("A"), id("B")]), None);
    }

    #[test]
    fn an_addressed_frame_is_digipeated_with_the_rest_as_it_came() {
        let mut frame = Addressed {
            path: path(vec![wire("RELAY", false)]),
            rest: Bytes::from_static(&[0x03, 0xF0]),
        };
        assert_eq!(frame.digipeat(&[id("RELAY")]), Some(id("RELAY")));
        assert_eq!(frame.encode()[21..], [0x03, 0xF0]);
        assert!(frame.path_complete());
    }

    // --- Parsed to the addresses, the rest as it came ---

    /// A mod-128 I-frame, NJ7P <- N7LEM, whose control field is two bytes.
    fn v22_i_frame() -> Frame {
        Frame::command_i(
            station::Id::try_from("NJ7P").unwrap(),
            station::Id::try_from("N7LEM").unwrap(),
            Seq::new(42, Modulus::Mod128).unwrap(),
            Seq::new(99, Modulus::Mod128).unwrap(),
            Poll::Poll,
            Pid::NoLayer3,
            Bytes::from_static(b"mod128"),
        )
    }

    #[test]
    fn addressed_keeps_the_rest_as_it_came() {
        let bytes = v22_i_frame().encode();
        let addressed = Addressed::parse(&bytes).unwrap();
        assert_eq!(addressed.dst_id(), &station::Id::try_from("NJ7P").unwrap());
        assert_eq!(addressed.src_id(), &station::Id::try_from("N7LEM").unwrap());
        assert!(addressed.path.digipeaters.is_empty());
        assert_eq!(
            &addressed.rest[..],
            &bytes[14..],
            "two control bytes, PID, info"
        );
        assert_eq!(addressed.encode(), bytes);
    }

    #[test]
    fn addressed_reads_the_control_field_at_the_links_modulus() {
        let frame = v22_i_frame();
        let addressed = Addressed::parse(&frame.encode()).unwrap();
        assert_eq!(addressed.into_frame(Modulus::Mod128), Ok(frame));
    }

    #[test]
    fn addressed_names_a_u_frame_under_either_modulus() {
        let u = |kind| {
            Frame::command_u(
                station::Id::try_from("NJ7P").unwrap(),
                station::Id::try_from("N7LEM").unwrap(),
                kind,
                Poll::Poll,
            )
            .encode()
        };
        let named = |bytes: Bytes| Addressed::parse(&bytes).unwrap().unnumbered();
        assert_eq!(named(u(UnnumberedKind::Sabm)), Some(UnnumberedKind::Sabm));
        assert_eq!(named(u(UnnumberedKind::Sabme)), Some(UnnumberedKind::Sabme));
        assert_eq!(named(u(UnnumberedKind::Ui)), Some(UnnumberedKind::Ui));
        assert_eq!(
            named(v22_i_frame().encode()),
            None,
            "an I-frame is not a U-frame"
        );
    }

    #[test]
    fn addressed_rejects_what_the_whole_parse_rejected() {
        assert_eq!(Addressed::parse(&[0u8; 14]), Err(Error::TooShort(14)));
        let mut unknown_u = v22_i_frame().encode().to_vec();
        unknown_u[14] = 0xFF;
        assert!(matches!(
            Addressed::parse(&unknown_u),
            Err(Error::Control(ControlDecodeError::UnknownUFrame(0xFF)))
        ));
    }

    #[test]
    fn a_frame_that_ends_with_its_addresses_is_too_short_at_its_length() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&[0x9C, 0x94, 0x6E, 0xA0, 0x40, 0x40, 0xE0]);
        bytes.extend_from_slice(&[0x9C, 0x6E, 0x98, 0x8A, 0x9A, 0x40, 0x60]);
        bytes.extend_from_slice(&[0x9C, 0x6E, 0x9E, 0x9E, 0x40, 0x40, 0xE2]);
        bytes.extend_from_slice(&[0x9C, 0x94, 0x6E, 0xA0, 0x40, 0x40, 0x65]);
        assert_eq!(Addressed::parse(&bytes), Err(Error::TooShort(28)));
        assert_eq!(
            Addressed::parse(&bytes[..25]),
            Err(Error::UnterminatedAddressChain)
        );
        bytes.push(0x3F);
        assert_eq!(
            Addressed::parse(&bytes).unwrap().rest,
            Bytes::from_static(&[0x3F])
        );
    }

    #[test]
    fn a_frame_kind_displays_as_its_mnemonic() {
        assert_eq!(SupervisoryKind::Srej.to_string(), "SREJ");
        assert_eq!(UnnumberedKind::Sabme.to_string(), "SABME");
        assert_eq!(UnnumberedKind::Ui.to_string(), "UI");
    }
}

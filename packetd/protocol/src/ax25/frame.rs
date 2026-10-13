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
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md)

use bitfield_struct::bitfield;

use bytes::Bytes;

use winnow::combinator::peek;
use winnow::error::{FromExternalError, ParserError};
use winnow::prelude::*;
use winnow::stream::Stream;
use winnow::{binary, token};

use super::n_n;
use super::preempt::Preempt;
use crate::station::{DecodeError, WireId};
use crate::wire::{self, Input};
use urf::types::station;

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
/// The M-bits occupy positions 7–5 and 3–2 (5 bits total), with bit 4 being
/// the P/F bit; each variant is its control byte with bit 4 clear.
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

/// The supervisory kind a 2-bit SS code names: total over the two
/// bits, as the control byte's field is.
const fn supervisory_from_ss(ss: u8) -> SupervisoryKind {
    match ss & 0b11 {
        0b00 => SupervisoryKind::Rr,
        0b01 => SupervisoryKind::Rnr,
        0b10 => SupervisoryKind::Rej,
        _ => SupervisoryKind::Srej,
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
            let kind = UnnumberedKind::from_repr(kind_byte)
                .ok_or(ControlDecodeError::UnknownUFrame(byte))?;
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
                        .with_ss(*kind as u8)
                        .with_poll_final(poll_final.is_set())
                        .with_nr(nr.value)
                        .into_bits(),
                ),
                Modulus::Mod128 => ControlBytes::Two([
                    SControlMod128B0::new()
                        .with_s_marker(1)
                        .with_ss(*kind as u8)
                        .into_bits(),
                    ControlMod128B1::new()
                        .with_poll_final(poll_final.is_set())
                        .with_nr(nr.value)
                        .into_bits(),
                ]),
            },
            ControlField::U { kind, poll_final } => {
                let base = *kind as u8;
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

/// Protocol-identifier octet of I and UI frames (AX.25 spec figure 3.2),
/// each variant its byte and `Other` the rest.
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
    /// An unrecognised PID value.  The discriminant is a placeholder
    /// the catch-all never reads; the byte is the field.
    #[num_enum(catch_all)]
    Other(u8) = 0x00,
}

impl Pid {
    /// Decode a byte as a PID.
    /// Decode a byte as a PID.
    pub fn from_byte(b: u8) -> Self {
        Self::from(b)
    }

    /// Encode as a byte.
    /// Encode as a byte.
    pub fn to_byte(self) -> u8 {
        u8::from(self)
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
    Address(#[from] DecodeError),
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

const MAX_DIGIPEATERS: usize = 8;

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

    /// The address field as it goes on the wire: the extension bit
    /// set on the last address only.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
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

    /// Go by way of `hops`, each marked as having repeated the frame
    /// already or not, as [`Path::hops`] gives them: the frame as it
    /// would be heard had it come through the hops marked from its
    /// source.  A ROSE switch answers a user's link as its far end
    /// this way.
    pub fn along(&mut self, hops: &[(station::Id, bool)]) {
        self.digipeaters = hops
            .iter()
            .map(|&(id, repeated)| WireId::new(id, repeated))
            .collect();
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

    pub fn repeat_n_n(&mut self, aliases: &[n_n::Alias], ours: station::Id) -> bool {
        let Some(at) = self.digipeaters.iter().position(|d| !d.c_or_h) else {
            return false;
        };
        let hop = self.digipeaters[at];
        let Some((alias, passed)) = aliases
            .iter()
            .find_map(|alias| Some((alias, alias.passed(hop.id)?)))
        else {
            return false;
        };
        self.digipeaters[at] = WireId {
            id: passed,
            c_or_h: passed.ssid() == station::Ssid::S0,
            ..hop
        };
        if alias.kind() == n_n::Kind::Trace && self.digipeaters.len() < MAX_DIGIPEATERS {
            self.digipeaters.insert(at, WireId::new(ours, true));
        }
        true
    }

    pub fn preempt(&mut self, ours: &[station::Id], mycall: station::Id, how: Preempt) -> bool {
        let Some(next) = self.digipeaters.iter().position(|d| !d.c_or_h) else {
            return false;
        };
        let Some(at) = self.digipeaters[next..]
            .iter()
            .position(|d| ours.contains(&d.id) && !n_n::is_alias_shaped(d.id))
            .map(|offset| next + offset)
        else {
            return false;
        };
        self.digipeaters[at] = WireId {
            id: mycall,
            c_or_h: true,
            ..self.digipeaters[at]
        };
        match how {
            Preempt::Mark => self.digipeaters[next..at]
                .iter_mut()
                .for_each(|d| d.c_or_h = true),
            Preempt::Drop => {
                self.digipeaters.drain(..at);
            }
        }
        true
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
    pub(crate) body: Body,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Body {
    I {
        ns: Seq,
        nr: Seq,
        poll: Poll,
        pid: Pid,
        info: Bytes,
    },
    S {
        kind: SupervisoryKind,
        nr: Seq,
        poll_final: PollFinal,
        info: Bytes,
    },
    U {
        kind: UnnumberedKind,
        poll_final: PollFinal,
        pid: Option<Pid>,
        info: Bytes,
    },
}

impl Body {
    fn read(control: ControlField, input: &mut Input<'_>) -> Result<Self, Error> {
        Ok(match control {
            ControlField::I { ns, nr, poll } => Self::I {
                ns,
                nr,
                poll,
                pid: Pid::from_byte(binary::u8::<_, Error>.parse_next(input)?),
                info: rest(input),
            },
            ControlField::S {
                kind,
                nr,
                poll_final,
            } => Self::S {
                kind,
                nr,
                poll_final,
                info: rest(input),
            },
            ControlField::U { kind, poll_final } => Self::U {
                kind,
                poll_final,
                pid: if kind == UnnumberedKind::Ui {
                    input.next_token().map(Pid::from_byte)
                } else {
                    None
                },
                info: rest(input),
            },
        })
    }

    fn control(&self) -> ControlField {
        match *self {
            Self::I { ns, nr, poll, .. } => ControlField::I { ns, nr, poll },
            Self::S {
                kind,
                nr,
                poll_final,
                ..
            } => ControlField::S {
                kind,
                nr,
                poll_final,
            },
            Self::U {
                kind, poll_final, ..
            } => ControlField::U { kind, poll_final },
        }
    }

    fn pid(&self) -> Option<Pid> {
        match *self {
            Self::I { pid, .. } => Some(pid),
            Self::U { pid, .. } => pid,
            Self::S { .. } => None,
        }
    }

    fn info(&self) -> &Bytes {
        match self {
            Self::I { info, .. } | Self::S { info, .. } | Self::U { info, .. } => info,
        }
    }

    fn info_mut(&mut self) -> &mut Bytes {
        match self {
            Self::I { info, .. } | Self::S { info, .. } | Self::U { info, .. } => info,
        }
    }
}

fn rest(input: &mut Input<'_>) -> Bytes {
    Bytes::copy_from_slice(input.finish())
}

impl Frame {
    /// The address field.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Address this frame along `hops`, as [`Path::along`] does.
    pub fn along(&mut self, hops: &[(station::Id, bool)]) {
        self.path.along(hops);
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
            .map_err(|_| Error::TooShort(bytes.len()))
    }

    /// Encode the frame back to bytes.
    pub fn encode(&self) -> Bytes {
        let mut out = self.path.encode();
        out.extend_from_slice(self.control().encode().as_bytes());
        if let Some(pid) = self.pid() {
            out.push(pid.to_byte());
        }
        out.extend_from_slice(self.info());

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
        match self.control() {
            ControlField::I { poll, .. } => poll == Poll::Poll,
            ControlField::S { poll_final, .. } | ControlField::U { poll_final, .. } => {
                poll_final == PollFinal::Poll(Poll::Poll)
            }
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
            body: Body::U {
                kind,
                poll_final: PollFinal::Poll(poll),
                pid: None,
                info: Bytes::new(),
            },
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
            body: Body::U {
                kind,
                poll_final: PollFinal::Final(final_bit),
                pid: None,
                info: Bytes::new(),
            },
        }
    }

    /// The P/F bit from the control field.
    pub fn poll_final(&self) -> bool {
        match self.control() {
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
            body: Body::I {
                ns,
                nr,
                poll,
                pid,
                info,
            },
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
            body: Body::S {
                kind,
                nr,
                poll_final: PollFinal::Final(final_bit),
                info: Bytes::new(),
            },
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
            body: Body::S {
                kind,
                nr,
                poll_final: PollFinal::Poll(poll),
                info: Bytes::new(),
            },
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
    pub fn control(&self) -> ControlField {
        self.body.control()
    }

    /// The PID, on an I or UI frame.
    pub fn pid(&self) -> Option<Pid> {
        self.body.pid()
    }

    /// The information field payload.
    pub fn info(&self) -> &Bytes {
        self.body.info()
    }

    #[must_use]
    pub(crate) fn with_info(mut self, info: Bytes) -> Self {
        *self.body.info_mut() = info;
        self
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
        Self {
            path: Path::command(dst, src),
            body: Body::U {
                kind: UnnumberedKind::Ui,
                poll_final: PollFinal::Poll(Poll::NoPoll),
                pid: Some(pid),
                info: Bytes::copy_from_slice(info),
            },
        }
        .with_digipeaters(via)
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

impl<'a> FromExternalError<Input<'a>, DecodeError> for Error {
    fn from_external_error(_: &Input<'a>, error: DecodeError) -> Self {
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
fn body(input: &mut Input<'_>, cr: CommandResponse, modulus: Modulus) -> Result<Body, Error> {
    let control = control(input, cr, modulus)?;
    Body::read(control, input)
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

    pub fn digipeat_n_n(&mut self, aliases: &[n_n::Alias], ours: station::Id) -> bool {
        self.path.repeat_n_n(aliases, ours)
    }

    pub fn preempt(&mut self, ours: &[station::Id], mycall: station::Id, how: Preempt) -> bool {
        self.path.preempt(ours, mycall, how)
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
        UnnumberedKind::from_repr(first & U_TYPE_MASK)
    }

    pub fn ui(&self) -> Option<Frame> {
        // A UI frame's control field is one byte under either modulus.
        let control = *self.rest.first()?;
        if self.unnumbered()? != UnnumberedKind::Ui {
            return None;
        }
        let poll_bit = control & !U_TYPE_MASK != 0;
        Some(Frame {
            path: self.path.clone(),
            body: Body::U {
                kind: UnnumberedKind::Ui,
                poll_final: PollFinal::from_bit(poll_bit, self.command_response()),
                pid: self.rest.get(1).copied().map(Pid::from_byte),
                info: self.rest.slice(self.rest.len().min(2)..),
            },
        })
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
        let body = body(&mut Input::new(&self.rest), cr, modulus)?;
        Ok(Frame {
            path: self.path,
            body,
        })
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests;

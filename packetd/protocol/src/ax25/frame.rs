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
use urf::codec::station::{DecodeError, WireId};
use urf::codec::wire::{self, Input};
use urf::types::station;
use urf_protocol::ax25::{
    ControlField, Final, Modulus, Pid, Poll, PollFinal, Seq, SupervisoryKind, UnnumberedKind,
};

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

/// Build the P/F bit from a raw bool and command/response context.
pub(crate) fn poll_final(set: bool, cr: CommandResponse) -> PollFinal {
    PollFinal::from_bit(set, cr != CommandResponse::Response)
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

/// Decode a single byte as a mod-8 control field.
pub(crate) fn decode_control_mod8(
    byte: u8,
    cr: CommandResponse,
) -> Result<ControlField, ControlDecodeError> {
    if byte & 0x01 == 0 {
        // I frame: bit 0 = 0.
        let ctl = IControlMod8::from_bits(byte);
        debug_assert_eq!(ctl.i_marker(), 0);
        let ns = Seq::wrapping(ctl.ns(), Modulus::Mod8);
        let nr = Seq::wrapping(ctl.nr(), Modulus::Mod8);
        let poll = Poll::from_bit(ctl.poll());
        Ok(ControlField::I { ns, nr, poll })
    } else if byte & 0x03 == 0x01 {
        // S frame: bits 0-1 = 01.
        let ctl = SControlMod8::from_bits(byte);
        debug_assert_eq!(ctl.s_marker(), 1);
        let kind = supervisory_from_ss(ctl.ss());
        let nr = Seq::wrapping(ctl.nr(), Modulus::Mod8);
        Ok(ControlField::S { kind, nr, poll_final: poll_final(ctl.poll_final(), cr) })
    } else {
        // U frame: bits 0-1 = 11.  M-bits are scattered, use lookup.
        let pf_bit = (byte >> 4) & 1 == 1;
        let kind_byte = byte & U_TYPE_MASK;
        let kind =
            UnnumberedKind::from_repr(kind_byte).ok_or(ControlDecodeError::UnknownUFrame(byte))?;
        Ok(ControlField::U { kind, poll_final: poll_final(pf_bit, cr) })
    }
}

/// The bytes on the wire: two for an I or S frame at modulo 128,
/// whose sequence numbers are seven bits wide, and one otherwise.
/// A U frame has no sequence numbers and is one byte at either
/// modulus.
pub fn encode_control(control: &ControlField) -> ControlBytes {
    match control {
        ControlField::I { ns, nr, poll } => match ns.modulus() {
            Modulus::Mod8 => ControlBytes::One(
                IControlMod8::new()
                    .with_ns(ns.value())
                    .with_poll(poll.is_set())
                    .with_nr(nr.value())
                    .into_bits(),
            ),
            Modulus::Mod128 => ControlBytes::Two([
                IControlMod128B0::new().with_ns(ns.value()).into_bits(),
                ControlMod128B1::new()
                    .with_poll_final(poll.is_set())
                    .with_nr(nr.value())
                    .into_bits(),
            ]),
        },
        ControlField::S { kind, nr, poll_final } => match nr.modulus() {
            Modulus::Mod8 => ControlBytes::One(
                SControlMod8::new()
                    .with_s_marker(1)
                    .with_ss(*kind as u8)
                    .with_poll_final(poll_final.is_set())
                    .with_nr(nr.value())
                    .into_bits(),
            ),
            Modulus::Mod128 => ControlBytes::Two([
                SControlMod128B0::new().with_s_marker(1).with_ss(*kind as u8).into_bits(),
                ControlMod128B1::new()
                    .with_poll_final(poll_final.is_set())
                    .with_nr(nr.value())
                    .into_bits(),
            ]),
        },
        ControlField::U { kind, poll_final } => {
            let base = *kind as u8;
            ControlBytes::One(if poll_final.is_set() { base | 0x10 } else { base })
        }
    }
}

/// Decode two bytes as a mod-128 control field.
///
/// U-frames are always 1 byte — use `decode_control_mod8` for those.
pub(crate) fn decode_control_mod128(
    bytes: [u8; 2],
    cr: CommandResponse,
) -> Result<ControlField, ControlDecodeError> {
    if bytes[0] & 0x01 == 0 {
        // I frame.
        let b0 = IControlMod128B0::from_bits(bytes[0]);
        debug_assert_eq!(b0.i_marker(), 0);
        let b1 = ControlMod128B1::from_bits(bytes[1]);
        let ns = Seq::wrapping(b0.ns(), Modulus::Mod128);
        let nr = Seq::wrapping(b1.nr(), Modulus::Mod128);
        let poll = Poll::from_bit(b1.poll_final());
        Ok(ControlField::I { ns, nr, poll })
    } else if bytes[0] & 0x03 == 0x01 {
        // S frame.
        let b0 = SControlMod128B0::from_bits(bytes[0]);
        debug_assert_eq!(b0.s_marker(), 1);
        let b1 = ControlMod128B1::from_bits(bytes[1]);
        let kind = supervisory_from_ss(b0.ss());
        let nr = Seq::wrapping(b1.nr(), Modulus::Mod128);
        Ok(ControlField::S { kind, nr, poll_final: poll_final(b1.poll_final(), cr) })
    } else {
        // U-frames are 1 byte — decode byte 0 for robustness.
        decode_control_mod8(bytes[0], cr)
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
        Self { dst: WireId::new(dst, true), src: WireId::new(src, false), digipeaters: vec![] }
    }

    /// A response's path: dst C=0, src C=1, no digipeaters.
    pub(crate) fn response(dst: station::Id, src: station::Id) -> Self {
        Self { dst: WireId::new(dst, false), src: WireId::new(src, true), digipeaters: vec![] }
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
        Ok(Self { dst, src, digipeaters })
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

    pub fn next_hop(&self) -> station::Id {
        self.hops().find(|(_, repeated)| !repeated).map_or(self.dst.id, |(hop, _)| hop)
    }

    pub fn transmitter(&self) -> Option<station::Id> {
        if !self.digipeated() {
            return Some(self.src.id);
        }
        let repeaters =
            self.hops().filter(|&(hop, repeated)| repeated && !n_n::is_alias_shaped(hop));
        repeaters.map(|(hop, _)| hop).last()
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
        self.digipeaters = hops.iter().map(|&(id, repeated)| WireId::new(id, repeated)).collect();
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
        let Some((alias, passed)) =
            aliases.iter().find_map(|alias| Some((alias, alias.passed(hop.id)?)))
        else {
            return false;
        };
        self.digipeaters[at] =
            WireId { id: passed, c_or_h: passed.ssid() == station::Ssid::S0, ..hop };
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
        self.digipeaters[at] = WireId { id: mycall, c_or_h: true, ..self.digipeaters[at] };
        match how {
            Preempt::Mark => self.digipeaters[next..at].iter_mut().for_each(|d| d.c_or_h = true),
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Selected {
    Frames(Vec<Seq>),
    Unreadable(Bytes),
}

impl Selected {
    fn read(nr: Seq, info: &Bytes) -> Self {
        let mut frames = vec![nr];
        for &octet in info {
            let Some(ns) = listed(octet, nr.modulus()) else {
                return Self::Unreadable(info.clone());
            };
            if !frames.contains(&ns) {
                frames.push(ns);
            }
        }
        Self::Frames(frames)
    }

    pub(crate) fn without(self, sent: impl Fn(Seq) -> bool) -> Self {
        match self {
            Self::Frames(frames) => {
                Self::Frames(frames.into_iter().filter(|&ns| !sent(ns)).collect())
            }
            Self::Unreadable(list) => Self::Unreadable(list),
        }
    }

    pub(crate) fn list(frames: impl Iterator<Item = Seq>) -> Bytes {
        frames.map(|ns| ns.value() << list_shift(ns.modulus())).collect()
    }
}

const fn list_shift(modulus: Modulus) -> u32 {
    match modulus {
        Modulus::Mod8 => 5,
        Modulus::Mod128 => 1,
    }
}

fn listed(octet: u8, modulus: Modulus) -> Option<Seq> {
    let shift = list_shift(modulus);
    let number = octet >> shift;
    (number << shift == octet).then(|| Seq::wrapping(number, modulus))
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unnumbered {
    Sabm,
    Sabme,
    Disc,
    Dm,
    Ua,
    Frmr,
    Ui(Pid),
    Xid,
    Test,
}

impl Unnumbered {
    pub(crate) fn read(kind: UnnumberedKind, input: &mut Input<'_>) -> Result<Self, Error> {
        match kind {
            UnnumberedKind::Ui => Ok(Self::Ui(pid(input)?)),
            kind => Ok(Self::of(kind, Pid::NoLayer3)),
        }
    }

    pub fn of(kind: UnnumberedKind, pid: Pid) -> Self {
        match kind {
            UnnumberedKind::Sabm => Self::Sabm,
            UnnumberedKind::Sabme => Self::Sabme,
            UnnumberedKind::Disc => Self::Disc,
            UnnumberedKind::Dm => Self::Dm,
            UnnumberedKind::Ua => Self::Ua,
            UnnumberedKind::Frmr => Self::Frmr,
            UnnumberedKind::Ui => Self::Ui(pid),
            UnnumberedKind::Xid => Self::Xid,
            UnnumberedKind::Test => Self::Test,
        }
    }

    fn pid(self) -> Option<Pid> {
        if let Self::Ui(pid) = self { Some(pid) } else { None }
    }
}

impl From<Unnumbered> for UnnumberedKind {
    fn from(kind: Unnumbered) -> Self {
        match kind {
            Unnumbered::Sabm => Self::Sabm,
            Unnumbered::Sabme => Self::Sabme,
            Unnumbered::Disc => Self::Disc,
            Unnumbered::Dm => Self::Dm,
            Unnumbered::Ua => Self::Ua,
            Unnumbered::Frmr => Self::Frmr,
            Unnumbered::Ui(_) => Self::Ui,
            Unnumbered::Xid => Self::Xid,
            Unnumbered::Test => Self::Test,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Body {
    I { ns: Seq, nr: Seq, poll: Poll, pid: Pid, info: Bytes },
    S { kind: SupervisoryKind, nr: Seq, poll_final: PollFinal, info: Bytes },
    U { kind: Unnumbered, poll_final: PollFinal, info: Bytes },
}

impl Body {
    fn read(control: ControlField, input: &mut Input<'_>) -> Result<Self, Error> {
        Ok(match control {
            ControlField::I { ns, nr, poll } => {
                Self::I { ns, nr, poll, pid: pid(input)?, info: rest(input) }
            }
            ControlField::S { kind, nr, poll_final } => {
                Self::S { kind, nr, poll_final, info: rest(input) }
            }
            ControlField::U { kind, poll_final } => {
                Self::U { kind: Unnumbered::read(kind, input)?, poll_final, info: rest(input) }
            }
        })
    }

    fn control(&self) -> ControlField {
        match *self {
            Self::I { ns, nr, poll, .. } => ControlField::I { ns, nr, poll },
            Self::S { kind, nr, poll_final, .. } => ControlField::S { kind, nr, poll_final },
            Self::U { kind, poll_final, .. } => ControlField::U { kind: kind.into(), poll_final },
        }
    }

    fn pid(&self) -> Option<Pid> {
        match *self {
            Self::I { pid, .. } => Some(pid),
            Self::U { kind, .. } => kind.pid(),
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

fn pid(input: &mut Input<'_>) -> Result<Pid, Error> {
    binary::u8.map(Pid::from).parse_next(input)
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
        Addressed::parse(bytes)?.into_frame(modulus).map_err(|_| Error::TooShort(bytes.len()))
    }

    /// Encode the frame back to bytes.
    pub fn encode(&self) -> Bytes {
        let mut out = self.path.encode();
        out.extend_from_slice(encode_control(&self.control()).as_bytes());
        if let Some(pid) = self.pid() {
            out.push(u8::from(pid));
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

    pub fn new(
        dst: station::Id,
        src: station::Id,
        control: ControlField,
        pid: Pid,
        info: Bytes,
    ) -> Self {
        let path = |poll_final| match poll_final {
            PollFinal::Poll(_) => Path::command(dst, src),
            PollFinal::Final(_) => Path::response(dst, src),
        };
        match control {
            ControlField::I { ns, nr, poll } => {
                Self { path: Path::command(dst, src), body: Body::I { ns, nr, poll, pid, info } }
            }
            ControlField::S { kind, nr, poll_final } => Self {
                path: path(poll_final),
                body: Body::S { kind, nr, poll_final, info: Bytes::new() },
            },
            ControlField::U { kind, poll_final } => Self {
                path: path(poll_final),
                body: Body::U { kind: Unnumbered::of(kind, pid), poll_final, info },
            },
        }
    }

    /// Build a command U-frame (dst C=1, src C=0).
    pub fn command_u(dst: station::Id, src: station::Id, kind: Unnumbered, poll: Poll) -> Self {
        Self {
            path: Path::command(dst, src),
            body: Body::U { kind, poll_final: PollFinal::Poll(poll), info: Bytes::new() },
        }
    }

    /// Build a response U-frame (dst C=0, src C=1).
    pub fn response_u(
        dst: station::Id,
        src: station::Id,
        kind: Unnumbered,
        final_bit: Final,
    ) -> Self {
        Self {
            path: Path::response(dst, src),
            body: Body::U { kind, poll_final: PollFinal::Final(final_bit), info: Bytes::new() },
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
        Self { path: Path::command(dst, src), body: Body::I { ns, nr, poll, pid, info } }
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
            body: Body::S { kind, nr, poll_final: PollFinal::Final(final_bit), info: Bytes::new() },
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
            body: Body::S { kind, nr, poll_final: PollFinal::Poll(poll), info: Bytes::new() },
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

    pub(crate) fn selected(&self) -> Selected {
        match &self.body {
            Body::S { kind: SupervisoryKind::Srej, nr, info, .. } => Selected::read(*nr, info),
            _ => Selected::Frames(vec![]),
        }
    }

    /// The information field payload.
    pub fn info(&self) -> &Bytes {
        self.body.info()
    }

    #[must_use]
    pub fn with_info(mut self, info: Bytes) -> Self {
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
        Self::command_u(dst, src, Unnumbered::Ui(pid), Poll::NoPoll)
            .with_info(Bytes::copy_from_slice(info))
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
        return Ok(decode_control_mod8(first, cr)?);
    }
    let second = binary::u8::<_, Error>.parse_next(input)?;
    Ok(decode_control_mod128([first, second], cr)?)
}

/// What follows the addresses: the control field, the PID an I or UI
/// frame carries, and the information.
fn body(input: &mut Input<'_>, cr: CommandResponse, modulus: Modulus) -> Result<Body, Error> {
    let control = control(input, cr, modulus)?;
    Body::read(control, input)
}

fn peek_unnumbered(input: &mut Input<'_>, cr: CommandResponse) -> Result<Body, Error> {
    peek(|input: &mut Input<'_>| body(input, cr, Modulus::Mod8)).parse_next(input)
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
        if first & 0x03 == 0x03 {
            peek_unnumbered(input, path.command_response())?;
        }
        let rest = token::rest::<_, Error>.parse_next(input)?;
        Ok(Self { path, rest: Bytes::copy_from_slice(rest) })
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

    pub fn ui(&self) -> Option<Ui> {
        let mut input = Input::new(&self.rest);
        // A UI frame's control field is one byte under either modulus.
        let ControlField::U { kind: UnnumberedKind::Ui, poll_final } =
            control(&mut input, self.command_response(), Modulus::Mod8).ok()?
        else {
            return None;
        };
        let pid = pid(&mut input).ok()?;
        let info = self.rest.slice(wire::at(&input)..);
        Some(Ui { path: self.path.clone(), poll_final, pid, info })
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
        Ok(Frame { path: self.path, body })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ui {
    path: Path,
    poll_final: PollFinal,
    pid: Pid,
    info: Bytes,
}

impl Ui {
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn poll_final(&self) -> PollFinal {
        self.poll_final
    }

    pub fn pid(&self) -> Pid {
        self.pid
    }

    pub fn info(&self) -> &Bytes {
        &self.info
    }
}

impl From<Ui> for Frame {
    fn from(ui: Ui) -> Self {
        Self {
            path: ui.path,
            body: Body::U {
                kind: Unnumbered::Ui(ui.pid),
                poll_final: ui.poll_final,
                info: ui.info,
            },
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests;

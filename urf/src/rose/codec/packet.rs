//! ROSE packet parsing and encoding.
//!
//! Every ROSE packet has a 3-byte header:
//! - Byte 0: GFI (0x10) | LCI high nibble (`Byte0`)
//! - Byte 1: LCI low byte
//! - Byte 2: Packet type, with the sequence numbers for data
//!   (`DataByte`) and supervisory (`SupervisoryByte`) packets
//!
//! Reference: ITU-T X.25, Linux kernel net/rose/rose_subr.c

use bitfield_struct::bitfield;
use bytes::Bytes;
use std::fmt;

use crate::rose::Address;
use winnow::combinator::preceded;
use winnow::error::ParserError;
use winnow::prelude::*;
use winnow::{binary, token};

use crate::codec::{self, Input};
use urf_protocol::seq::Mod8;
use urf_protocol::seq::Seq;

// Wire constants (from Linux kernel include/net/rose.h).
const ADDR_LEN: usize = 5;
pub const DATA_HEADER: usize = 3;
const HEADER: usize = 3;
/// The address-lengths byte of a CALL REQUEST: two ten-digit addresses.
const ADDR_LENGTHS: u8 = 0xAA;

// Packet type identifiers.
const CALL_REQUEST: u8 = 0x0B;
const CALL_ACCEPTED: u8 = 0x0F;
const CLEAR_REQUEST: u8 = 0x13;
const CLEAR_CONFIRMATION: u8 = 0x17;
const RESET_REQUEST: u8 = 0x1B;
const RESET_CONFIRMATION: u8 = 0x1F;
const RESTART_REQUEST: u8 = 0xFB;
const RESTART_CONFIRMATION: u8 = 0xFF;
const DIAGNOSTIC: u8 = 0xF1;
const INTERRUPT: u8 = 0x23;
const INTERRUPT_CONFIRMATION: u8 = 0x27;
const RR: u8 = 0x01;
const RNR: u8 = 0x05;
const REJ: u8 = 0x09;

/// The header's first byte: `[Q:1][D:1][modulo:2][LCI-hi:4]`, the
/// GFI in the high nibble.
#[bitfield(u8)]
#[derive(PartialEq, Eq)]
struct Byte0 {
    /// Bits 0-3: the high four bits of the LCI.
    #[bits(4)]
    lci_hi: u8,
    /// Bits 4-5: the sequence numbering, [`MODULO_8`] or [`MODULO_128`].
    #[bits(2)]
    modulo: u8,
    /// Bit 6: delivery confirmation requested, which ROSE does not do.
    d: bool,
    /// Bit 7: qualified data.
    q: bool,
}

/// The modulo field of a packet numbered modulo 8, as ROSE's are.
const MODULO_8: u8 = 0b01;
/// The modulo field of a packet numbered modulo 128, not supported here.
const MODULO_128: u8 = 0b10;

/// A data packet's type byte: `[N(R):3][M:1][N(S):3][0:1]`.
#[bitfield(u8)]
#[derive(PartialEq, Eq)]
struct DataByte {
    /// Bit 0: clear for data.
    #[bits(1)]
    data_marker: u8,
    /// Bits 1-3: N(S).
    #[bits(3)]
    ns: u8,
    /// Bit 4: more data follows.
    more: bool,
    /// Bits 5-7: N(R).
    #[bits(3)]
    nr: u8,
}

/// A supervisory packet's type byte: `[N(R):3][kind:5]`, the kind
/// [`RR`], [`RNR`] or [`REJ`].
#[bitfield(u8)]
#[derive(PartialEq, Eq)]
struct SupervisoryByte {
    /// Bits 0-4: which supervisory packet.
    #[bits(5)]
    kind: u8,
    /// Bits 5-7: N(R).
    #[bits(3)]
    nr: u8,
}

/// A three-bit field is a number modulo 8.
fn three_bits(value: u8) -> Seq<Mod8> {
    Seq::wrapping(value, Mod8)
}

/// 12-bit Logical Channel Identifier.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Lci(u16);

/// A logical channel number that does not fit twelve bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("logical channel {0} does not fit twelve bits")]
pub struct LciTooLarge(pub u16);

impl TryFrom<u16> for Lci {
    type Error = LciTooLarge;

    fn try_from(value: u16) -> Result<Self, Self::Error> {
        if value <= 0x0FFF { Ok(Self(value)) } else { Err(LciTooLarge(value)) }
    }
}

impl Lci {
    /// The raw 12-bit value.
    pub fn value(self) -> u16 {
        self.0
    }

    /// LCI zero (used for restart/diagnostic packets).
    pub const ZERO: Self = Self(0);

    /// The channel the header's twelve bits name.
    const fn from_wire(hi_nibble: u8, lo: u8) -> Self {
        Self(u16::from_be_bytes([hi_nibble, lo]))
    }

    /// The high four bits, for the header's first byte.
    const fn hi_nibble(self) -> u8 {
        (self.0 >> 8) as u8
    }

    const fn lo(self) -> u8 {
        (self.0 & 0xFF) as u8
    }
}

impl fmt::Debug for Lci {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Lci({})", self.0)
    }
}

impl fmt::Display for Lci {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

pub const INTERRUPT_DATA_MOST: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InterruptData(Bytes);

impl InterruptData {
    pub fn new(data: Bytes) -> Option<Self> {
        (1..=INTERRUPT_DATA_MOST).contains(&data.len()).then_some(Self(data))
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl From<InterruptData> for Bytes {
    fn from(data: InterruptData) -> Self {
        data.0
    }
}

/// ROSE clear cause codes.  `Other` is any code without a variant of its
/// own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, num_enum::IntoPrimitive, num_enum::FromPrimitive)]
#[repr(u8)]
pub enum Cause {
    /// 0x00: the DTE cleared the call.
    DteOriginated = 0x00,
    /// 0x01: number busy.
    NumberBusy = 0x01,
    /// 0x03: invalid facility request.
    InvalidFacility = 0x03,
    /// 0x05: network congestion.
    NetworkCongestion = 0x05,
    /// 0x09: out of order.
    OutOfOrder = 0x09,
    /// 0x0B: access barred.
    AccessBarred = 0x0B,
    /// 0x0D: not obtainable.
    NotObtainable = 0x0D,
    /// 0x11: remote procedure error.
    RemoteProcedure = 0x11,
    /// 0x13: local procedure error.
    LocalProcedure = 0x13,
    /// 0x39: ship absent.
    ShipAbsent = 0x39,
    /// Any other code, as it came.
    #[num_enum(catch_all)]
    Other(u8),
}

/// The names X.25 gives to clear causes, by code.
const CAUSE_NAMES: [(u8, &str); 10] = [
    (0x00, "DTE originated"),
    (0x01, "number busy"),
    (0x03, "invalid facility request"),
    (0x05, "network congestion"),
    (0x09, "out of order"),
    (0x0B, "access barred"),
    (0x0D, "not obtainable"),
    (0x11, "remote procedure error"),
    (0x13, "local procedure error"),
    (0x39, "ship absent"),
];

/// Shows a cause by its X.25 name, or by its code if it has none.
impl fmt::Display for Cause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        named(f, &CAUSE_NAMES, u8::from(*self))
    }
}

impl Cause {
    fn to_byte(self) -> u8 {
        u8::from(self)
    }
}

fn named(f: &mut fmt::Formatter<'_>, names: &[(u8, &str)], code: u8) -> fmt::Result {
    match names.iter().find(|(named, _)| *named == code) {
        Some((_, name)) => f.write_str(name),
        None => write!(f, "cause {code:#04X}"),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, num_enum::IntoPrimitive, num_enum::FromPrimitive)]
#[repr(u8)]
pub enum ResetCause {
    DteOriginated = 0x00,
    OutOfOrder = 0x01,
    RemoteProcedure = 0x03,
    LocalProcedure = 0x05,
    NetworkCongestion = 0x07,
    RemoteDteOperational = 0x09,
    NetworkOperational = 0x0F,
    IncompatibleDestination = 0x11,
    NetworkOutOfOrder = 0x1D,
    #[num_enum(catch_all)]
    Other(u8),
}

const RESET_CAUSE_NAMES: [(u8, &str); 9] = [
    (0x00, "DTE originated"),
    (0x01, "out of order"),
    (0x03, "remote procedure error"),
    (0x05, "local procedure error"),
    (0x07, "network congestion"),
    (0x09, "remote DTE operational"),
    (0x0F, "network operational"),
    (0x11, "incompatible destination"),
    (0x1D, "network out of order"),
];

impl fmt::Display for ResetCause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        named(f, &RESET_CAUSE_NAMES, u8::from(*self))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, num_enum::IntoPrimitive, num_enum::FromPrimitive)]
#[repr(u8)]
pub enum RestartCause {
    DteOriginated = 0x00,
    LocalProcedure = 0x01,
    NetworkCongestion = 0x03,
    NetworkOperational = 0x07,
    #[num_enum(catch_all)]
    Other(u8),
}

const RESTART_CAUSE_NAMES: [(u8, &str); 4] = [
    (0x00, "DTE originated"),
    (0x01, "local procedure error"),
    (0x03, "network congestion"),
    (0x07, "network operational"),
];

impl fmt::Display for RestartCause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        named(f, &RESTART_CAUSE_NAMES, u8::from(*self))
    }
}

/// Parsed ROSE packet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packet {
    /// Logical Channel Identifier.
    pub lci: Lci,
    /// Packet body (type-specific fields).
    pub body: PacketBody,
}

/// ROSE packet type variants.
#[derive(Debug, Clone, PartialEq, Eq, strum::IntoStaticStr)]
pub enum PacketBody {
    /// Call Request: establish a virtual call.
    #[strum(serialize = "call request")]
    CallRequest {
        /// The called address.
        dest: Address,
        /// The caller's address.
        src: Address,
        /// Raw facilities bytes (parsed separately if needed).
        facilities: Bytes,
    },
    /// Call Accepted: accept an incoming call.
    #[strum(serialize = "call accepted")]
    CallAccepted,
    /// Clear Request: tear down a virtual call.
    #[strum(serialize = "clear request")]
    ClearRequest {
        /// Why.
        cause: Cause,
        /// The diagnostic code.
        diagnostic: u8,
        /// The encoded facilities, in which the node clearing the call may
        /// say where it failed.  Empty when an end simply hangs up.
        facilities: Bytes,
    },
    /// Clear Confirmation: acknowledge clear.
    #[strum(serialize = "clear confirmation")]
    ClearConfirmation,
    /// Reset Request: reset a virtual circuit.
    #[strum(serialize = "reset request")]
    ResetRequest {
        /// Why.
        cause: ResetCause,
        /// The diagnostic code.
        diagnostic: u8,
    },
    /// Reset Confirmation.
    #[strum(serialize = "reset confirmation")]
    ResetConfirmation,
    /// Restart Request, on LCI 0: every virtual call to the neighbor
    /// is cleared.
    #[strum(serialize = "restart request")]
    RestartRequest {
        /// Why.
        cause: RestartCause,
        /// The diagnostic code.
        diagnostic: u8,
    },
    /// Restart Confirmation.
    #[strum(serialize = "restart confirmation")]
    RestartConfirmation,
    /// Data packet with sequence numbers.
    #[strum(serialize = "data")]
    Data {
        /// Send sequence number N(S), 0–7.
        ns: Seq<Mod8>,
        /// Receive sequence number N(R), 0–7.
        nr: Seq<Mod8>,
        /// Qualified data flag.
        q: bool,
        /// More data flag.
        more: bool,
        /// User data.
        data: Bytes,
    },
    /// Receiver Ready.
    #[strum(serialize = "RR")]
    Rr {
        /// N(R): the sequence number expected next.
        nr: Seq<Mod8>,
    },
    /// Receiver Not Ready.
    #[strum(serialize = "RNR")]
    Rnr {
        /// N(R): the sequence number expected next.
        nr: Seq<Mod8>,
    },
    /// Reject: send again from N(R).
    #[strum(serialize = "REJ")]
    Rej {
        /// N(R): the sequence number expected next.
        nr: Seq<Mod8>,
    },
    /// Diagnostic packet (LCI=0).
    #[strum(serialize = "diagnostic")]
    Diagnostic {
        /// The diagnostic code.
        code: u8,
        explanation: Bytes,
    },
    #[strum(serialize = "interrupt")]
    Interrupt { data: InterruptData },
    #[strum(serialize = "interrupt confirmation")]
    InterruptConfirmation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    CallRequest,
    CallAccepted,
    ClearRequest { cause: Cause },
    ClearConfirmation,
    ResetRequest,
    ResetConfirmation,
    Data { length: usize },
    FlowControl,
    Interrupt,
    InterruptConfirmation,
    Other(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Numbered {
    Data { ns: Seq<Mod8>, nr: Seq<Mod8> },
    Acknowledgment { nr: Seq<Mod8> },
    Reject { nr: Seq<Mod8> },
}

impl Numbered {
    pub fn nr(self) -> Seq<Mod8> {
        match self {
            Self::Data { nr, .. } | Self::Acknowledgment { nr } | Self::Reject { nr } => nr,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unread {
    pub lci: Lci,
    pub kind: Kind,
    octets: Bytes,
}

impl Unread {
    pub fn parse(octets: Bytes) -> Option<Self> {
        let [byte0, lci_lo, type_byte, rest @ ..] = &octets[..] else {
            return None;
        };
        let byte0 = Byte0::from_bits(*byte0);
        let lci = Lci::from_wire(byte0.lci_hi(), *lci_lo);
        let kind = kind(byte0, *type_byte, rest);
        Some(Self { lci, kind, octets })
    }

    pub fn numbered(&self) -> Option<Numbered> {
        let [byte0, _, type_byte, ..] = self.octets[..] else {
            return None;
        };
        if Byte0::from_bits(byte0).modulo() != MODULO_8 {
            return None;
        }
        match self.kind {
            Kind::Data { .. } => {
                let data = DataByte::from_bits(type_byte);
                Some(Numbered::Data { ns: three_bits(data.ns()), nr: three_bits(data.nr()) })
            }
            Kind::FlowControl => {
                let supervisory = SupervisoryByte::from_bits(type_byte);
                let nr = three_bits(supervisory.nr());
                match supervisory.kind() {
                    REJ => Some(Numbered::Reject { nr }),
                    _ => Some(Numbered::Acknowledgment { nr }),
                }
            }
            _ => None,
        }
    }

    pub fn on(self, lci: Lci) -> Bytes {
        let mut octets = Vec::from(self.octets);
        octets[0] = Byte0::from_bits(octets[0]).with_lci_hi(lci.hi_nibble()).into_bits();
        octets[1] = lci.lo();
        Bytes::from(octets)
    }

    #[must_use]
    pub fn with_cause(self, cause: Cause) -> Self {
        let Kind::ClearRequest { .. } = self.kind else {
            return self;
        };
        let mut octets = Vec::from(self.octets);
        if let Some(octet) = octets.get_mut(HEADER) {
            *octet = cause.to_byte();
        }
        Self { kind: Kind::ClearRequest { cause }, octets: Bytes::from(octets), ..self }
    }
}

const FIXED_KINDS: [(u8, Kind); 7] = [
    (CALL_REQUEST, Kind::CallRequest),
    (CALL_ACCEPTED, Kind::CallAccepted),
    (CLEAR_CONFIRMATION, Kind::ClearConfirmation),
    (RESET_REQUEST, Kind::ResetRequest),
    (RESET_CONFIRMATION, Kind::ResetConfirmation),
    (INTERRUPT, Kind::Interrupt),
    (INTERRUPT_CONFIRMATION, Kind::InterruptConfirmation),
];

fn kind(byte0: Byte0, type_byte: u8, rest: &[u8]) -> Kind {
    if let Some((_, fixed)) = FIXED_KINDS.iter().find(|(byte, _)| *byte == type_byte) {
        return *fixed;
    }
    if type_byte == CLEAR_REQUEST {
        return Kind::ClearRequest { cause: Cause::from(rest.first().copied().unwrap_or(0)) };
    }
    if DataByte::from_bits(type_byte).data_marker() == 0 {
        let second_sequence_octet = usize::from(byte0.modulo() == MODULO_128);
        return Kind::Data { length: rest.len().saturating_sub(second_sequence_octet) };
    }
    match SupervisoryByte::from_bits(type_byte).kind() {
        RR | RNR | REJ => Kind::FlowControl,
        _ => Kind::Other(type_byte),
    }
}

/// ROSE packet parse error.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// Packet too short for the header.
    #[error("ROSE packet too short")]
    TooShort,
    /// The GFI asks for delivery confirmation (the D bit), which
    /// amateur ROSE does not do.
    #[error("ROSE packet asks for delivery confirmation")]
    DeliveryConfirmation,
    /// The GFI says modulo-128 sequencing; ROSE is modulo 8.
    #[error("ROSE packet numbered modulo 128")]
    Modulo128,
    /// GFI field is not 0x10 (or 0x90 with Q bit).
    #[error("bad ROSE GFI: 0x{0:02X}")]
    BadGfi(u8),
    /// Call Request is too short for addresses.
    #[error("ROSE Call Request truncated")]
    CallRequestTruncated,
    /// A CALL REQUEST whose address-lengths byte is not two ten-digit
    /// addresses.
    #[error("ROSE Call Request address lengths 0x{0:02X}, not two of ten digits")]
    AddressLengths(u8),
    /// An address in a CALL REQUEST with a digit above nine.
    #[error("ROSE Call Request called address with a digit above nine")]
    BadCalledAddress,
    #[error("ROSE Call Request calling address with a digit above nine")]
    BadCallingAddress,
    /// Unknown packet type identifier.
    #[error("unknown ROSE packet type: 0x{0:02X}")]
    UnknownType(u8),
    #[error("ROSE INTERRUPT with {0} octets of user data, not one to {INTERRUPT_DATA_MOST}")]
    InterruptLength(usize),
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{error}")]
pub struct Refused {
    pub header: Bytes,
    pub error: Error,
}

impl Refused {
    fn with_header_of(data: &[u8]) -> impl FnOnce(Error) -> Self + '_ {
        |error| Self { header: Bytes::copy_from_slice(&data[..data.len().min(HEADER)]), error }
    }

    pub fn lci(&self) -> Option<Lci> {
        match self.header[..] {
            [byte0, lci_lo, ..] => Some(Lci::from_wire(Byte0::from_bits(byte0).lci_hi(), lci_lo)),
            _ => None,
        }
    }
}

impl<'a> ParserError<Input<'a>> for Error {
    type Inner = Self;

    /// Reached only when a byte of the header is needed and none is left.
    fn from_input(_: &Input<'a>) -> Self {
        Self::TooShort
    }

    fn into_inner(self) -> Result<Self, Self> {
        Ok(self)
    }
}

/// The next byte, or `default` if the packet has ended, because X.25 lets
/// a sender leave off trailing fields.
fn byte_or<'a>(default: u8) -> impl Parser<Input<'a>, u8, Error> {
    move |input: &mut Input<'a>| {
        if input.is_empty() { Ok(default) } else { binary::u8.parse_next(input) }
    }
}

/// A cause and its diagnostic, each zero if absent.
fn cause_and_diagnostic<C: From<u8>>(input: &mut Input<'_>) -> Result<(C, u8), Error> {
    (byte_or(0).map(C::from), byte_or(0)).parse_next(input)
}

/// A CALL REQUEST's body: the address lengths, which must say two of
/// ten digits, the called and the calling address, and the
/// facilities.  One that ends inside the addresses is truncated.
fn call_request(input: &mut Input<'_>) -> Result<PacketBody, Error> {
    let (lengths, dest, src, facilities) =
        (binary::u8, codec::array::<ADDR_LEN, _>, codec::array::<ADDR_LEN, _>, token::rest)
            .parse_next(input)
            .map_err(|_: Error| Error::CallRequestTruncated)?;
    if lengths != ADDR_LENGTHS {
        return Err(Error::AddressLengths(lengths));
    }
    Ok(PacketBody::CallRequest {
        dest: Address::from_bytes(dest).map_err(|_| Error::BadCalledAddress)?,
        src: Address::from_bytes(src).map_err(|_| Error::BadCallingAddress)?,
        facilities: Bytes::copy_from_slice(facilities),
    })
}

/// A CLEAR REQUEST's body: the cause and diagnostic, an address-lengths
/// byte of zero, then the facilities, encoded as in a call request.  The
/// facilities are empty when an end simply hangs up.
fn clear_request(input: &mut Input<'_>) -> Result<PacketBody, Error> {
    let ((cause, diagnostic), facilities) =
        (cause_and_diagnostic, preceded(byte_or(0), token::rest)).parse_next(input)?;
    Ok(PacketBody::ClearRequest {
        cause,
        diagnostic,
        facilities: Bytes::copy_from_slice(facilities),
    })
}

const CONFIRMATIONS: [(u8, PacketBody); 4] = [
    (CLEAR_CONFIRMATION, PacketBody::ClearConfirmation),
    (RESET_CONFIRMATION, PacketBody::ResetConfirmation),
    (RESTART_CONFIRMATION, PacketBody::RestartConfirmation),
    (INTERRUPT_CONFIRMATION, PacketBody::InterruptConfirmation),
];

fn confirmation_or_flow_control(type_byte: u8) -> Result<PacketBody, Error> {
    if let Some((_, confirmation)) = CONFIRMATIONS.iter().find(|(byte, _)| *byte == type_byte) {
        return Ok(confirmation.clone());
    }
    let supervisory = SupervisoryByte::from_bits(type_byte);
    let nr = three_bits(supervisory.nr());
    match supervisory.kind() {
        RR => Ok(PacketBody::Rr { nr }),
        RNR => Ok(PacketBody::Rnr { nr }),
        REJ => Ok(PacketBody::Rej { nr }),
        _ => Err(Error::UnknownType(type_byte)),
    }
}

fn confirmation_type(confirmation: &PacketBody) -> Option<u8> {
    CONFIRMATIONS.iter().find(|(_, body)| body == confirmation).map(|(byte, _)| *byte)
}

fn interrupt(input: &mut Input<'_>) -> Result<PacketBody, Error> {
    let data = token::rest.parse_next(input)?;
    let data = InterruptData::new(Bytes::copy_from_slice(data))
        .ok_or(Error::InterruptLength(data.len()))?;
    Ok(PacketBody::Interrupt { data })
}

/// The type byte of a supervisory packet of `kind` acknowledging up
/// to `nr`.
fn supervisory(kind: u8, nr: Seq<Mod8>) -> u8 {
    SupervisoryByte::new().with_kind(kind).with_nr(nr.value()).into_bits()
}

impl Packet {
    /// Parse a ROSE packet from the info field of a PID 0x01 frame.
    pub fn parse(data: &[u8]) -> Result<Self, Refused> {
        Self::parser(&mut Input::new(data)).map_err(Refused::with_header_of(data))
    }

    /// The three-byte header, then the body that the type byte calls for.
    fn parser(input: &mut Input<'_>) -> Result<Self, Error> {
        let (byte0, lci_lo) = (binary::u8, binary::u8).parse_next(input)?;
        let byte0 = Byte0::from_bits(byte0);
        // GFI must be 0x10 (mod-8, no D bit) or 0x90 (mod-8 with Q
        // bit); what else it could ask for is refused by name.
        match byte0.modulo() {
            MODULO_8 => {}
            MODULO_128 => return Err(Error::Modulo128),
            _ => return Err(Error::BadGfi(byte0.with_lci_hi(0).into_bits())),
        }
        let type_byte = binary::u8.parse_next(input)?;
        match (byte0.d(), DataByte::from_bits(type_byte).data_marker() == 0) {
            (true, true) => return Err(Error::DeliveryConfirmation),
            (true, false) => return Err(Error::BadGfi(byte0.with_lci_hi(0).into_bits())),
            (false, _) => {}
        }
        let q = byte0.q();
        let lci = Lci::from_wire(byte0.lci_hi(), lci_lo);
        let body = match type_byte {
            CALL_REQUEST => call_request.parse_next(input)?,
            CALL_ACCEPTED => PacketBody::CallAccepted,
            CLEAR_REQUEST => clear_request.parse_next(input)?,
            RESET_REQUEST => cause_and_diagnostic
                .map(|(cause, diagnostic)| PacketBody::ResetRequest { cause, diagnostic })
                .parse_next(input)?,
            RESTART_REQUEST => cause_and_diagnostic
                .map(|(cause, diagnostic)| PacketBody::RestartRequest { cause, diagnostic })
                .parse_next(input)?,
            DIAGNOSTIC => (byte_or(0), token::rest)
                .map(|(code, explanation): (u8, &[u8])| PacketBody::Diagnostic {
                    code,
                    explanation: Bytes::copy_from_slice(explanation),
                })
                .parse_next(input)?,
            INTERRUPT => interrupt.parse_next(input)?,
            // A data packet: bit 0 clear, the sequence numbers in the
            // rest of the byte.
            b if DataByte::from_bits(b).data_marker() == 0 => {
                let data_byte = DataByte::from_bits(b);
                token::rest
                    .map(|data: &[u8]| PacketBody::Data {
                        ns: three_bits(data_byte.ns()),
                        nr: three_bits(data_byte.nr()),
                        q,
                        more: data_byte.more(),
                        data: Bytes::copy_from_slice(data),
                    })
                    .parse_next(input)?
            }
            b => confirmation_or_flow_control(b)?,
        };
        Ok(Packet { lci, body })
    }

    /// Encode this packet to bytes.
    pub fn encode(&self) -> Vec<u8> {
        let q = matches!(self.body, PacketBody::Data { q: true, .. });
        let byte0 = Byte0::new().with_lci_hi(self.lci.hi_nibble()).with_modulo(MODULO_8).with_q(q);
        let mut out = vec![byte0.into_bits(), self.lci.lo()];

        match &self.body {
            PacketBody::CallRequest { dest, src, facilities } => {
                out.extend_from_slice(&[CALL_REQUEST, ADDR_LENGTHS]);
                out.extend_from_slice(dest.as_bytes());
                out.extend_from_slice(src.as_bytes());
                out.extend_from_slice(facilities);
            }
            // No addresses and no facilities, as Linux writes it.
            PacketBody::CallAccepted => out.extend_from_slice(&[CALL_ACCEPTED, 0x00, 0x00]),
            PacketBody::ClearRequest { cause, diagnostic, facilities } => {
                out.extend_from_slice(&[CLEAR_REQUEST, cause.to_byte(), *diagnostic]);
                if !facilities.is_empty() {
                    out.push(0x00);
                    out.extend_from_slice(facilities);
                }
            }
            PacketBody::ResetRequest { cause, diagnostic } => {
                out.extend_from_slice(&[RESET_REQUEST, u8::from(*cause), *diagnostic]);
            }
            PacketBody::RestartRequest { cause, diagnostic } => {
                out.extend_from_slice(&[RESTART_REQUEST, u8::from(*cause), *diagnostic]);
            }
            confirmation @ (PacketBody::ClearConfirmation
            | PacketBody::ResetConfirmation
            | PacketBody::RestartConfirmation
            | PacketBody::InterruptConfirmation) => out.extend(confirmation_type(confirmation)),
            PacketBody::Diagnostic { code, explanation } => {
                out.extend_from_slice(&[DIAGNOSTIC, *code]);
                out.extend_from_slice(explanation);
            }
            PacketBody::Interrupt { data } => {
                out.push(INTERRUPT);
                out.extend_from_slice(data.as_bytes());
            }
            PacketBody::Data { ns, nr, more, data, .. } => {
                out.push(
                    DataByte::new()
                        .with_ns(ns.value())
                        .with_more(*more)
                        .with_nr(nr.value())
                        .into_bits(),
                );
                out.extend_from_slice(data);
            }
            PacketBody::Rr { nr } => out.push(supervisory(RR, *nr)),
            PacketBody::Rnr { nr } => out.push(supervisory(RNR, *nr)),
            PacketBody::Rej { nr } => out.push(supervisory(REJ, *nr)),
        }

        out
    }
}

#[cfg(test)]
mod tests;

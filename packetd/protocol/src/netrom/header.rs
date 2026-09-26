//! NET/ROM network and transport header parsing.
//!
//! Network header: origin callsign (7 bytes) + destination callsign
//! (7 bytes) + TTL (1 byte) = 15 bytes.
//!
//! Transport header: circuit index (1) + circuit ID (1) + TX seq (1)
//! + RX seq (1) + opcode/flags (1) = 5 bytes.
//!
//! Callsign fields use AX.25 shifted-ASCII encoding but the extension
//! bit (bit 0 of the SSID byte) has no chain-termination meaning.
//!
//! Opcode 0x00 is not a circuit's: the circuit index and id bytes
//! then name a protocol family and id, with no coordinating
//! authority (LinBPQ's BPQNRR.c): TheNet's L3RTT is 0x00/0x00, Xnet's
//! record route is 0x00/0x01, IP over NET/ROM is 0x0C/0x0C.  Such a
//! frame is a datagram, and [`Family`] names which.  INP3's RTT
//! message is not among them: LinBPQ sends it as an Information
//! frame with circuit 0/0 to `L3RTT` (see `inp3`).

use std::fmt;

use bitfield_struct::bitfield;

use winnow::binary;
use winnow::combinator::seq;
use winnow::error::{FromExternalError, ParserError};
use winnow::prelude::*;

use crate::station::{self, Ssid};
use crate::wire::{self, Input};

// ---------------------------------------------------------------------------
// NodeAddress
// ---------------------------------------------------------------------------

/// A NET/ROM node address: callsign + SSID in shifted-ASCII encoding.
///
/// Same 7-byte wire format as AX.25 address subfields, but the extension
/// bit (bit 0 of the SSID byte) is ignored — it has no chain-termination
/// meaning in NET/ROM headers.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct NodeAddress {
    pub(crate) id: station::Id,
}

impl NodeAddress {
    /// The seven bytes of a node address, as every NET/ROM parser
    /// reads them: shortness is the caller's to say.
    pub(crate) fn parser<'a, E: wire::Error<'a, station::DecodeError>>(
        input: &mut Input<'a>,
    ) -> Result<Self, E> {
        let (call, sb) = station::subfield(input)?;
        Ok(NodeAddress {
            id: station::Id {
                call,
                ssid: Ssid(sb.ssid()),
            },
        })
    }

    /// Parse 7 bytes as a NET/ROM node address.
    ///
    /// Same shifted-ASCII decoding as AX.25, but ignores the extension bit.
    pub fn parse(bytes: &[u8; 7]) -> Result<Self, DecodeError> {
        Self::parser(&mut Input::new(bytes.as_slice()))
    }

    /// Encode to 7 bytes: the station as AX.25 writes it, with the
    /// command bit and the extension bit clear.
    pub fn encode(&self) -> [u8; 7] {
        station::WireId::new(self.id, false).encode(false)
    }

    /// The station identity.
    pub fn id(&self) -> station::Id {
        self.id
    }
}

impl From<station::Id> for NodeAddress {
    fn from(id: station::Id) -> Self {
        Self { id }
    }
}

impl fmt::Display for NodeAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.id.fmt(f)
    }
}

/// Error decoding a NET/ROM node address.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DecodeError {
    /// Invalid shifted-ASCII character.
    #[error("invalid NET/ROM address byte 0x{raw:02X} at index {byte_index}")]
    InvalidChar {
        /// Where in the address.
        byte_index: usize,
        /// The byte as it came.
        raw: u8,
    },
    /// All-space callsign (empty).
    #[error("empty callsign in NET/ROM address")]
    EmptyCallsign,
    /// Fewer than seven bytes, where an address is parsed on its own.
    #[error("NET/ROM address shorter than seven bytes")]
    TooShort,
}

impl From<station::DecodeError> for DecodeError {
    fn from(error: station::DecodeError) -> Self {
        match error {
            station::DecodeError::InvalidChar { byte_index, raw } => {
                Self::InvalidChar { byte_index, raw }
            }
            station::DecodeError::Callsign(_) => Self::EmptyCallsign,
            station::DecodeError::TooShort => Self::TooShort,
        }
    }
}

impl<'a> ParserError<Input<'a>> for DecodeError {
    type Inner = Self;

    /// Reached only when a byte of the address is wanted and none is
    /// left.
    fn from_input(_: &Input<'a>) -> Self {
        Self::TooShort
    }

    fn into_inner(self) -> Result<Self, Self> {
        Ok(self)
    }
}

impl<'a> FromExternalError<Input<'a>, station::DecodeError> for DecodeError {
    fn from_external_error(_: &Input<'a>, error: station::DecodeError) -> Self {
        error.into()
    }
}

// ---------------------------------------------------------------------------
// Network header
// ---------------------------------------------------------------------------

/// NET/ROM network header (15 bytes): routing information.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkHeader {
    /// Origin node address.
    pub(crate) origin: NodeAddress,
    /// Destination node address.
    pub(crate) destination: NodeAddress,
    /// Time-to-live (decremented at each hop).
    pub(crate) ttl: u8,
}

impl NetworkHeader {
    /// A header from `origin` to `destination` with `ttl` hops to live.
    pub fn new(origin: NodeAddress, destination: NodeAddress, ttl: u8) -> Self {
        Self {
            origin,
            destination,
            ttl,
        }
    }

    /// The node the frame came from.
    pub fn origin(&self) -> NodeAddress {
        self.origin
    }

    /// The node the frame is for.
    pub fn destination(&self) -> NodeAddress {
        self.destination
    }

    /// Hops the frame may still take.
    pub fn ttl(&self) -> u8 {
        self.ttl
    }

    /// The fifteen bytes of a network header.
    pub(crate) fn parser(input: &mut Input<'_>) -> Result<Self, Error> {
        seq! {NetworkHeader {
            origin: NodeAddress::parser,
            destination: NodeAddress::parser,
            ttl: binary::u8,
        }}
        .parse_next(input)
    }

    /// Parse 15 bytes as a network header.
    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        Self::parser(&mut Input::new(bytes))
    }

    /// Encode to 15 bytes.
    pub fn encode(&self) -> [u8; 15] {
        let mut out = [0u8; 15];
        out[0..7].copy_from_slice(&self.origin.encode());
        out[7..14].copy_from_slice(&self.destination.encode());
        out[14] = self.ttl;
        out
    }
}

// ---------------------------------------------------------------------------
// Transport header
// ---------------------------------------------------------------------------

/// The opcode LinBPQ asks for a service by number under: 8,
/// `L4CREQX` in `asmstrucs.h`.  Not one of NET/ROM's, and not
/// spoken here — named so that a frame carrying it is refused for
/// the reason it deserves rather than as an unknown opcode.
const SERVICE_BY_NUMBER: u8 = 8;

/// NET/ROM transport opcodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, strum::FromRepr)]
#[repr(u8)]
pub enum Opcode {
    /// Datagram (0x00): not a circuit's; the index and id bytes name
    /// a [`Family`].
    Datagram = 0x00,
    /// Connect request (0x01).
    ConnectRequest = 0x01,
    /// Connect acknowledge (0x02).
    ConnectAck = 0x02,
    /// Disconnect request (0x03).
    DisconnectRequest = 0x03,
    /// Disconnect acknowledge (0x04).
    DisconnectAck = 0x04,
    /// Information (0x05).
    Information = 0x05,
    /// Information acknowledge (0x06).
    InformationAck = 0x06,
    /// Reset (0x07): the sender has no circuit by the pair this names.
    /// Not in the NET/ROM specification: Paula's extension, in G8PZT's
    /// Xrouter, which LinBPQ sends for a frame naming a circuit it does
    /// not have (L4RESET, asmstrucs.h) and Linux too, behind
    /// netrom_reset_circuit.
    Reset = 0x07,
}

/// A protocol family and id, which is what the circuit index and id
/// bytes are under opcode 0x00.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Family {
    /// The protocol family.
    pub family: u8,
    /// The id within the family.
    pub id: u8,
}

impl Family {
    /// TheNet's layer-3 round-trip-time measurement.
    pub const L3RTT: Self = Self {
        family: 0x00,
        id: 0x00,
    };
    /// Xnet's NET/ROM record route.
    pub(crate) const NRR: Self = Self {
        family: 0x00,
        id: 0x01,
    };
    /// IP over NET/ROM.
    pub const IP: Self = Self {
        family: 0x0C,
        id: 0x0C,
    };
}

impl fmt::Display for Family {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::L3RTT => f.write_str("L3RTT"),
            Self::NRR => f.write_str("NRR"),
            Self::IP => f.write_str("IP"),
            Self { family, id } => write!(f, "family 0x{family:02X} id 0x{id:02X}"),
        }
    }
}

/// The transport header's fifth byte: the opcode in the low nibble,
/// bit 4 unused, then the more-follows, NAK and choke flags.
#[bitfield(u8)]
#[derive(PartialEq, Eq)]
struct OpcodeByte {
    #[bits(4)]
    opcode: u8,
    #[bits(1)]
    __: u8,
    more_follows: bool,
    nak: bool,
    choke: bool,
}

/// NET/ROM transport header (5 bytes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransportHeader {
    /// Local circuit index.
    pub(crate) circuit_index: u8,
    /// Local circuit ID.
    pub(crate) circuit_id: u8,
    /// TX sequence number (or remote circuit index in connect-ack).
    pub(crate) tx_seq: u8,
    /// RX sequence number (or remote circuit ID in connect-ack).
    pub(crate) rx_seq: u8,
    /// Opcode.
    pub(crate) opcode: Opcode,
    /// More-follows flag (bit 5).
    pub(crate) more_follows: bool,
    /// NAK flag (bit 6).
    pub(crate) nak: bool,
    /// Choke flag (bit 7): "stop sending" for info/info-ack,
    /// "connection refused" for connect-ack.
    pub(crate) choke: bool,
}

impl TransportHeader {
    /// A header for a circuit, with no flags set.
    pub fn new(circuit_index: u8, circuit_id: u8, tx_seq: u8, rx_seq: u8, opcode: Opcode) -> Self {
        Self {
            circuit_index,
            circuit_id,
            tx_seq,
            rx_seq,
            opcode,
            more_follows: false,
            nak: false,
            choke: false,
        }
    }

    /// The same header with these flags.
    #[must_use]
    pub fn with_flags(mut self, more_follows: bool, nak: bool, choke: bool) -> Self {
        self.more_follows = more_follows;
        self.nak = nak;
        self.choke = choke;
        self
    }

    /// A datagram's header: opcode 0x00, and the family in the index
    /// and id bytes.  What the sequence bytes mean is the family's.
    pub fn datagram(family: Family, tx_seq: u8, rx_seq: u8) -> Self {
        Self::new(family.family, family.id, tx_seq, rx_seq, Opcode::Datagram)
    }

    /// The family, where the header is a datagram's.
    pub fn family(&self) -> Option<Family> {
        (self.opcode == Opcode::Datagram).then_some(Family {
            family: self.circuit_index,
            id: self.circuit_id,
        })
    }

    /// The recipient's circuit index.
    pub fn circuit_index(&self) -> u8 {
        self.circuit_index
    }

    /// The recipient's circuit id: which use of the index.
    pub fn circuit_id(&self) -> u8 {
        self.circuit_id
    }

    /// The frame's own sequence number.
    pub fn tx_seq(&self) -> u8 {
        self.tx_seq
    }

    /// The sequence number the sender expects next.
    pub fn rx_seq(&self) -> u8 {
        self.rx_seq
    }

    /// What the frame is.
    pub fn opcode(&self) -> Opcode {
        self.opcode
    }

    /// Whether more of the same message follows.
    pub fn more_follows(&self) -> bool {
        self.more_follows
    }

    /// Whether the sender asks for `rx_seq` to be sent again.
    pub fn nak(&self) -> bool {
        self.nak
    }

    /// Whether the sender asks for nothing more to be sent.
    pub fn choke(&self) -> bool {
        self.choke
    }

    /// The five bytes of a transport header.
    pub(crate) fn parser(input: &mut Input<'_>) -> Result<Self, Error> {
        let (circuit_index, circuit_id, tx_seq, rx_seq, byte) = (
            binary::u8,
            binary::u8,
            binary::u8,
            binary::u8,
            binary::u8.map(OpcodeByte::from_bits),
        )
            .parse_next(input)?;
        // A neighbor asking for a service by number, under an opcode
        // of LinBPQ's own (L4CREQX, asmstrucs.h:45), with the number
        // in the sequence bytes a connect request has no use for:
        // RX seq the high byte, TX seq the low one (L4Code.c:2188).
        // Named rather than spoken: this station addresses a service
        // by the callsign it answers at, so there is nothing to look
        // a number up in.  Naming it is what lets the refusal say so
        // (usrv-vpx.5).
        if byte.opcode() == SERVICE_BY_NUMBER {
            let service = u16::from_be_bytes([rx_seq, tx_seq]);
            return Err(Error::ServiceByNumber { service });
        }
        let opcode = Opcode::from_repr(byte.opcode()).ok_or(Error::UnknownOpcode(byte.opcode()))?;
        Ok(TransportHeader {
            circuit_index,
            circuit_id,
            tx_seq,
            rx_seq,
            opcode,
            more_follows: byte.more_follows(),
            nak: byte.nak(),
            choke: byte.choke(),
        })
    }

    /// Parse 5 bytes as a transport header.
    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        Self::parser(&mut Input::new(bytes))
    }

    /// Encode to 5 bytes.
    pub fn encode(&self) -> [u8; 5] {
        let opcode_byte = OpcodeByte::new()
            .with_opcode(self.opcode as u8)
            .with_more_follows(self.more_follows)
            .with_nak(self.nak)
            .with_choke(self.choke)
            .into_bits();
        [
            self.circuit_index,
            self.circuit_id,
            self.tx_seq,
            self.rx_seq,
            opcode_byte,
        ]
    }

    /// Whether choke means "connection refused" (connect-ack) vs
    /// "stop sending" (info/info-ack).
    pub fn is_connection_refused(&self) -> bool {
        self.choke && self.opcode == Opcode::ConnectAck
    }
}

// ---------------------------------------------------------------------------
// What a connect request and its acknowledgment say
// ---------------------------------------------------------------------------

/// The information of a connect request: the window proposed, the
/// operator the circuit is for, the node asking, and the T1 a BPQ node
/// or Linux adds after them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConnectRequestInfo {
    /// The window proposed.
    pub window: u8,
    /// The operator the circuit is for.
    pub user: station::Id,
    /// The node asking.
    pub node: station::Id,
    /// The asking node's circuit T1, where it says.
    pub t1: Option<CircuitT1>,
}

/// The circuit T1 a BPQ node puts after a connect request's fifteen
/// bytes, and Linux reads and writes too: whole seconds in the low
/// twelve bits of two octets, low octet first.  LinBPQ keeps 0x40 of
/// the second octet for its compression flag and reads only the bottom
/// four bits of it (L4Code.c:509-514, :2037-2044; af_netrom.c:1008;
/// nr_subr.c:174).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CircuitT1(u16);

impl CircuitT1 {
    /// The most the field holds: twelve bits of seconds.
    const MAX: u16 = 0x0FFF;

    /// A T1 of `seconds`, if the field can hold it.
    pub fn new(seconds: u16) -> Option<Self> {
        (seconds <= Self::MAX).then_some(Self(seconds))
    }

    /// `t1` in whole seconds, rounded up, as much of it as the field
    /// holds.
    pub fn whole_seconds(t1: std::time::Duration) -> Self {
        let seconds = t1.as_secs() + u64::from(t1.subsec_nanos() > 0);
        Self(u16::try_from(seconds).map_or(Self::MAX, |seconds| seconds.min(Self::MAX)))
    }

    /// The T1 as a duration.
    pub fn duration(self) -> std::time::Duration {
        std::time::Duration::from_secs(u64::from(self.0))
    }

    /// The field's two octets, low first.
    fn parser(input: &mut Input<'_>) -> Result<Self, Error> {
        binary::le_u16
            .map(|field| Self(field & Self::MAX))
            .parse_next(input)
    }
}

impl ConnectRequestInfo {
    /// The information of a connect request: the window, then the
    /// user's and the node's addresses, then the T1, where there is
    /// one.
    pub(crate) fn parser(input: &mut Input<'_>) -> Result<Self, Error> {
        seq! {Self {
            window: binary::u8,
            user: NodeAddress::parser.map(|address: NodeAddress| address.id),
            node: NodeAddress::parser.map(|address: NodeAddress| address.id),
            t1: winnow::combinator::opt(CircuitT1::parser),
        }}
        .parse_next(input)
    }

    /// The information of a connect request, off the wire.
    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        Self::parser(&mut Input::new(bytes))
    }

    /// The request's information: fifteen bytes, and two more with a
    /// T1.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(17);
        out.push(self.window);
        out.extend_from_slice(&NodeAddress::from(self.user).encode());
        out.extend_from_slice(&NodeAddress::from(self.node).encode());
        if let Some(CircuitT1(seconds)) = self.t1 {
            out.extend_from_slice(&seconds.to_le_bytes());
        }
        out
    }
}

/// The information of a connect acknowledgment: the window accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ConnectAckInfo {
    pub window: u8,
}

impl ConnectAckInfo {
    /// The information of a connect acknowledgment.
    pub(crate) fn parser(input: &mut Input<'_>) -> Result<Self, Error> {
        binary::u8.map(|window| Self { window }).parse_next(input)
    }

    /// The information of a connect acknowledgment, off the wire.
    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        Self::parser(&mut Input::new(bytes))
    }

    /// The one byte of the acknowledgment's information.
    pub fn encode(self) -> [u8; 1] {
        [self.window]
    }
}

// ---------------------------------------------------------------------------
// Error
// ---------------------------------------------------------------------------

/// Error parsing a NET/ROM header.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// Not enough bytes.
    #[error("NET/ROM header too short: {0} bytes")]
    TooShort(usize),
    /// Node address decode failure.
    #[error("NET/ROM address error: {0}")]
    Address(#[source] DecodeError),
    /// Unknown transport opcode.
    #[error("unknown NET/ROM opcode: 0x{0:02X}")]
    UnknownOpcode(u8),
    /// A neighbor asked for a service by number rather than by
    /// the callsign it answers at.  LinBPQ does this; NET/ROM does
    /// not, and this station has no number to look up.
    #[error(
        "service {service} asked for by number (LinBPQ's CREQX); this station addresses a service by callsign"
    )]
    ServiceByNumber {
        /// The number asked for.
        service: u16,
    },
}

impl<'a> ParserError<Input<'a>> for Error {
    type Inner = Self;

    /// Reached only when a header byte is wanted and none is left: the
    /// frame, or the header parsed on its own, is this long.
    fn from_input(input: &Input<'a>) -> Self {
        Self::TooShort(wire::whole(input))
    }

    fn into_inner(self) -> Result<Self, Self> {
        Ok(self)
    }
}

impl<'a> FromExternalError<Input<'a>, station::DecodeError> for Error {
    fn from_external_error(_: &Input<'a>, error: station::DecodeError) -> Self {
        Self::Address(error.into())
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests;

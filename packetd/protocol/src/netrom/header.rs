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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Opcode {
    /// Datagram (0x00): not a circuit's; the index and id bytes name
    /// a [`Family`].
    Datagram,
    /// Connect request (0x01).
    ConnectRequest,
    /// Connect acknowledge (0x02).
    ConnectAck,
    /// Disconnect request (0x03).
    DisconnectRequest,
    /// Disconnect acknowledge (0x04).
    DisconnectAck,
    /// Information (0x05).
    Information,
    /// Information acknowledge (0x06).
    InformationAck,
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

impl Opcode {
    fn from_byte(b: u8) -> Option<Self> {
        match b & 0x0F {
            0x00 => Some(Self::Datagram),
            0x01 => Some(Self::ConnectRequest),
            0x02 => Some(Self::ConnectAck),
            0x03 => Some(Self::DisconnectRequest),
            0x04 => Some(Self::DisconnectAck),
            0x05 => Some(Self::Information),
            0x06 => Some(Self::InformationAck),
            _ => None,
        }
    }

    fn to_byte(self) -> u8 {
        match self {
            Self::Datagram => 0x00,
            Self::ConnectRequest => 0x01,
            Self::ConnectAck => 0x02,
            Self::DisconnectRequest => 0x03,
            Self::DisconnectAck => 0x04,
            Self::Information => 0x05,
            Self::InformationAck => 0x06,
        }
    }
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
        let (circuit_index, circuit_id, tx_seq, rx_seq, opcode_byte) =
            (binary::u8, binary::u8, binary::u8, binary::u8, binary::u8).parse_next(input)?;
        // A neighbor asking for a service by number, under an opcode
        // of LinBPQ's own (L4CREQX, asmstrucs.h:45), with the number
        // in the sequence bytes a connect request has no use for:
        // RX seq the high byte, TX seq the low one (L4Code.c:2188).
        // Named rather than spoken: this station addresses a service
        // by the callsign it answers at, so there is nothing to look
        // a number up in.  Naming it is what lets the refusal say so
        // (usrv-vpx.5).
        if opcode_byte & 0x0F == SERVICE_BY_NUMBER {
            let service = u16::from(rx_seq) << 8 | u16::from(tx_seq);
            return Err(Error::ServiceByNumber { service });
        }
        let opcode =
            Opcode::from_byte(opcode_byte).ok_or(Error::UnknownOpcode(opcode_byte & 0x0F))?;
        Ok(TransportHeader {
            circuit_index,
            circuit_id,
            tx_seq,
            rx_seq,
            opcode,
            more_follows: opcode_byte & 0x20 != 0,
            nak: opcode_byte & 0x40 != 0,
            choke: opcode_byte & 0x80 != 0,
        })
    }

    /// Parse 5 bytes as a transport header.
    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        Self::parser(&mut Input::new(bytes))
    }

    /// Encode to 5 bytes.
    pub fn encode(&self) -> [u8; 5] {
        let opcode_byte = self.opcode.to_byte()
            | (u8::from(self.more_follows) << 5)
            | (u8::from(self.nak) << 6)
            | (u8::from(self.choke) << 7);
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
/// operator the circuit is for, and the node asking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConnectRequestInfo {
    /// The window proposed.
    pub window: u8,
    /// The operator the circuit is for.
    pub user: station::Id,
    /// The node asking.
    pub node: station::Id,
}

impl ConnectRequestInfo {
    /// The information of a connect request: the window, then the
    /// user's and the node's addresses.
    pub(crate) fn parser(input: &mut Input<'_>) -> Result<Self, Error> {
        seq! {Self {
            window: binary::u8,
            user: NodeAddress::parser.map(|address: NodeAddress| address.id),
            node: NodeAddress::parser.map(|address: NodeAddress| address.id),
        }}
        .parse_next(input)
    }

    /// The information of a connect request, off the wire.
    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        Self::parser(&mut Input::new(bytes))
    }

    /// The fifteen bytes of the request's information.
    pub fn encode(&self) -> [u8; 15] {
        let mut out = [0u8; 15];
        out[0] = self.window;
        out[1..8].copy_from_slice(&NodeAddress::from(self.user).encode());
        out[8..15].copy_from_slice(&NodeAddress::from(self.node).encode());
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
mod tests {
    use super::*;

    fn make_node_addr(call: &str, ssid: u8) -> [u8; 7] {
        let id = station::Id::try_from(
            if ssid == 0 {
                call.to_string()
            } else {
                format!("{call}-{ssid}")
            }
            .as_str(),
        )
        .unwrap();
        let na = NodeAddress { id };
        na.encode()
    }

    #[test]
    fn node_address_roundtrip() {
        let bytes = make_node_addr("NJ7P", 7);
        let na = NodeAddress::parse(&bytes).unwrap();
        assert_eq!(na.id, station::Id::try_from("NJ7P-7").unwrap());
        assert_eq!(na.encode(), bytes);
    }

    #[test]
    fn node_address_ignores_extension_bit() {
        // Set extension bit (bit 0 of SSID byte) to 1.
        // In AX.25 this would mean "last address" — in NET/ROM it's meaningless.
        let mut bytes = make_node_addr("NJ7P", 0);
        bytes[6] |= 0x01; // Set extension bit.
        let na = NodeAddress::parse(&bytes).unwrap();
        assert_eq!(na.id, station::Id::try_from("NJ7P").unwrap());
    }

    #[test]
    fn network_header_roundtrip() {
        let origin = NodeAddress {
            id: station::Id::try_from("NJ7P").unwrap(),
        };
        let destination = NodeAddress {
            id: station::Id::try_from("N7LEM-2").unwrap(),
        };
        let hdr = NetworkHeader {
            origin,
            destination,
            ttl: 7,
        };
        let bytes = hdr.encode();
        assert_eq!(bytes.len(), 15);
        let parsed = NetworkHeader::parse(&bytes).unwrap();
        assert_eq!(parsed, hdr);
    }

    #[test]
    fn network_header_too_short() {
        assert!(NetworkHeader::parse(&[0; 10]).is_err());
    }

    #[test]
    fn transport_header_connect_request() {
        let hdr = TransportHeader {
            circuit_index: 1,
            circuit_id: 42,
            tx_seq: 0,
            rx_seq: 0,
            opcode: Opcode::ConnectRequest,
            more_follows: false,
            nak: false,
            choke: false,
        };
        let bytes = hdr.encode();
        assert_eq!(bytes, [1, 42, 0, 0, 0x01]);
        let parsed = TransportHeader::parse(&bytes).unwrap();
        assert_eq!(parsed, hdr);
    }

    #[test]
    fn transport_header_info_with_flags() {
        let hdr = TransportHeader {
            circuit_index: 3,
            circuit_id: 5,
            tx_seq: 10,
            rx_seq: 8,
            opcode: Opcode::Information,
            more_follows: true,
            nak: false,
            choke: false,
        };
        let bytes = hdr.encode();
        // Opcode byte: 0x05 | (1 << 5) = 0x25.
        assert_eq!(bytes[4], 0x25);
        let parsed = TransportHeader::parse(&bytes).unwrap();
        assert_eq!(parsed, hdr);
    }

    #[test]
    fn transport_header_connect_ack_choke_is_refused() {
        let hdr = TransportHeader {
            circuit_index: 1,
            circuit_id: 2,
            tx_seq: 3, // Remote circuit index in connect-ack.
            rx_seq: 4, // Remote circuit ID in connect-ack.
            opcode: Opcode::ConnectAck,
            more_follows: false,
            nak: false,
            choke: true,
        };
        assert!(hdr.is_connection_refused());

        // Choke on info-ack is NOT connection refused.
        let info_ack = TransportHeader {
            opcode: Opcode::InformationAck,
            choke: true,
            ..hdr
        };
        assert!(!info_ack.is_connection_refused());
    }

    #[test]
    fn transport_header_unknown_opcode() {
        let bytes = [0, 0, 0, 0, 0x09]; // Opcode 9 doesn't exist.
        assert_eq!(
            TransportHeader::parse(&bytes),
            Err(Error::UnknownOpcode(0x09))
        );
    }

    #[test]
    fn transport_header_roundtrip_all_opcodes() {
        for opcode in [
            Opcode::Datagram,
            Opcode::ConnectRequest,
            Opcode::ConnectAck,
            Opcode::DisconnectRequest,
            Opcode::DisconnectAck,
            Opcode::Information,
            Opcode::InformationAck,
        ] {
            let hdr = TransportHeader {
                circuit_index: 0,
                circuit_id: 0,
                tx_seq: 0,
                rx_seq: 0,
                opcode,
                more_follows: false,
                nak: false,
                choke: false,
            };
            let parsed = TransportHeader::parse(&hdr.encode()).unwrap();
            assert_eq!(parsed.opcode, opcode);
        }
    }

    // --- Display impls ---

    #[test]
    fn decode_error_display_invalid_char() {
        let e = DecodeError::InvalidChar {
            byte_index: 3,
            raw: 0x01,
        };
        assert_eq!(
            e.to_string(),
            "invalid NET/ROM address byte 0x01 at index 3"
        );
    }

    #[test]
    fn decode_error_display_empty_callsign() {
        let e = DecodeError::EmptyCallsign;
        assert_eq!(e.to_string(), "empty callsign in NET/ROM address");
    }

    #[test]
    fn error_display_too_short() {
        let e = Error::TooShort(3);
        assert_eq!(e.to_string(), "NET/ROM header too short: 3 bytes");
    }

    #[test]
    fn error_display_address() {
        let e = Error::Address(DecodeError::EmptyCallsign);
        assert_eq!(
            e.to_string(),
            "NET/ROM address error: empty callsign in NET/ROM address"
        );
    }

    #[test]
    fn error_display_unknown_opcode() {
        let e = Error::UnknownOpcode(0x0A);
        assert_eq!(e.to_string(), "unknown NET/ROM opcode: 0x0A");
    }

    #[test]
    fn error_source_address_is_some() {
        use std::error::Error as StdError;
        let e = Error::Address(DecodeError::EmptyCallsign);
        assert!(e.source().is_some());
    }

    #[test]
    fn error_source_too_short_is_none() {
        use std::error::Error as StdError;
        let e = Error::TooShort(0);
        assert!(e.source().is_none());
    }

    #[test]
    fn error_source_unknown_opcode_is_none() {
        use std::error::Error as StdError;
        let e = Error::UnknownOpcode(0x00);
        assert!(e.source().is_none());
    }

    // --- NodeAddress Display ---

    #[test]
    fn node_address_display() {
        let na = NodeAddress {
            id: station::Id::try_from("NJ7P-7").unwrap(),
        };
        // NodeAddress Display delegates to station::Id Display.
        assert_eq!(na.to_string(), "NJ7P-7");
    }

    #[test]
    fn node_address_display_no_ssid() {
        let na = NodeAddress {
            id: station::Id::try_from("NJ7P").unwrap(),
        };
        assert_eq!(na.to_string(), "NJ7P");
    }

    // --- NodeAddress::id accessor ---

    #[test]
    fn node_address_id_accessor() {
        let expected = station::Id::try_from("N7LEM-2").unwrap();
        let na = NodeAddress { id: expected };
        assert_eq!(na.id(), expected);
    }

    // --- NodeAddress decode errors ---

    #[test]
    fn node_address_invalid_char() {
        // Byte with odd value in first position: 0x01 >> 1 = 0x00 (NUL), invalid.
        let bytes: [u8; 7] = [0x01, 0x40, 0x40, 0x40, 0x40, 0x40, 0x60];
        let result = NodeAddress::parse(&bytes);
        assert!(matches!(result, Err(DecodeError::InvalidChar { .. })));
    }

    #[test]
    fn node_address_empty_callsign() {
        // All spaces shifted: 0x40 = ' ' << 1.
        let bytes: [u8; 7] = [0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x60];
        let result = NodeAddress::parse(&bytes);
        assert_eq!(result, Err(DecodeError::EmptyCallsign));
    }

    // --- TransportHeader error paths ---

    #[test]
    fn transport_header_too_short() {
        let bytes = [0, 0, 0]; // Only 3 bytes, need 5.
        assert_eq!(TransportHeader::parse(&bytes), Err(Error::TooShort(3)));
    }

    #[test]
    fn opcode_zero_is_a_datagram_and_its_index_and_id_name_the_family() {
        let l3rtt = TransportHeader::parse(&[0, 0, 0x12, 0x34, 0x00]).unwrap();
        assert_eq!(l3rtt.opcode(), Opcode::Datagram);
        assert_eq!(l3rtt.family(), Some(Family::L3RTT));
        assert_eq!((l3rtt.tx_seq(), l3rtt.rx_seq()), (0x12, 0x34));

        let nrr = TransportHeader::parse(&[0x00, 0x01, 0, 0, 0x00]).unwrap();
        assert_eq!(nrr.family(), Some(Family::NRR));
        let ip = TransportHeader::parse(&[0x0C, 0x0C, 0, 0, 0x00]).unwrap();
        assert_eq!(ip.family(), Some(Family::IP));
        assert_eq!(
            TransportHeader::parse(&[0x07, 0x09, 0, 0, 0x00])
                .unwrap()
                .family(),
            Some(Family {
                family: 0x07,
                id: 0x09
            })
        );

        // A circuit's header has no family.
        let info = TransportHeader::new(0x07, 0x09, 0, 0, Opcode::Information);
        assert_eq!(info.family(), None);
    }

    #[test]
    fn a_datagram_header_roundtrips_and_names_its_family() {
        for family in [Family::L3RTT, Family::NRR, Family::IP] {
            let hdr = TransportHeader::datagram(family, 0xAB, 0xCD);
            let bytes = hdr.encode();
            assert_eq!(bytes, [family.family, family.id, 0xAB, 0xCD, 0x00]);
            assert_eq!(TransportHeader::parse(&bytes).unwrap(), hdr);
        }
        assert_eq!(Family::NRR.to_string(), "NRR");
        assert_eq!(
            Family {
                family: 0x07,
                id: 0x09
            }
            .to_string(),
            "family 0x07 id 0x09"
        );
    }

    #[test]
    fn connect_request_and_ack_info_roundtrip() {
        let request = ConnectRequestInfo {
            window: 4,
            user: station::Id::try_from("N7LEM-5").unwrap(),
            node: station::Id::try_from("N7LEM").unwrap(),
        };
        let bytes = request.encode();
        assert_eq!(bytes[0], 4);
        assert_eq!(ConnectRequestInfo::parse(&bytes).unwrap(), request);
        assert_eq!(
            ConnectRequestInfo::parse(&bytes[..14]),
            Err(Error::TooShort(14))
        );

        let ack = ConnectAckInfo { window: 3 };
        assert_eq!(ack.encode(), [3]);
        assert_eq!(ConnectAckInfo::parse(&ack.encode()).unwrap(), ack);
        assert_eq!(ConnectAckInfo::parse(&[]), Err(Error::TooShort(0)));
    }

    #[test]
    fn transport_header_unknown_opcode_seven() {
        let bytes = [0, 0, 0, 0, 0x07]; // Opcode 7 doesn't exist.
        assert_eq!(
            TransportHeader::parse(&bytes),
            Err(Error::UnknownOpcode(0x07))
        );
    }

    // --- TransportHeader flag encoding ---

    #[test]
    fn transport_header_encode_all_flags() {
        let hdr = TransportHeader {
            circuit_index: 0xFF,
            circuit_id: 0xAA,
            tx_seq: 0x55,
            rx_seq: 0x33,
            opcode: Opcode::Information,
            more_follows: true,
            nak: true,
            choke: true,
        };
        let bytes = hdr.encode();
        assert_eq!(bytes[0], 0xFF);
        assert_eq!(bytes[1], 0xAA);
        assert_eq!(bytes[2], 0x55);
        assert_eq!(bytes[3], 0x33);
        // Opcode byte: 0x05 | (1<<5) | (1<<6) | (1<<7) = 0x05 | 0x20 | 0x40 | 0x80 = 0xE5
        assert_eq!(bytes[4], 0xE5);
        let parsed = TransportHeader::parse(&bytes).unwrap();
        assert_eq!(parsed, hdr);
    }

    #[test]
    fn transport_header_nak_flag_roundtrip() {
        let hdr = TransportHeader {
            circuit_index: 1,
            circuit_id: 2,
            tx_seq: 3,
            rx_seq: 4,
            opcode: Opcode::InformationAck,
            more_follows: false,
            nak: true,
            choke: false,
        };
        let bytes = hdr.encode();
        // Opcode byte: 0x06 | (1<<6) = 0x46
        assert_eq!(bytes[4], 0x46);
        let parsed = TransportHeader::parse(&bytes).unwrap();
        assert_eq!(parsed, hdr);
    }

    // --- TransportHeader::is_connection_refused ---

    #[test]
    fn is_connection_refused_false_without_choke() {
        let hdr = TransportHeader {
            circuit_index: 0,
            circuit_id: 0,
            tx_seq: 0,
            rx_seq: 0,
            opcode: Opcode::ConnectAck,
            more_follows: false,
            nak: false,
            choke: false,
        };
        assert!(!hdr.is_connection_refused());
    }

    #[test]
    fn is_connection_refused_false_for_disconnect_req() {
        let hdr = TransportHeader {
            circuit_index: 0,
            circuit_id: 0,
            tx_seq: 0,
            rx_seq: 0,
            opcode: Opcode::DisconnectRequest,
            more_follows: false,
            nak: false,
            choke: true,
        };
        assert!(!hdr.is_connection_refused());
    }

    // --- NetworkHeader encode roundtrip with specific TTL ---

    #[test]
    fn network_header_encode_preserves_ttl() {
        let origin = NodeAddress {
            id: station::Id::try_from("NJ7P").unwrap(),
        };
        let destination = NodeAddress {
            id: station::Id::try_from("N7LEM").unwrap(),
        };
        let hdr = NetworkHeader {
            origin,
            destination,
            ttl: 255,
        };
        let bytes = hdr.encode();
        assert_eq!(bytes[14], 255);
        let parsed = NetworkHeader::parse(&bytes).unwrap();
        assert_eq!(parsed.ttl, 255);
    }

    // --- NetworkHeader parse with bad address ---

    #[test]
    fn network_header_bad_origin_address() {
        let mut bytes = [0u8; 15];
        // Origin: all-space callsign (empty).
        bytes[0..7].copy_from_slice(&[0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x60]);
        // Destination: valid NJ7P.
        let dest = NodeAddress {
            id: station::Id::try_from("NJ7P").unwrap(),
        };
        bytes[7..14].copy_from_slice(&dest.encode());
        bytes[14] = 7;
        let result = NetworkHeader::parse(&bytes);
        assert!(matches!(
            result,
            Err(Error::Address(DecodeError::EmptyCallsign))
        ));
    }

    #[test]
    fn network_header_bad_destination_address() {
        let mut bytes = [0u8; 15];
        // Origin: valid NJ7P.
        let orig = NodeAddress {
            id: station::Id::try_from("NJ7P").unwrap(),
        };
        bytes[0..7].copy_from_slice(&orig.encode());
        // Destination: all-space callsign (empty).
        bytes[7..14].copy_from_slice(&[0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x60]);
        bytes[14] = 7;
        let result = NetworkHeader::parse(&bytes);
        assert!(matches!(
            result,
            Err(Error::Address(DecodeError::EmptyCallsign))
        ));
    }

    // --- Transport header opcode high bits masked ---

    #[test]
    fn transport_header_opcode_ignores_high_bits() {
        // High nibble of opcode byte is flags; low nibble is opcode.
        // 0xE1 = choke(1) | nak(1) | more(1) | ConnectRequest(0x01).
        let bytes = [10, 20, 30, 40, 0xE1];
        let hdr = TransportHeader::parse(&bytes).unwrap();
        assert_eq!(hdr.opcode, Opcode::ConnectRequest);
        assert!(hdr.more_follows);
        assert!(hdr.nak);
        assert!(hdr.choke);
    }

    // --- a service asked for by number ---

    #[test]
    fn service_by_number_is_named_not_parsed() {
        // LinBPQ's CREQX: opcode 8, the service number in the
        // sequence bytes — RX seq high, TX seq low.
        let bytes = [0x01, 0x02, 87, 0x00, 0x08];
        assert_eq!(
            TransportHeader::parse(&bytes),
            Err(Error::ServiceByNumber { service: 87 })
        );
        assert_eq!(
            Error::ServiceByNumber { service: 87 }.to_string(),
            "service 87 asked for by number (LinBPQ's CREQX); \
             this station addresses a service by callsign"
        );
    }

    #[test]
    fn service_by_number_reads_both_sequence_bytes() {
        let bytes = [0x01, 0x02, 0x34, 0x12, 0x08];
        assert_eq!(
            TransportHeader::parse(&bytes),
            Err(Error::ServiceByNumber { service: 0x1234 })
        );
    }

    #[test]
    fn service_by_number_ignores_the_flag_bits() {
        let bytes = [0x01, 0x02, 5, 0x00, 0x08 | 0x80];
        assert_eq!(
            TransportHeader::parse(&bytes),
            Err(Error::ServiceByNumber { service: 5 })
        );
    }

    // --- DecodeError is std::error::Error ---

    #[test]
    fn decode_error_is_std_error() {
        use std::error::Error as StdError;
        let e = DecodeError::EmptyCallsign;
        let err: &dyn StdError = &e;
        assert!(
            err.to_string().contains("empty"),
            "Display should describe the error: {}",
            err
        );
    }

    #[test]
    fn a_network_header_says_how_long_the_short_input_was_and_where_a_bad_byte_lies() {
        let n7lem = NodeAddress::from(station::Id::try_from("N7LEM").unwrap());
        let mut bytes = [n7lem.encode(), n7lem.encode()].concat();
        bytes.push(7);
        assert_eq!(NetworkHeader::parse(&bytes[..10]), Err(Error::TooShort(10)));
        bytes[7 + 2] = 0x01;
        assert_eq!(
            NetworkHeader::parse(&bytes),
            Err(Error::Address(DecodeError::InvalidChar {
                byte_index: 2,
                raw: 0x01
            }))
        );
    }
}

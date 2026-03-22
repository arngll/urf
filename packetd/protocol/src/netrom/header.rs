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

use std::fmt;

use crate::callsign::Callsign;
use crate::station::{self, Ssid};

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
    /// Parse 7 bytes as a NET/ROM node address.
    ///
    /// Same shifted-ASCII decoding as AX.25, but ignores the extension bit.
    pub fn parse(bytes: &[u8; 7]) -> Result<Self, DecodeError> {
        let mut call_bytes = [0u8; 6];
        for (i, &b) in bytes[..6].iter().enumerate() {
            let ch = b >> 1;
            if !matches!(ch, b'A'..=b'Z' | b'0'..=b'9' | b' ') {
                return Err(DecodeError::InvalidChar {
                    byte_index: i,
                    raw: b,
                });
            }
            call_bytes[i] = if ch == b' ' { 0 } else { ch };
        }
        let sig_len = call_bytes.iter().position(|&b| b == 0).unwrap_or(6);
        if sig_len == 0 {
            return Err(DecodeError::EmptyCallsign);
        }
        let call = Callsign(call_bytes);

        let ssid_byte = bytes[6];
        // Ignore extension bit (bit 0) — not meaningful in NET/ROM.
        let ssid_val = (ssid_byte >> 1) & 0b1111;
        let ssid = Ssid(ssid_val);

        Ok(NodeAddress {
            id: station::Id { call, ssid },
        })
    }

    /// Encode to 7 bytes.  Extension bit is set to 0.
    pub fn encode(&self) -> [u8; 7] {
        let mut out = [0u8; 7];
        let call = self.id.call;
        for (i, slot) in out[..6].iter_mut().enumerate() {
            let ch = call.0[i];
            *slot = if ch == 0 { b' ' << 1 } else { ch << 1 };
        }
        // SSID byte: reserved bits 5-6 = 11 (per convention), extension bit 0 = 0.
        out[6] = 0x60 | (self.id.ssid.0 << 1);
        out
    }

    /// The station identity.
    pub fn id(&self) -> station::Id {
        self.id
    }
}

impl fmt::Display for NodeAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.id.fmt(f)
    }
}

/// Error decoding a NET/ROM node address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    /// Invalid shifted-ASCII character.
    InvalidChar { byte_index: usize, raw: u8 },
    /// All-space callsign (empty).
    EmptyCallsign,
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidChar { byte_index, raw } => {
                write!(
                    f,
                    "invalid NET/ROM address byte 0x{raw:02X} at index {byte_index}"
                )
            }
            Self::EmptyCallsign => f.write_str("empty callsign in NET/ROM address"),
        }
    }
}

impl std::error::Error for DecodeError {}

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
    /// Parse 15 bytes as a network header.
    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < 15 {
            return Err(Error::TooShort(bytes.len()));
        }
        let origin = NodeAddress::parse(bytes[0..7].try_into().unwrap()).map_err(Error::Address)?;
        let destination =
            NodeAddress::parse(bytes[7..14].try_into().unwrap()).map_err(Error::Address)?;
        let ttl = bytes[14];
        Ok(NetworkHeader {
            origin,
            destination,
            ttl,
        })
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

/// NET/ROM transport opcodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Opcode {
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

impl Opcode {
    fn from_byte(b: u8) -> Option<Self> {
        match b & 0x0F {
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
    /// Parse 5 bytes as a transport header.
    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < 5 {
            return Err(Error::TooShort(bytes.len()));
        }
        let opcode_byte = bytes[4];
        let opcode =
            Opcode::from_byte(opcode_byte).ok_or(Error::UnknownOpcode(opcode_byte & 0x0F))?;
        Ok(TransportHeader {
            circuit_index: bytes[0],
            circuit_id: bytes[1],
            tx_seq: bytes[2],
            rx_seq: bytes[3],
            opcode,
            more_follows: opcode_byte & 0x20 != 0,
            nak: opcode_byte & 0x40 != 0,
            choke: opcode_byte & 0x80 != 0,
        })
    }

    /// Encode to 5 bytes.
    pub fn encode(&self) -> [u8; 5] {
        let opcode_byte = self.opcode.to_byte()
            | ((self.more_follows as u8) << 5)
            | ((self.nak as u8) << 6)
            | ((self.choke as u8) << 7);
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
// Error
// ---------------------------------------------------------------------------

/// Error parsing a NET/ROM header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// Not enough bytes.
    TooShort(usize),
    /// Node address decode failure.
    Address(DecodeError),
    /// Unknown transport opcode.
    UnknownOpcode(u8),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooShort(n) => write!(f, "NET/ROM header too short: {n} bytes"),
            Self::Address(e) => write!(f, "NET/ROM address error: {e}"),
            Self::UnknownOpcode(op) => write!(f, "unknown NET/ROM opcode: 0x{op:02X}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Address(e) => Some(e),
            _ => None,
        }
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
}

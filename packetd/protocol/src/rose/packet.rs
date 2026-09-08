//! ROSE packet parsing and encoding.
//!
//! Every ROSE packet has a 3-byte header:
//! - Byte 0: GFI (0x10) | LCI high nibble
//! - Byte 1: LCI low byte
//! - Byte 2: Packet type (+ sequence numbers for Data/RR/RNR)
//!
//! Reference: ITU-T X.25, Linux kernel net/rose/rose_subr.c

use bytes::Bytes;
use std::fmt;

use super::address::RoseAddress;

// Wire constants (from Linux kernel include/net/rose.h).
const GFI: u8 = 0x10;
const MIN_LEN: usize = 3;
const ADDR_LEN: usize = 5;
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
const RR: u8 = 0x01;
const RNR: u8 = 0x05;
const REJ: u8 = 0x09;

// Masks for data/supervisory sequence numbers.
const NR_MASK: u8 = 0xE0; // bits 7-5
const NS_MASK: u8 = 0x0E; // bits 3-1
const NR_SHIFT: u8 = 5;
const NS_SHIFT: u8 = 1;
const Q_BIT: u8 = 0x80; // Qualified data (in GFI byte)
const D_BIT: u8 = 0x40; // Delivery confirmation (in GFI byte), not done here
const MODULO_128: u8 = 0x20; // Sequence numbering bits 5-4 = 10, not done here
const M_BIT: u8 = 0x10; // More data

/// 12-bit Logical Channel Identifier.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Lci(u16);

/// A logical channel number that does not fit twelve bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LciTooLarge(pub u16);

impl fmt::Display for LciTooLarge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "logical channel {} does not fit twelve bits", self.0)
    }
}

impl std::error::Error for LciTooLarge {}

impl TryFrom<u16> for Lci {
    type Error = LciTooLarge;

    fn try_from(value: u16) -> Result<Self, Self::Error> {
        if value <= 0x0FFF {
            Ok(Self(value))
        } else {
            Err(LciTooLarge(value))
        }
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
        Self(((hi_nibble & 0x0F) as u16) << 8 | lo as u16)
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

/// ROSE clear/reset cause codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    DteOriginated,
    NumberBusy,
    InvalidFacility,
    NetworkCongestion,
    OutOfOrder,
    AccessBarred,
    NotObtainable,
    RemoteProcedure,
    LocalProcedure,
    ShipAbsent,
    Other(u8),
}

impl Cause {
    fn from_byte(b: u8) -> Self {
        match b {
            0x00 => Self::DteOriginated,
            0x01 => Self::NumberBusy,
            0x03 => Self::InvalidFacility,
            0x05 => Self::NetworkCongestion,
            0x09 => Self::OutOfOrder,
            0x0B => Self::AccessBarred,
            0x0D => Self::NotObtainable,
            0x11 => Self::RemoteProcedure,
            0x13 => Self::LocalProcedure,
            0x39 => Self::ShipAbsent,
            other => Self::Other(other),
        }
    }

    fn to_byte(self) -> u8 {
        match self {
            Self::DteOriginated => 0x00,
            Self::NumberBusy => 0x01,
            Self::InvalidFacility => 0x03,
            Self::NetworkCongestion => 0x05,
            Self::OutOfOrder => 0x09,
            Self::AccessBarred => 0x0B,
            Self::NotObtainable => 0x0D,
            Self::RemoteProcedure => 0x11,
            Self::LocalProcedure => 0x13,
            Self::ShipAbsent => 0x39,
            Self::Other(b) => b,
        }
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PacketBody {
    /// Call Request: establish a virtual call.
    CallRequest {
        dest: RoseAddress,
        src: RoseAddress,
        /// Raw facilities bytes (parsed separately if needed).
        facilities: Bytes,
    },
    /// Call Accepted: accept an incoming call.
    CallAccepted,
    /// Clear Request: tear down a virtual call.
    ClearRequest {
        cause: Cause,
        diagnostic: u8,
        /// What the node clearing the call says about it, encoded:
        /// where the call failed, where it does.  Empty for a call an
        /// end simply hangs up.
        facilities: Bytes,
    },
    /// Clear Confirmation: acknowledge clear.
    ClearConfirmation,
    /// Reset Request: reset a virtual circuit.
    ResetRequest { cause: Cause, diagnostic: u8 },
    /// Reset Confirmation.
    ResetConfirmation,
    /// Restart Request, on LCI 0: every virtual call to the neighbour
    /// is cleared.
    RestartRequest { cause: Cause, diagnostic: u8 },
    /// Restart Confirmation.
    RestartConfirmation,
    /// Data packet with sequence numbers.
    Data {
        /// Send sequence number N(S), 0–7.
        ns: u8,
        /// Receive sequence number N(R), 0–7.
        nr: u8,
        /// Qualified data flag.
        q: bool,
        /// More data flag.
        more: bool,
        /// User data.
        data: Bytes,
    },
    /// Receiver Ready.
    Rr { nr: u8 },
    /// Receiver Not Ready.
    Rnr { nr: u8 },
    /// Reject: send again from N(R).
    Rej { nr: u8 },
    /// Diagnostic packet (LCI=0).
    Diagnostic { code: u8 },
}

/// ROSE packet parse error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// Packet too short for the header.
    TooShort,
    /// The GFI asks for delivery confirmation (the D bit), which
    /// amateur ROSE does not do.
    DeliveryConfirmation,
    /// The GFI says modulo-128 sequencing; ROSE is modulo 8.
    Modulo128,
    /// GFI field is not 0x10 (or 0x90 with Q bit).
    BadGfi(u8),
    /// Call Request is too short for addresses.
    CallRequestTruncated,
    /// A CALL REQUEST whose address-lengths byte is not two ten-digit
    /// addresses.
    AddressLengths(u8),
    /// An address in a CALL REQUEST with a digit above nine.
    BadAddress,
    /// Unknown packet type identifier.
    UnknownType(u8),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooShort => f.write_str("ROSE packet too short"),
            Self::DeliveryConfirmation => f.write_str("ROSE packet asks for delivery confirmation"),
            Self::Modulo128 => f.write_str("ROSE packet numbered modulo 128"),
            Self::BadGfi(b) => write!(f, "bad ROSE GFI: 0x{b:02X}"),
            Self::CallRequestTruncated => f.write_str("ROSE Call Request truncated"),
            Self::AddressLengths(b) => {
                write!(
                    f,
                    "ROSE Call Request address lengths 0x{b:02X}, not two of ten digits"
                )
            }
            Self::BadAddress => f.write_str("ROSE Call Request address with a digit above nine"),
            Self::UnknownType(b) => write!(f, "unknown ROSE packet type: 0x{b:02X}"),
        }
    }
}

impl std::error::Error for Error {}

impl Packet {
    /// Parse a ROSE packet from the info field of a PID 0x01 frame.
    pub fn parse(data: &[u8]) -> Result<Self, Error> {
        if data.len() < MIN_LEN {
            return Err(Error::TooShort);
        }

        let gfi_lci_hi = data[0];
        let gfi = gfi_lci_hi & 0xF0;
        let q = gfi & Q_BIT != 0;

        // GFI must be 0x10 (mod-8, no D bit) or 0x90 (mod-8 with Q
        // bit); what else it could ask for is refused by name.
        if gfi & D_BIT != 0 {
            return Err(Error::DeliveryConfirmation);
        }
        if gfi & 0x30 == MODULO_128 {
            return Err(Error::Modulo128);
        }
        if gfi != GFI && gfi != (GFI | Q_BIT) {
            return Err(Error::BadGfi(gfi));
        }

        let lci = Lci::from_wire(gfi_lci_hi, data[1]);
        let type_byte = data[2];

        let body = match type_byte {
            CALL_REQUEST => {
                // Byte 3: address lengths (must be 0xAA = 10+10 digits).
                // Bytes 4-8: destination address (5 bytes BCD).
                // Bytes 9-13: source address (5 bytes BCD).
                // Bytes 14+: facilities.
                if data.len() < 4 + ADDR_LEN + ADDR_LEN {
                    return Err(Error::CallRequestTruncated);
                }
                if data[3] != ADDR_LENGTHS {
                    return Err(Error::AddressLengths(data[3]));
                }
                let dest = RoseAddress::from_bytes(data[4..4 + ADDR_LEN].try_into().unwrap())
                    .map_err(|_| Error::BadAddress)?;
                let src = RoseAddress::from_bytes(
                    data[4 + ADDR_LEN..4 + 2 * ADDR_LEN].try_into().unwrap(),
                )
                .map_err(|_| Error::BadAddress)?;
                let fac_start = 4 + 2 * ADDR_LEN;
                let facilities = if data.len() > fac_start {
                    Bytes::copy_from_slice(&data[fac_start..])
                } else {
                    Bytes::new()
                };
                PacketBody::CallRequest {
                    dest,
                    src,
                    facilities,
                }
            }

            CALL_ACCEPTED => PacketBody::CallAccepted,

            CLEAR_REQUEST => {
                let cause = if data.len() > 3 {
                    Cause::from_byte(data[3])
                } else {
                    Cause::DteOriginated
                };
                let diagnostic = if data.len() > 4 { data[4] } else { 0 };
                // Byte 5 is the address lengths, zero, and the
                // facilities follow it, as a call request has them
                // after the addresses.
                let facilities = if data.len() > 6 {
                    Bytes::copy_from_slice(&data[6..])
                } else {
                    Bytes::new()
                };
                PacketBody::ClearRequest {
                    cause,
                    diagnostic,
                    facilities,
                }
            }

            CLEAR_CONFIRMATION => PacketBody::ClearConfirmation,

            RESET_REQUEST => {
                let cause = if data.len() > 3 {
                    Cause::from_byte(data[3])
                } else {
                    Cause::DteOriginated
                };
                let diagnostic = if data.len() > 4 { data[4] } else { 0 };
                PacketBody::ResetRequest { cause, diagnostic }
            }

            RESET_CONFIRMATION => PacketBody::ResetConfirmation,

            RESTART_REQUEST => {
                let cause = if data.len() > 3 {
                    Cause::from_byte(data[3])
                } else {
                    Cause::DteOriginated
                };
                let diagnostic = if data.len() > 4 { data[4] } else { 0 };
                PacketBody::RestartRequest { cause, diagnostic }
            }

            RESTART_CONFIRMATION => PacketBody::RestartConfirmation,

            DIAGNOSTIC => {
                let code = if data.len() > 3 { data[3] } else { 0 };
                PacketBody::Diagnostic { code }
            }

            b if b & 0x01 == 0 => {
                // Data packet: bit 0 = 0.
                let nr = (b & NR_MASK) >> NR_SHIFT;
                let ns = (b & NS_MASK) >> NS_SHIFT;
                let more = b & M_BIT != 0;
                let payload = if data.len() > 3 {
                    Bytes::copy_from_slice(&data[3..])
                } else {
                    Bytes::new()
                };
                PacketBody::Data {
                    ns,
                    nr,
                    q,
                    more,
                    data: payload,
                }
            }

            b if b & 0x1F == RR => {
                let nr = (b & NR_MASK) >> NR_SHIFT;
                PacketBody::Rr { nr }
            }

            b if b & 0x1F == RNR => {
                let nr = (b & NR_MASK) >> NR_SHIFT;
                PacketBody::Rnr { nr }
            }

            b if b & 0x1F == REJ => {
                let nr = (b & NR_MASK) >> NR_SHIFT;
                PacketBody::Rej { nr }
            }

            b => return Err(Error::UnknownType(b)),
        };

        Ok(Packet { lci, body })
    }

    /// Encode this packet to bytes.
    pub fn encode(&self) -> Vec<u8> {
        let lci_hi = ((self.lci.value() >> 8) & 0x0F) as u8;
        let lci_lo = (self.lci.value() & 0xFF) as u8;

        let mut out = Vec::new();

        match &self.body {
            PacketBody::CallRequest {
                dest,
                src,
                facilities,
            } => {
                out.push(GFI | lci_hi);
                out.push(lci_lo);
                out.push(CALL_REQUEST);
                out.push(ADDR_LENGTHS);
                out.extend_from_slice(dest.as_bytes());
                out.extend_from_slice(src.as_bytes());
                out.extend_from_slice(facilities);
            }

            PacketBody::CallAccepted => {
                out.push(GFI | lci_hi);
                out.push(lci_lo);
                out.push(CALL_ACCEPTED);
                // No addresses and no facilities, as Linux writes it.
                out.push(0x00);
                out.push(0x00);
            }

            PacketBody::ClearRequest {
                cause,
                diagnostic,
                facilities,
            } => {
                out.push(GFI | lci_hi);
                out.push(lci_lo);
                out.push(CLEAR_REQUEST);
                out.push(cause.to_byte());
                out.push(*diagnostic);
                if !facilities.is_empty() {
                    out.push(0x00);
                    out.extend_from_slice(facilities);
                }
            }

            PacketBody::ClearConfirmation => {
                out.push(GFI | lci_hi);
                out.push(lci_lo);
                out.push(CLEAR_CONFIRMATION);
            }

            PacketBody::ResetRequest { cause, diagnostic } => {
                out.push(GFI | lci_hi);
                out.push(lci_lo);
                out.push(RESET_REQUEST);
                out.push(cause.to_byte());
                out.push(*diagnostic);
            }

            PacketBody::ResetConfirmation => {
                out.push(GFI | lci_hi);
                out.push(lci_lo);
                out.push(RESET_CONFIRMATION);
            }

            PacketBody::RestartRequest { cause, diagnostic } => {
                out.push(GFI | lci_hi);
                out.push(lci_lo);
                out.push(RESTART_REQUEST);
                out.push(cause.to_byte());
                out.push(*diagnostic);
            }

            PacketBody::RestartConfirmation => {
                out.push(GFI | lci_hi);
                out.push(lci_lo);
                out.push(RESTART_CONFIRMATION);
            }

            PacketBody::Diagnostic { code } => {
                out.push(GFI | lci_hi);
                out.push(lci_lo);
                out.push(DIAGNOSTIC);
                out.push(*code);
            }

            PacketBody::Data {
                ns,
                nr,
                q,
                more,
                data,
            } => {
                let gfi_byte = if *q {
                    GFI | Q_BIT | lci_hi
                } else {
                    GFI | lci_hi
                };
                out.push(gfi_byte);
                out.push(lci_lo);
                let type_byte = (nr << NR_SHIFT) | (ns << NS_SHIFT) | if *more { M_BIT } else { 0 };
                out.push(type_byte);
                out.extend_from_slice(data);
            }

            PacketBody::Rr { nr } => {
                out.push(GFI | lci_hi);
                out.push(lci_lo);
                out.push((nr << NR_SHIFT) | RR);
            }

            PacketBody::Rnr { nr } => {
                out.push(GFI | lci_hi);
                out.push(lci_lo);
                out.push((nr << NR_SHIFT) | RNR);
            }

            PacketBody::Rej { nr } => {
                out.push(GFI | lci_hi);
                out.push(lci_lo);
                out.push((nr << NR_SHIFT) | REJ);
            }
        }

        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lci_12_bit() {
        let lci = Lci::try_from(0x123).unwrap();
        assert_eq!(lci.value(), 0x123);
    }

    #[test]
    fn lci_too_large() {
        assert_eq!(Lci::try_from(0x1000), Err(LciTooLarge(0x1000)));
    }

    #[test]
    fn what_rose_does_not_do_is_refused_by_name() {
        assert_eq!(
            Packet::parse(&[0x50, 0x01, 0x0F]),
            Err(Error::DeliveryConfirmation)
        );
        assert_eq!(Packet::parse(&[0x20, 0x01, 0x0F]), Err(Error::Modulo128));
        assert_eq!(Packet::parse(&[0x30, 0x01, 0x0F]), Err(Error::BadGfi(0x30)));
        assert_eq!(Packet::parse(&[0x00, 0x01, 0x0F]), Err(Error::BadGfi(0x00)));
        let mut call = vec![0x10, 0x01, CALL_REQUEST, 0xBB];
        call.extend([0x20, 0x80, 0x93, 0x12, 0x14, 0x20, 0x80, 0x12, 0x34, 0x56]);
        assert_eq!(Packet::parse(&call), Err(Error::AddressLengths(0xBB)));
        call[3] = 0xAA;
        call[5] = 0x8F;
        assert_eq!(Packet::parse(&call), Err(Error::BadAddress));
    }

    #[test]
    fn the_type_bytes_are_x25s_and_linuxs() {
        let of = |body: PacketBody| {
            Packet {
                lci: Lci::ZERO,
                body,
            }
            .encode()[2]
        };
        assert_eq!(of(PacketBody::CallAccepted), 0x0F);
        assert_eq!(
            of(PacketBody::ResetRequest {
                cause: Cause::DteOriginated,
                diagnostic: 0
            }),
            0x1B
        );
        assert_eq!(of(PacketBody::ResetConfirmation), 0x1F);
        assert_eq!(of(PacketBody::RestartConfirmation), 0xFF);
        assert_eq!(of(PacketBody::Diagnostic { code: 0 }), 0xF1);
        // CALL ACCEPTED goes with the empty address and facility
        // lengths Linux writes, and parses without them too.
        let accepted = Packet {
            lci: Lci::ZERO,
            body: PacketBody::CallAccepted,
        };
        assert_eq!(accepted.encode(), vec![0x10, 0x00, 0x0F, 0x00, 0x00]);
        assert_eq!(Packet::parse(&[0x10, 0x00, 0x0F]), Ok(accepted));
    }

    #[test]
    fn restart_and_reject_roundtrip() {
        for pkt in [
            Packet {
                lci: Lci::ZERO,
                body: PacketBody::RestartRequest {
                    cause: Cause::Other(0x07),
                    diagnostic: 0,
                },
            },
            Packet {
                lci: Lci::ZERO,
                body: PacketBody::RestartConfirmation,
            },
            Packet {
                lci: Lci::try_from(7).unwrap(),
                body: PacketBody::Rej { nr: 6 },
            },
        ] {
            let encoded = pkt.encode();
            assert_eq!(Packet::parse(&encoded), Ok(pkt));
        }
        assert_eq!(
            Packet {
                lci: Lci::ZERO,
                body: PacketBody::RestartRequest {
                    cause: Cause::Other(0x07),
                    diagnostic: 0
                }
            }
            .encode(),
            vec![0x10, 0x00, 0xFB, 0x07, 0x00]
        );
        assert_eq!(
            Packet {
                lci: Lci::try_from(7).unwrap(),
                body: PacketBody::Rej { nr: 6 }
            }
            .encode(),
            vec![0x10, 0x07, 0xC9]
        );
    }

    #[test]
    fn parse_call_request() {
        // GFI=0x10, LCI=1, type=0x0B, addr_len=0xAA,
        // dest=2080931214, src=2080123456
        let mut data = vec![0x10, 0x01, CALL_REQUEST, 0xAA];
        data.extend_from_slice(&[0x20, 0x80, 0x93, 0x12, 0x14]); // dest
        data.extend_from_slice(&[0x20, 0x80, 0x12, 0x34, 0x56]); // src

        let pkt = Packet::parse(&data).unwrap();
        assert_eq!(pkt.lci, Lci::try_from(1).unwrap());
        match &pkt.body {
            PacketBody::CallRequest { dest, src, .. } => {
                assert_eq!(dest.to_string(), "2080-931214");
                assert_eq!(src.to_string(), "2080-123456");
            }
            other => panic!("expected CallRequest, got {other:?}"),
        }
    }

    #[test]
    fn parse_call_accepted() {
        let data = [0x10, 0x01, CALL_ACCEPTED];
        let pkt = Packet::parse(&data).unwrap();
        assert_eq!(pkt.body, PacketBody::CallAccepted);
    }

    #[test]
    fn parse_clear_request() {
        let data = [0x10, 0x01, CLEAR_REQUEST, 0x05, 0x42];
        let pkt = Packet::parse(&data).unwrap();
        assert_eq!(
            pkt.body,
            PacketBody::ClearRequest {
                cause: Cause::NetworkCongestion,
                diagnostic: 0x42,
                facilities: Bytes::new(),
            }
        );
    }

    #[test]
    fn parse_clear_confirmation() {
        let data = [0x10, 0x01, CLEAR_CONFIRMATION];
        let pkt = Packet::parse(&data).unwrap();
        assert_eq!(pkt.body, PacketBody::ClearConfirmation);
    }

    #[test]
    fn parse_data() {
        // N(R)=3, N(S)=2, no M bit: type = (3<<5) | (2<<1) | 0 = 0x64
        let data = [0x10, 0x01, 0x64, b'H', b'i'];
        let pkt = Packet::parse(&data).unwrap();
        match &pkt.body {
            PacketBody::Data {
                ns,
                nr,
                q,
                more,
                data,
            } => {
                assert_eq!(*ns, 2);
                assert_eq!(*nr, 3);
                assert!(!q);
                assert!(!more);
                assert_eq!(&data[..], b"Hi");
            }
            other => panic!("expected Data, got {other:?}"),
        }
    }

    #[test]
    fn parse_data_with_q_and_m() {
        // Q bit in GFI (0x90), M bit in type byte (0x10).
        // N(R)=1, N(S)=0, M=1: type = (1<<5) | (0<<1) | 0x10 = 0x30
        let data = [0x90, 0x01, 0x30, b'X'];
        let pkt = Packet::parse(&data).unwrap();
        match &pkt.body {
            PacketBody::Data {
                ns, nr, q, more, ..
            } => {
                assert_eq!(*ns, 0);
                assert_eq!(*nr, 1);
                assert!(q);
                assert!(more);
            }
            other => panic!("expected Data, got {other:?}"),
        }
    }

    #[test]
    fn parse_rr() {
        // N(R)=5: type = (5<<5) | 0x01 = 0xA1
        let data = [0x10, 0x01, 0xA1];
        let pkt = Packet::parse(&data).unwrap();
        assert_eq!(pkt.body, PacketBody::Rr { nr: 5 });
    }

    #[test]
    fn parse_rnr() {
        // N(R)=7: type = (7<<5) | 0x05 = 0xE5
        let data = [0x10, 0x01, 0xE5];
        let pkt = Packet::parse(&data).unwrap();
        assert_eq!(pkt.body, PacketBody::Rnr { nr: 7 });
    }

    #[test]
    fn parse_reset_request() {
        let data = [0x10, 0x01, RESET_REQUEST, 0x00, 0x00];
        let pkt = Packet::parse(&data).unwrap();
        assert_eq!(
            pkt.body,
            PacketBody::ResetRequest {
                cause: Cause::DteOriginated,
                diagnostic: 0,
            }
        );
    }

    #[test]
    fn parse_diagnostic() {
        let data = [0x10, 0x00, DIAGNOSTIC, 0x38];
        let pkt = Packet::parse(&data).unwrap();
        assert_eq!(pkt.lci, Lci::ZERO);
        assert_eq!(pkt.body, PacketBody::Diagnostic { code: 0x38 });
    }

    #[test]
    fn too_short() {
        assert_eq!(Packet::parse(&[0x10, 0x01]), Err(Error::TooShort));
    }

    #[test]
    fn bad_gfi() {
        assert_eq!(Packet::parse(&[0x30, 0x01, 0x0B]), Err(Error::BadGfi(0x30)));
    }

    #[test]
    fn call_request_truncated() {
        let data = [0x10, 0x01, CALL_REQUEST, 0xAA, 0x20];
        assert_eq!(Packet::parse(&data), Err(Error::CallRequestTruncated));
    }

    #[test]
    fn encode_roundtrip_call_request() {
        let pkt = Packet {
            lci: Lci::try_from(42).unwrap(),
            body: PacketBody::CallRequest {
                dest: RoseAddress::parse_str("2080-931214").unwrap(),
                src: RoseAddress::parse_str("2080-123456").unwrap(),
                facilities: Bytes::from_static(&[0x00]),
            },
        };
        let encoded = pkt.encode();
        let parsed = Packet::parse(&encoded).unwrap();
        assert_eq!(parsed, pkt);
    }

    #[test]
    fn encode_roundtrip_data() {
        let pkt = Packet {
            lci: Lci::try_from(1).unwrap(),
            body: PacketBody::Data {
                ns: 3,
                nr: 5,
                q: false,
                more: false,
                data: Bytes::from_static(b"hello"),
            },
        };
        let encoded = pkt.encode();
        let parsed = Packet::parse(&encoded).unwrap();
        assert_eq!(parsed, pkt);
    }

    #[test]
    fn encode_roundtrip_clear() {
        let pkt = Packet {
            lci: Lci::try_from(100).unwrap(),
            body: PacketBody::ClearRequest {
                cause: Cause::NotObtainable,
                diagnostic: 0xFF,
                facilities: Bytes::new(),
            },
        };
        let encoded = pkt.encode();
        let parsed = Packet::parse(&encoded).unwrap();
        assert_eq!(parsed, pkt);
    }

    #[test]
    fn a_clear_says_where_the_call_failed_and_a_plain_one_stays_five_bytes() {
        // A node refusing a call says where it failed, in the clear's
        // facility field after an address-lengths byte, where a call
        // request has its facilities after the addresses.  A reader
        // that wants only the cause reads the first five bytes and is
        // unbothered, which is what Linux does with a clear.
        let failed = crate::rose::facility::Failed {
            call: crate::station::Id::try_from("VK2XYZ").unwrap(),
            address: crate::rose::address::RoseAddress::parse_str("2080999999").unwrap(),
        };
        let pkt = Packet {
            lci: Lci::try_from(100).unwrap(),
            body: PacketBody::ClearRequest {
                cause: Cause::NotObtainable,
                diagnostic: 0,
                facilities: Bytes::from(failed.encode()),
            },
        };
        let encoded = pkt.encode();
        assert_eq!(&encoded[..5], &[0x10, 0x64, CLEAR_REQUEST, 0x0D, 0x00]);
        assert_eq!(encoded[5], 0x00, "no addresses");
        assert_eq!(Packet::parse(&encoded), Ok(pkt));

        // And what a plain clear puts on the wire is unchanged.
        let plain = Packet {
            lci: Lci::try_from(100).unwrap(),
            body: PacketBody::ClearRequest {
                cause: Cause::NotObtainable,
                diagnostic: 0,
                facilities: Bytes::new(),
            },
        };
        assert_eq!(plain.encode().len(), 5);
    }

    #[test]
    fn encode_roundtrip_rr() {
        let pkt = Packet {
            lci: Lci::try_from(7).unwrap(),
            body: PacketBody::Rr { nr: 6 },
        };
        let encoded = pkt.encode();
        let parsed = Packet::parse(&encoded).unwrap();
        assert_eq!(parsed, pkt);
    }

    #[test]
    fn lci_high_bits_in_header() {
        // LCI = 0x1FF (high nibble = 1, low byte = 0xFF)
        let pkt = Packet {
            lci: Lci::try_from(0x1FF).unwrap(),
            body: PacketBody::ClearConfirmation,
        };
        let encoded = pkt.encode();
        assert_eq!(encoded[0], GFI | 0x01); // high nibble
        assert_eq!(encoded[1], 0xFF); // low byte
        let parsed = Packet::parse(&encoded).unwrap();
        assert_eq!(parsed.lci.value(), 0x1FF);
    }

    #[test]
    fn cause_roundtrip() {
        let causes = [
            Cause::DteOriginated,
            Cause::NumberBusy,
            Cause::InvalidFacility,
            Cause::NetworkCongestion,
            Cause::OutOfOrder,
            Cause::AccessBarred,
            Cause::NotObtainable,
            Cause::RemoteProcedure,
            Cause::LocalProcedure,
            Cause::ShipAbsent,
            Cause::Other(0x42),
        ];
        for cause in causes {
            assert_eq!(Cause::from_byte(cause.to_byte()), cause);
        }
    }
}

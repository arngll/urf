//! ARNGLL frame parsing and encoding.
//!
//! The Frame Control Field (FCF) is 1–2 bytes:
//! - MSB: version (2), frame type (2), dst addr len (2), src addr len (2)
//! - LSB (non-Ack only): security (1), netid (1), ack-req (1), relay (1),
//!   direction (1), reserved (2), relay addr len (2)
//!
//! Ack frames omit the LSB and have no destination, relay, security, or payload.
//!
//! Reference: ARNGLL spec (n6drc-arngll.md).

use std::fmt;
use std::ops::Range;

use bitfield_struct::bitfield;

use winnow::combinator::cond;
use winnow::error::{FromExternalError, ParserError};
use winnow::prelude::*;
use winnow::{binary, token};

use crate::hamaddr::{self, HamAddr};
use crate::wire::{self, Input};

// ---------------------------------------------------------------------------
// FCF bitfield types
// ---------------------------------------------------------------------------

/// An address's length on the wire as its two-bit length field codes
/// it: 2, 4, 6 or 8 octets are codes 0 to 3.  The one place the code
/// and the octets meet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AddrLen(u8);

impl AddrLen {
    /// The length of `address`, which is 2, 4, 6 or 8 octets.
    pub(crate) fn of(address: &HamAddr) -> Self {
        Self(match address.len() {
            2 => 0,
            4 => 1,
            6 => 2,
            _ => 3,
        })
    }

    /// From the two-bit field.
    pub(crate) const fn from_bits(code: u8) -> Self {
        Self(code & 0b11)
    }

    /// The two-bit field.
    pub(crate) const fn into_bits(self) -> u8 {
        self.0
    }

    /// The octets on the wire.
    pub(crate) const fn octets(self) -> usize {
        (self.0 as usize + 1) * 2
    }
}

/// Frame Control Field MSB (1 byte).
///
/// Layout (MSB-first in spec, LSB-first on wire):
///   [version:2][frame_type:2][dst_len:2][src_len:2]
#[bitfield(u8)]
#[derive(PartialEq, Eq)]
pub(crate) struct FcfMsb {
    #[bits(2)]
    pub src_len: AddrLen,
    #[bits(2)]
    pub dst_len: AddrLen,
    #[bits(2)]
    pub frame_type: u8,
    #[bits(2)]
    pub version: u8,
}

/// Frame Control Field LSB (1 byte, non-Ack frames only).
///
/// Layout (MSB-first in spec, LSB-first on wire):
///   [security:1][netid:1][ack_req:1][relay:1][direction:1][reserved:1][relay_len:2]
#[bitfield(u8)]
#[derive(PartialEq, Eq)]
pub(crate) struct FcfLsb {
    #[bits(2)]
    pub relay_len: AddrLen,
    #[bits(1)]
    __reserved: u8,
    pub direction: bool,
    pub relay: bool,
    pub ack_requested: bool,
    pub netid: bool,
    pub security: bool,
}

// ---------------------------------------------------------------------------
// NetworkId
// ---------------------------------------------------------------------------

/// ARNGLL network identifier (16-bit).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct NetworkId(pub(crate) u16);

impl NetworkId {
    /// The network with this id.
    pub fn new(id: u16) -> Self {
        Self(id)
    }
}

impl fmt::Debug for NetworkId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{:04X}]", self.0)
    }
}

// ---------------------------------------------------------------------------
// FrameType
// ---------------------------------------------------------------------------

/// ARNGLL frame type (2 bits in FCF).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum FrameType {
    /// 0: a beacon.
    Beacon = 0,
    /// 1: data.
    Data = 1,
    /// 2: an acknowledgment.
    Ack = 2,
    /// 3: a MAC command.
    MacCommand = 3,
}

impl FrameType {
    /// The type the two FCF bits name: total over them.
    const fn from_bits(v: u8) -> Self {
        match v & 0b11 {
            0 => Self::Beacon,
            1 => Self::Data,
            2 => Self::Ack,
            _ => Self::MacCommand,
        }
    }

    const fn to_u8(self) -> u8 {
        self as u8
    }
}

// Security header
// ---------------------------------------------------------------------------

/// The security control field `SCF`: bits 0-2 reserved, the key
/// identifier mode in bits 3-4, the MIC length in bits 5-6, and
/// whether the payload is encrypted in bit 7.
#[bitfield(u8)]
#[derive(PartialEq, Eq)]
pub(crate) struct Scf {
    #[bits(3)]
    __: u8,
    #[bits(2)]
    pub kim: u8,
    #[bits(2)]
    pub mic_len: u8,
    pub encrypted: bool,
}

/// How long a secured frame's message integrity code is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum MicLen {
    /// A 4-octet MIC.
    Octets4,
    /// An 8-octet MIC.
    Octets8,
    /// A 12-octet MIC.
    Octets12,
    /// A 16-octet MIC.
    Octets16,
}

impl MicLen {
    /// The length the two SCF bits name: total over them.
    const fn from_bits(bits: u8) -> Self {
        match bits & 0b11 {
            0 => Self::Octets4,
            1 => Self::Octets8,
            2 => Self::Octets12,
            _ => Self::Octets16,
        }
    }

    /// The MIC's length in octets.
    pub fn octets(self) -> usize {
        4 * (self as usize + 1)
    }
}

/// Which key a secured frame is sealed with (`KIM`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum KeyId {
    /// The key two stations share, named by their addresses.
    Pair,
    /// Key `KID` of a set both stations hold.
    Index(u8),
}

/// A secured frame's message integrity code.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Mic {
    len: MicLen,
    octets: [u8; 16],
}

impl Mic {
    /// A MIC of `len` octets, all zero: what a frame holds until it is
    /// sealed.
    pub(crate) fn unsealed(len: MicLen) -> Self {
        Self {
            len,
            octets: [0; 16],
        }
    }

    #[cfg(test)]
    /// The MIC `octets` are, when there are 4, 8, 12 or 16 of them.
    pub(crate) fn from_octets(octets: &[u8]) -> Option<Self> {
        let len = match octets.len() {
            4 => MicLen::Octets4,
            8 => MicLen::Octets8,
            12 => MicLen::Octets12,
            16 => MicLen::Octets16,
            _ => return None,
        };
        let mut mic = Self::unsealed(len);
        mic.octets[..octets.len()].copy_from_slice(octets);
        Some(mic)
    }

    /// Its length.
    pub fn len(&self) -> MicLen {
        self.len
    }

    /// Its octets.
    pub fn as_bytes(&self) -> &[u8] {
        &self.octets[..self.len.octets()]
    }
}

/// Where a secured frame's parts lie in its bytes, as the parser found
/// them: what the MIC covers and what it seals (ukza-tqv.23).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Spans {
    /// `FCF || NETID || DSTADDR || SRCADDR`, which the MIC covers.
    pub(crate) head: Range<usize>,
    /// The source address, which the nonce is built from.
    pub(crate) src: Range<usize>,
    /// The security control field.
    pub(crate) scf: usize,
    /// The frame counter.
    pub(crate) counter: Range<usize>,
    /// The payload, encrypted or not.
    pub(crate) payload: Range<usize>,
    /// The MIC.
    pub(crate) mic: Range<usize>,
}

/// What a secured frame's `SECINFO` says, and its MIC (ukza-3fe).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Security {
    /// Whether the payload is encrypted (`E`).
    pub(crate) encrypted: bool,
    /// The key it is sealed with.
    pub(crate) key: KeyId,
    /// The sender's frame counter (`FCNT`).
    pub(crate) counter: u32,
    /// The message integrity code.
    pub(crate) mic: Mic,
}

impl Security {
    /// A header for a frame to be sealed for authentication only, as
    /// the specification urges on amateur frequencies: `counter` under
    /// `key`, with a MIC of `mic_len` that sealing fills in.
    pub fn authenticated(key: KeyId, counter: u32, mic_len: MicLen) -> Self {
        Self {
            encrypted: false,
            key,
            counter,
            mic: Mic::unsealed(mic_len),
        }
    }

    /// The key it is sealed with.
    pub fn key(&self) -> KeyId {
        self.key
    }

    /// How long its MIC is.
    pub fn mic_len(&self) -> MicLen {
        self.mic.len()
    }

    /// The sender's frame counter.
    pub fn counter(&self) -> u32 {
        self.counter
    }

    /// The security control field: `E`, `MICLN`, `KIM`.
    pub(crate) fn scf(&self) -> u8 {
        let kim = match self.key {
            KeyId::Pair => 0,
            KeyId::Index(_) => 1,
        };
        Scf::new()
            .with_encrypted(self.encrypted)
            .with_mic_len(self.mic.len as u8)
            .with_kim(kim)
            .into_bits()
    }
}

// ---------------------------------------------------------------------------
// Error
// ---------------------------------------------------------------------------

/// Error returned when bytes cannot be parsed as an ARNGLL frame.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// Frame is too short.
    #[error("ARNGLL frame too short: {0} bytes")]
    TooShort(usize),
    /// Unsupported protocol version.
    #[error("unsupported ARNGLL version: {0}")]
    UnsupportedVersion(u8),
    /// Address bytes could not be parsed.
    #[error("invalid ARNGLL address")]
    InvalidAddress,
    /// Ack frame has non-zero destination address length (spec violation).
    #[error("ARNGLL Ack frame has non-zero dst_len")]
    AckWithDst,
    /// A secured frame names its key by a mode the specification
    /// reserves.
    #[error("ARNGLL key mode {0} is reserved")]
    ReservedKeyMode(u8),
}

// ---------------------------------------------------------------------------
// Version constants
// ---------------------------------------------------------------------------

const VERSION_EXPERIMENTAL: u8 = 0;
const VERSION_1: u8 = 1;

// ---------------------------------------------------------------------------
// Direction
// ---------------------------------------------------------------------------

/// Relay direction bit in ARNGLL frames.
///
/// Indicates whether a frame is traveling toward or from the relay station.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Direction {
    /// Frame is heading toward the relay (not yet relayed).
    Inbound,
    /// Frame was sent by the relay station (already relayed).
    Outbound,
}

// ---------------------------------------------------------------------------
// FrameInfo
// ---------------------------------------------------------------------------

/// A parsed ARNGLL frame (header fields only; payload returned separately).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct FrameInfo {
    /// ARNGLL version (0 = experimental, 1 = release).
    pub(crate) version: u8,
    /// The frame type (Beacon, Data, Ack, MacCommand).
    pub(crate) frame_type: FrameType,
    /// Whether the sender requests a MAC-layer acknowledgment.
    pub(crate) ack_requested: bool,
    /// Optional network identifier.
    pub(crate) network_id: Option<NetworkId>,
    /// Destination address (empty for Ack frames).
    pub(crate) dst: HamAddr,
    /// Source address.
    pub(crate) src: HamAddr,
    /// Optional relay address and direction.
    pub(crate) relay: Option<(HamAddr, Direction)>,
    /// The security header and MIC of a secured frame.
    pub(crate) security: Option<Security>,
    /// Acknowledgment CRC (only meaningful for Ack frames).
    pub(crate) ack_crc: u16,
}

impl FrameInfo {
    /// An empty/default frame for use as a base.
    pub const EMPTY: Self = Self {
        version: VERSION_EXPERIMENTAL,
        frame_type: FrameType::Data,
        ack_requested: false,
        network_id: None,
        dst: HamAddr::EMPTY,
        src: HamAddr::EMPTY,
        relay: None,
        ack_crc: 0,
        security: None,
    };

    /// What kind of frame this is.
    pub fn frame_type(&self) -> FrameType {
        self.frame_type
    }

    /// The station it is for.
    pub fn dst(&self) -> HamAddr {
        self.dst
    }

    /// The station it is from.
    pub fn src(&self) -> HamAddr {
        self.src
    }

    /// Build a data frame with the given addresses and optional relay.
    pub fn data(dst: HamAddr, src: HamAddr, relay: Option<(HamAddr, Direction)>) -> Self {
        Self {
            frame_type: FrameType::Data,
            dst,
            src,
            relay,
            ..Self::EMPTY
        }
    }

    /// The same header as a frame of `frame_type`.
    #[must_use]
    pub fn as_type(self, frame_type: FrameType) -> Self {
        Self { frame_type, ..self }
    }

    /// The same frame on the network `network_id` names, or on none.
    #[must_use]
    pub fn with_network_id(self, network_id: Option<NetworkId>) -> Self {
        Self { network_id, ..self }
    }

    /// The network the frame names, when it does.
    pub fn network_id(&self) -> Option<NetworkId> {
        self.network_id
    }

    /// The same frame, asking (or not) for a MAC-level acknowledgment.
    #[must_use]
    pub fn with_ack_requested(self, ack_requested: bool) -> Self {
        Self {
            ack_requested,
            ..self
        }
    }

    /// Whether the sender asked for a MAC-level acknowledgment.
    pub fn ack_requested(&self) -> bool {
        self.ack_requested
    }

    /// The relay station the frame goes through, and which way it
    /// was going when it was heard, when it names one.
    pub fn relay(&self) -> Option<(HamAddr, Direction)> {
        self.relay
    }

    /// The checksum an Ack frame names: that of the frame it answers.
    /// Zero on any other kind of frame.
    pub fn ack_crc(&self) -> u16 {
        self.ack_crc
    }

    /// The frame's security header and MIC, when it is secured.
    pub fn security(&self) -> Option<Security> {
        self.security
    }

    /// The same frame, secured as `security` says, or not.
    #[must_use]
    pub fn with_security(self, security: Option<Security>) -> Self {
        Self { security, ..self }
    }

    /// Parse raw bytes into a `FrameInfo` and a payload slice.
    pub fn parse(bytes: &[u8]) -> Result<(Self, &[u8]), Error> {
        let (info, _, payload) = Self::parser(&mut Input::new(bytes))?;
        Ok((info, payload))
    }

    /// The frame, and where its secured parts lie when it is secured:
    /// what sealing and opening work on, read once by the parser.
    pub(crate) fn parse_spanned(bytes: &[u8]) -> Result<(Self, Option<Spans>), Error> {
        let (info, spans, _) = Self::parser(&mut Input::new(bytes))?;
        Ok((info, spans))
    }

    /// The header, and for a secured frame the MIC off the end of what
    /// follows: the frame, where its secured parts lie, and its payload.
    fn parser<'a>(input: &mut Input<'a>) -> Result<(Self, Option<Spans>, &'a [u8]), Error> {
        let start = wire::at(input);
        let msb = binary::u8.map(FcfMsb::from_bits).parse_next(input)?;
        let version = msb.version();
        if version != VERSION_EXPERIMENTAL && version != VERSION_1 {
            return Err(Error::UnsupportedVersion(version));
        }
        let frame_type = FrameType::from_bits(msb.frame_type());
        let ack = frame_type == FrameType::Ack;
        // Spec: an Ack has no destination, and says so with dst_len 0.
        if ack && msb.dst_len().octets() != 2 {
            return Err(Error::AckWithDst);
        }
        // The LSB, with the flags, is every frame's but an Ack's.
        let lsb = cond(!ack, binary::u8.map(FcfLsb::from_bits))
            .parse_next(input)?
            .unwrap_or_else(|| FcfLsb::from_bits(0));
        let network_id = cond(lsb.netid(), binary::be_u16.map(NetworkId)).parse_next(input)?;
        let dst = cond(!ack, address(msb.dst_len().octets()))
            .parse_next(input)?
            .unwrap_or(HamAddr::EMPTY);
        let src_at = wire::at(input);
        let src = address(msb.src_len().octets()).parse_next(input)?;
        let head_end = wire::at(input);
        let relay = cond(lsb.relay(), address(lsb.relay_len().octets()))
            .parse_next(input)?
            .map(|relay| {
                let direction = if lsb.direction() {
                    Direction::Outbound
                } else {
                    Direction::Inbound
                };
                (relay, direction)
            });
        let ack_crc = cond(ack, binary::be_u16).parse_next(input)?.unwrap_or(0);
        let (security, spans, payload) = if lsb.security() {
            let (security, found, payload) = security(input)?;
            let spans = Spans {
                head: start..head_end,
                src: src_at..head_end,
                scf: found.scf,
                counter: found.counter,
                payload: found.payload,
                mic: found.mic,
            };
            (Some(security), Some(spans), payload)
        } else {
            (None, None, token::rest.parse_next(input)?)
        };
        let info = FrameInfo {
            version,
            frame_type,
            ack_requested: lsb.ack_requested(),
            network_id,
            dst,
            src,
            relay,
            ack_crc,
            security,
        };
        Ok((info, spans, payload))
    }

    /// Encode this frame with the given payload into a byte vector.
    pub fn to_vec(&self, payload: &[u8]) -> Vec<u8> {
        let header_max = 2 + 2 + 8 + 8 + 8 + 2; // FCF + netid + dst + src + relay + ack_crc
        let mut out = Vec::with_capacity(header_max + payload.len());

        // Spec: "For ACK packets, the destination address length flag
        // MUST be set to zero."
        let dst_len_code = if self.frame_type == FrameType::Ack {
            AddrLen::from_bits(0)
        } else {
            AddrLen::of(&self.dst)
        };
        let msb = FcfMsb::new()
            .with_version(self.version)
            .with_frame_type(self.frame_type.to_u8())
            .with_dst_len(dst_len_code)
            .with_src_len(AddrLen::of(&self.src));
        out.push(msb.into_bits());

        if self.frame_type != FrameType::Ack {
            let relay_len_code = self
                .relay
                .map_or(AddrLen::from_bits(0), |(relay, _)| AddrLen::of(&relay));
            let is_outbound = matches!(self.relay, Some((_, Direction::Outbound)));
            let lsb = FcfLsb::new()
                .with_netid(self.network_id.is_some())
                .with_ack_requested(self.ack_requested)
                .with_relay(self.relay.is_some())
                .with_direction(is_outbound)
                .with_relay_len(relay_len_code)
                .with_security(self.security.is_some());
            out.push(lsb.into_bits());
        }

        if let Some(nid) = self.network_id {
            out.extend_from_slice(&nid.0.to_be_bytes());
        }
        if self.frame_type != FrameType::Ack {
            out.extend_from_slice(self.dst.as_bytes());
        }
        out.extend_from_slice(self.src.as_bytes());
        if let Some((relay, _)) = self.relay {
            out.extend_from_slice(relay.as_bytes());
        }
        if self.frame_type == FrameType::Ack {
            out.extend_from_slice(&self.ack_crc.to_be_bytes());
        }
        if let Some(security) = &self.security {
            out.push(security.scf());
            out.extend_from_slice(&security.counter.to_be_bytes());
            if let KeyId::Index(index) = security.key {
                out.push(index);
            }
        }
        out.extend_from_slice(payload);
        if let Some(security) = &self.security {
            out.extend_from_slice(security.mic.as_bytes());
        }

        out
    }
}

// ---------------------------------------------------------------------------
// Winnow parser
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

impl<'a> FromExternalError<Input<'a>, hamaddr::Error> for Error {
    fn from_external_error(_: &Input<'a>, _: hamaddr::Error) -> Self {
        Self::InvalidAddress
    }
}

/// `len` bytes as an address.
fn address<'a>(len: usize) -> impl Parser<Input<'a>, HamAddr, Error> {
    token::take(len).try_map(HamAddr::parse)
}

impl Mic {
    /// The MIC of `len` octets off the wire.
    fn parser<'a>(len: MicLen) -> impl Parser<Input<'a>, Self, Error> {
        token::take(len.octets()).map(move |octets: &[u8]| {
            let mut mic = Self::unsealed(len);
            mic.octets[..octets.len()].copy_from_slice(octets);
            mic
        })
    }
}

/// A secured frame's `SECINFO`, and its MIC off the end of what
/// follows: the security, where its parts lie, and the payload
/// between.
fn security<'a>(input: &mut Input<'a>) -> Result<(Security, SecuritySpans, &'a [u8]), Error> {
    let scf_at = wire::at(input);
    let (scf, counter) = (binary::u8.map(Scf::from_bits), binary::be_u32).parse_next(input)?;
    let key = match scf.kim() {
        0 => KeyId::Pair,
        1 => KeyId::Index(binary::u8.parse_next(input)?),
        kim => return Err(Error::ReservedKeyMode(kim)),
    };
    let len = MicLen::from_bits(scf.mic_len());
    let remaining = token::rest_len.parse_next(input)?;
    let Some(payload_len) = remaining.checked_sub(len.octets()) else {
        return Err(Error::TooShort(wire::whole(input)));
    };
    let payload_at = wire::at(input);
    let (payload, mic) = (token::take(payload_len), Mic::parser(len)).parse_next(input)?;
    let security = Security {
        encrypted: scf.encrypted(),
        key,
        counter,
        mic,
    };
    let spans = SecuritySpans {
        scf: scf_at,
        counter: scf_at + 1..scf_at + 5,
        payload: payload_at..payload_at + payload_len,
        mic: payload_at + payload_len..wire::at(input),
    };
    Ok((security, spans, payload))
}

/// Where a secured frame's security parts lie: what [`security`]
/// found, before the head is known.
struct SecuritySpans {
    scf: usize,
    counter: Range<usize>,
    payload: Range<usize>,
    mic: Range<usize>,
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(s: &str) -> HamAddr {
        HamAddr::try_from_callsign(s).unwrap()
    }

    #[test]
    fn roundtrip_data_frame() {
        let frame = FrameInfo::data(addr("X1X"), addr("HUXLEY"), None);
        let payload = b"Payload";
        let bytes = frame.to_vec(payload);
        let (decoded, decoded_payload) = FrameInfo::parse(&bytes).unwrap();
        assert_eq!(decoded, frame);
        assert_eq!(decoded_payload, payload);
    }

    #[test]
    fn roundtrip_ack_frame() {
        let frame = FrameInfo {
            frame_type: FrameType::Ack,
            src: addr("HUXLEY"),
            ack_crc: 0xBEEF,
            ..FrameInfo::EMPTY
        };
        let bytes = frame.to_vec(&[]);
        let (decoded, decoded_payload) = FrameInfo::parse(&bytes).unwrap();
        assert_eq!(decoded, frame);
        assert!(decoded_payload.is_empty());
    }

    #[test]
    fn parse_beacon_spec_vector() {
        let bytes = [
            0x05, 0x40, 0x13, 0x37, 0x5C, 0xAC, 0x70, 0xF8, 0x5C, 0xB6, 0x26, 0xE8, 0x06, 0x28,
            0x39, 0x41, 0x4D, 0x2D, 0x54, 0x41, 0x4B, 0x00, 0x29, 0x18, 0xFA, 0x9C,
        ];
        let (frame, payload) = FrameInfo::parse(&bytes).unwrap();

        assert_eq!(frame.frame_type, FrameType::Beacon);
        assert_eq!(frame.network_id, Some(NetworkId(0x1337)));
        assert_eq!(frame.dst, addr("N6DRC"));
        assert_eq!(frame.src, addr("N6NFI"));
        assert!(!frame.ack_requested);
        assert!(frame.relay.is_none());
        assert_eq!(
            payload,
            &[
                0x06, 0x28, 0x39, 0x41, 0x4D, 0x2D, 0x54, 0x41, 0x4B, 0x00, 0x29, 0x18, 0xFA, 0x9C
            ]
        );
    }

    #[test]
    fn roundtrip_beacon_with_netid() {
        let frame = FrameInfo {
            frame_type: FrameType::Beacon,
            network_id: Some(NetworkId(0x1337)),
            dst: addr("N6DRC"),
            src: addr("N6NFI"),
            ..FrameInfo::EMPTY
        };
        let payload = &[
            0x06, 0x28, 0x39, 0x41, 0x4D, 0x2D, 0x54, 0x41, 0x4B, 0x00, 0x29, 0x18, 0xFA, 0x9C,
        ];
        let bytes = frame.to_vec(payload);
        let (decoded, decoded_payload) = FrameInfo::parse(&bytes).unwrap();
        assert_eq!(decoded, frame);
        assert_eq!(decoded_payload, payload);
    }

    #[test]
    fn roundtrip_data_with_relay() {
        let frame = FrameInfo::data(
            addr("X1X"),
            addr("HUXLEY"),
            Some((addr("VK3XX"), Direction::Inbound)),
        );
        let payload = b"Hello";
        let bytes = frame.to_vec(payload);
        let (decoded, decoded_payload) = FrameInfo::parse(&bytes).unwrap();
        assert_eq!(decoded, frame);
        assert_eq!(decoded_payload, payload);
    }

    #[test]
    fn roundtrip_data_ack_requested_from_relay() {
        let frame = FrameInfo {
            frame_type: FrameType::Data,
            ack_requested: true,
            dst: addr("X1X"),
            src: addr("HUXLEY"),
            relay: Some((addr("N6DRC"), Direction::Outbound)),
            ..FrameInfo::EMPTY
        };
        let payload = b"test";
        let bytes = frame.to_vec(payload);
        let (decoded, decoded_payload) = FrameInfo::parse(&bytes).unwrap();
        assert_eq!(decoded, frame);
        assert_eq!(decoded_payload, payload);
    }

    #[test]
    fn parse_too_short() {
        assert_eq!(FrameInfo::parse(&[0x05]), Err(Error::TooShort(1)));
    }

    #[test]
    fn parse_bad_version() {
        // Version 2 (bits 7-6 = 0b10) is unsupported.
        let bytes = [0x80, 0x00, 0x00, 0x00, 0x00];
        assert_eq!(FrameInfo::parse(&bytes), Err(Error::UnsupportedVersion(2)));
    }

    // --- Secured frames (ukza-3fe.1) ---

    /// A data frame from N6NFI to N6DRC with "hi" in it, secured with
    /// key index 7, counter 0x01020304 and an 8-octet MIC of 0xAA.
    fn secured() -> (FrameInfo, Vec<u8>) {
        let mic = Mic::from_octets(&[0xAA; 8]).unwrap();
        let frame =
            FrameInfo::data(addr("N6DRC"), addr("N6NFI"), None).with_security(Some(Security {
                encrypted: false,
                key: KeyId::Index(7),
                counter: 0x0102_0304,
                mic,
            }));
        let mut wire = std::vec![
            0x15, 0x80, // FCF: data, 4-octet addresses; S
            0x5C, 0xAC, 0x70, 0xF8, // N6DRC
            0x5C, 0xB6, 0x26, 0xE8, // N6NFI
            0x28, // SCF: not encrypted, 8-octet MIC, key by index
            0x01, 0x02, 0x03, 0x04, // FCNT
            0x07, // KID
            b'h', b'i',
        ];
        wire.extend([0xAA; 8]);
        (frame, wire)
    }

    #[test]
    fn a_secured_frame_is_written_with_its_security_header_and_mic() {
        let (frame, wire) = secured();
        assert_eq!(frame.to_vec(b"hi"), wire);
    }

    #[test]
    fn a_secured_frame_reads_back_as_it_was_written() {
        let (frame, wire) = secured();
        let (read, payload) = FrameInfo::parse(&wire).unwrap();
        assert_eq!((read, payload), (frame, &b"hi"[..]));
    }

    #[test]
    fn a_key_named_by_addresses_has_no_key_index_on_the_wire() {
        let frame =
            FrameInfo::data(addr("N6DRC"), addr("N6NFI"), None).with_security(Some(Security {
                encrypted: true,
                key: KeyId::Pair,
                counter: 9,
                mic: Mic::from_octets(&[0x11; 4]).unwrap(),
            }));
        let wire = frame.to_vec(b"x");
        assert_eq!(
            &wire[10..],
            &[0x80, 0x00, 0x00, 0x00, 0x09, b'x', 0x11, 0x11, 0x11, 0x11],
            "SCF: encrypted, 4-octet MIC, key by addresses; FCNT; payload; MIC"
        );
        assert_eq!(FrameInfo::parse(&wire).unwrap(), (frame, &b"x"[..]));
    }

    #[test]
    fn the_parser_says_where_a_secured_frames_parts_lie() {
        let frame =
            FrameInfo::data(addr("N6DRC"), addr("N6NFI"), None).with_security(Some(Security {
                encrypted: true,
                key: KeyId::Pair,
                counter: 9,
                mic: Mic::from_octets(&[0x11; 4]).unwrap(),
            }));
        let wire = frame.to_vec(b"x");
        let (parsed, spans) = FrameInfo::parse_spanned(&wire).unwrap();
        assert_eq!(parsed, frame);
        assert_eq!(
            spans,
            Some(Spans {
                head: 0..10,
                src: 6..10,
                scf: 10,
                counter: 11..15,
                payload: 15..16,
                mic: 16..20,
            })
        );
        let plain = FrameInfo::data(addr("N6DRC"), addr("N6NFI"), None).to_vec(b"x");
        assert_eq!(FrameInfo::parse_spanned(&plain).unwrap().1, None);
    }

    #[test]
    fn a_reserved_key_mode_or_a_mic_longer_than_the_frame_is_refused() {
        let (_, mut wire) = secured();
        wire[10] = 0x30; // KIM 2
        assert_eq!(FrameInfo::parse(&wire), Err(Error::ReservedKeyMode(2)));
        let (_, wire) = secured();
        assert_eq!(FrameInfo::parse(&wire[..20]), Err(Error::TooShort(20)));
    }

    // --- Truncated field paths ---

    #[test]
    fn parse_truncated_lsb() {
        // Data frame MSB only (1 byte) — no LSB available.
        // MSB: ver=0, type=Data(1), dst_len=00(2 bytes), src_len=00(2 bytes).
        let bytes = [0x10];
        assert_eq!(FrameInfo::parse(&bytes), Err(Error::TooShort(1)));
    }

    #[test]
    fn parse_truncated_network_id() {
        // Data frame with netid flag set but no netid bytes.
        // MSB: ver=0, type=Data, dst=2, src=2.
        // LSB: netid=1, no security, no ack, no relay.
        let bytes = [0x10, 0x40];
        assert_eq!(FrameInfo::parse(&bytes), Err(Error::TooShort(2)));
    }

    #[test]
    fn parse_truncated_dst_address() {
        // Data frame with enough for FCF but not enough for dst address.
        // MSB: ver=0, type=Data, dst_len=00(2 bytes), src_len=00(2 bytes).
        // LSB: no flags.
        let bytes = [0x10, 0x00];
        assert_eq!(FrameInfo::parse(&bytes), Err(Error::TooShort(2)));
    }

    #[test]
    fn parse_truncated_src_address() {
        // Data frame with dst present but src truncated.
        // MSB: ver=0, type=Data, dst_len=00(2 bytes), src_len=01(4 bytes).
        // LSB: no flags.
        // Need: 2 FCF + 2 dst + 4 src = 8; provide only 5.
        let bytes = [0x11, 0x00, 0xFF, 0xFF, 0xFF];
        assert_eq!(FrameInfo::parse(&bytes), Err(Error::TooShort(5)));
    }

    #[test]
    fn parse_truncated_relay_address() {
        // Data frame with relay flag set but relay bytes truncated.
        let frame = FrameInfo::data(
            addr("X1X"),
            addr("HUXLEY"),
            Some((addr("VK3XX"), Direction::Inbound)),
        );
        let bytes = frame.to_vec(b"");
        // Chop off the relay address bytes.
        let relay_start = bytes.len() - addr("VK3XX").len();
        let truncated = &bytes[..relay_start];
        assert_eq!(
            FrameInfo::parse(truncated),
            Err(Error::TooShort(truncated.len()))
        );
    }

    #[test]
    fn parse_truncated_ack_crc() {
        // Ack frame with truncated CRC.
        // MSB: ver=0, type=Ack(2), dst_len=00, src_len=00(2 bytes).
        // No LSB for Ack. Need: 1 FCF + 2 src + 2 CRC = 5.
        // Provide only 3 (FCF + src, no CRC).
        let bytes = [0x20, 0xFF, 0xFF];
        assert_eq!(FrameInfo::parse(&bytes), Err(Error::TooShort(3)));
    }

    #[test]
    fn roundtrip_relay_direction_toward() {
        // Inbound encodes direction bit = 0.
        let frame = FrameInfo::data(
            addr("X1X"),
            addr("HUXLEY"),
            Some((addr("VK3XX"), Direction::Inbound)),
        );
        let bytes = frame.to_vec(b"test");
        let (decoded, payload) = FrameInfo::parse(&bytes).unwrap();
        assert_eq!(decoded.relay, Some((addr("VK3XX"), Direction::Inbound)));
        assert_eq!(payload, b"test");
    }

    #[test]
    fn roundtrip_relay_direction_from() {
        // Outbound encodes direction bit = 1.
        let frame = FrameInfo::data(
            addr("X1X"),
            addr("HUXLEY"),
            Some((addr("N6DRC"), Direction::Outbound)),
        );
        let bytes = frame.to_vec(b"relayed");
        let (decoded, payload) = FrameInfo::parse(&bytes).unwrap();
        assert_eq!(decoded.relay, Some((addr("N6DRC"), Direction::Outbound)));
        assert_eq!(payload, b"relayed");
    }

    #[test]
    fn no_relay_means_no_direction() {
        let frame = FrameInfo::data(addr("X1X"), addr("HUXLEY"), None);
        assert!(frame.relay.is_none());
        let bytes = frame.to_vec(b"");
        let (decoded, _) = FrameInfo::parse(&bytes).unwrap();
        assert!(decoded.relay.is_none());
    }

    // --- parsing ---

    #[test]
    fn parse_data_frame() {
        let frame = FrameInfo::data(addr("X1X"), addr("HUXLEY"), None);
        let bytes = frame.to_vec(b"payload");
        assert_eq!(FrameInfo::parse(&bytes), Ok((frame, &b"payload"[..])));
    }

    #[test]
    fn parse_data_with_relay() {
        let frame = FrameInfo::data(
            addr("X1X"),
            addr("HUXLEY"),
            Some((addr("VK3XX"), Direction::Inbound)),
        );
        let bytes = frame.to_vec(b"test");
        assert_eq!(FrameInfo::parse(&bytes), Ok((frame, &b"test"[..])));
    }

    #[test]
    fn a_header_cut_short_is_too_short() {
        assert_eq!(FrameInfo::parse(&[0x05]), Err(Error::TooShort(1)));
    }

    #[test]
    fn a_header_of_an_unknown_version_is_refused() {
        // Version 2 (bits 7-6 = 0b10) → unsupported.
        assert_eq!(
            FrameInfo::parse(&[0x80, 0x00, 0x00, 0x00, 0x00]),
            Err(Error::UnsupportedVersion(2))
        );
    }

    // --- FCF bitfield layout verification ---

    #[test]
    fn fcf_msb_beacon_spec_vector() {
        // ARNGLL spec beacon: MSB = 0x05
        // version=0, type=Beacon(0), dst_len=1(4 bytes), src_len=1(4 bytes)
        let msb = FcfMsb::from_bits(0x05);
        assert_eq!(msb.version(), 0);
        assert_eq!(msb.frame_type(), 0); // Beacon
        assert_eq!(msb.dst_len(), AddrLen::from_bits(1));
        assert_eq!(msb.src_len(), AddrLen::from_bits(1));
    }

    #[test]
    fn fcf_msb_roundtrip() {
        // Data frame (type=1), version=0, dst_len=0(2 bytes), src_len=1(4 bytes)
        let msb = FcfMsb::new()
            .with_version(0)
            .with_frame_type(1)
            .with_dst_len(AddrLen::from_bits(0))
            .with_src_len(AddrLen::from_bits(1));
        assert_eq!(msb.into_bits(), 0x11);

        // Verify against hand-computed: (0 << 6) | (1 << 4) | (0 << 2) | 1 = 0x11
    }

    #[test]
    fn fcf_msb_all_fields_max() {
        // version=3, type=3, dst=3, src=3 → 0xFF
        let msb = FcfMsb::new()
            .with_version(3)
            .with_frame_type(3)
            .with_dst_len(AddrLen::from_bits(3))
            .with_src_len(AddrLen::from_bits(3));
        assert_eq!(msb.into_bits(), 0xFF);
    }

    #[test]
    fn fcf_lsb_beacon_spec_vector() {
        // ARNGLL spec beacon: LSB = 0x40
        // netid=true, all others=false
        let lsb = FcfLsb::from_bits(0x40);
        assert!(!lsb.security());
        assert!(lsb.netid());
        assert!(!lsb.ack_requested());
        assert!(!lsb.relay());
        assert!(!lsb.direction());
        assert_eq!(lsb.relay_len(), AddrLen::from_bits(0));
    }

    #[test]
    fn fcf_lsb_relay_inbound() {
        // relay=true, direction=false (Inbound), relay_len=0 → bit 4 set → 0x10
        let lsb = FcfLsb::new().with_relay(true).with_direction(false);
        assert_eq!(lsb.into_bits(), 0x10);
    }

    #[test]
    fn fcf_lsb_relay_outbound() {
        // relay=true, direction=true (Outbound), relay_len=0 → bits 4,3 set → 0x18
        let lsb = FcfLsb::new().with_relay(true).with_direction(true);
        assert_eq!(lsb.into_bits(), 0x18);
    }

    #[test]
    fn ack_encodes_dst_len_zero() {
        // Spec: "For ACK packets, the destination address length flag MUST
        // be set to zero."  Even if self.dst is non-empty, the MSB dst_len
        // must be 0.
        let frame = FrameInfo {
            frame_type: FrameType::Ack,
            dst: addr("N6DRC"), // non-empty dst — encoder must ignore it
            src: addr("N6NFI"),
            ack_crc: 0x1234,
            ..FrameInfo::EMPTY
        };
        let bytes = frame.to_vec(&[]);
        let msb = FcfMsb::from_bits(bytes[0]);
        assert_eq!(
            msb.dst_len(),
            AddrLen::from_bits(0),
            "Ack MSB dst_len must be 0"
        );
    }

    #[test]
    fn ack_spec_vector_fcf_msb() {
        // ARNGLL spec Ack example: MSB = 0x21
        // version=0, frame_type=2(Ack), dst_len=0, src_len=1(4 bytes)
        let frame = FrameInfo {
            frame_type: FrameType::Ack,
            src: addr("N6NFI"),
            ack_crc: 0xBEEF,
            ..FrameInfo::EMPTY
        };
        let bytes = frame.to_vec(&[]);
        assert_eq!(bytes[0], 0x21, "Ack MSB should match spec vector");
    }

    #[test]
    fn reject_ack_with_nonzero_dst_len() {
        // Spec: "a value other than zero being present in the destination
        // address length field MUST cause the entire packet to be ignored."
        //
        // Craft an Ack MSB with dst_len=1 (invalid per spec).
        let msb = FcfMsb::new()
            .with_version(0)
            .with_frame_type(FrameType::Ack.to_u8())
            .with_dst_len(AddrLen::from_bits(1)) // invalid for Ack
            .with_src_len(AddrLen::from_bits(1));
        let src_bytes = addr("N6NFI").as_bytes()[..4].to_vec();
        let mut bytes = vec![msb.into_bits()];
        bytes.extend_from_slice(&src_bytes);
        bytes.extend_from_slice(&0xBEEFu16.to_be_bytes());
        assert!(FrameInfo::parse(&bytes).is_err());
    }

    #[test]
    fn fcf_lsb_all_flags() {
        // security + netid + ack + relay + dir + relay_len=3
        // = 0x80 | 0x40 | 0x20 | 0x10 | 0x08 | 0x03 = 0xFB (reserved bit 2 is 0)
        let lsb = FcfLsb::new()
            .with_security(true)
            .with_netid(true)
            .with_ack_requested(true)
            .with_relay(true)
            .with_direction(true)
            .with_relay_len(AddrLen::from_bits(3));
        assert_eq!(lsb.into_bits(), 0xFB);
    }
}

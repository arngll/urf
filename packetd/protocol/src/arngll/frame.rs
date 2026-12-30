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

use urf::arngll::{HamAddr, HamAddrError};
use urf::codec::{self, Input};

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
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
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

impl fmt::Display for NetworkId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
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
    pub const fn octets(self) -> usize {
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
        Self { len, octets: [0; 16] }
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
/// them: what the MIC covers and what it seals.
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

/// What a secured frame's `SECINFO` says, and its MIC.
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
        Self { encrypted: false, key, counter, mic: Mic::unsealed(mic_len) }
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
    #[error("ARNGLL Ack frame has {0} octets after its checksum")]
    AckWithPayload(usize),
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

pub(crate) fn with_direction(octets: &[u8], direction: Direction) -> Vec<u8> {
    let mut octets = octets.to_vec();
    if let Some(lsb) = octets.get_mut(1) {
        let onward = direction == Direction::Outbound;
        *lsb = FcfLsb::from_bits(*lsb).with_direction(onward).into_bits();
    }
    octets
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
    pub const fn longest_header(mic: Option<MicLen>) -> usize {
        let addressed = 2 + 8 + 8 + 8 + 2;
        match mic {
            Some(mic) => addressed + 1 + 4 + 1 + mic.octets(),
            None => addressed,
        }
    }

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
        Self { dst, src, relay, ..Self::EMPTY }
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

    #[must_use]
    pub fn on_network(self, network: NetworkId) -> Self {
        let named = match self.frame_type {
            FrameType::Ack => false,
            FrameType::Data => network != NetworkId::default(),
            FrameType::Beacon | FrameType::MacCommand => true,
        };
        self.with_network_id(named.then_some(network))
    }

    pub fn network(&self) -> NetworkId {
        self.network_id.unwrap_or_default()
    }

    /// The same frame, asking (or not) for a MAC-level acknowledgment.
    #[must_use]
    pub fn with_ack_requested(self, ack_requested: bool) -> Self {
        Self { ack_requested, ..self }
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
        let start = codec::at(input);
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
        let src_at = codec::at(input);
        let src = address(msb.src_len().octets()).parse_next(input)?;
        let head_end = codec::at(input);
        let relay =
            cond(lsb.relay(), address(lsb.relay_len().octets())).parse_next(input)?.map(|relay| {
                let direction =
                    if lsb.direction() { Direction::Outbound } else { Direction::Inbound };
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
        if ack && !payload.is_empty() {
            return Err(Error::AckWithPayload(payload.len()));
        }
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
            let relay_len_code =
                self.relay.map_or(AddrLen::from_bits(0), |(relay, _)| AddrLen::of(&relay));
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
        Self::TooShort(codec::whole(input))
    }

    fn into_inner(self) -> Result<Self, Self> {
        Ok(self)
    }
}

impl<'a> FromExternalError<Input<'a>, HamAddrError> for Error {
    fn from_external_error(_: &Input<'a>, _: HamAddrError) -> Self {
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
    let scf_at = codec::at(input);
    let (scf, counter) = (binary::u8.map(Scf::from_bits), binary::be_u32).parse_next(input)?;
    let key = match scf.kim() {
        0 => KeyId::Pair,
        1 => KeyId::Index(binary::u8.parse_next(input)?),
        kim => return Err(Error::ReservedKeyMode(kim)),
    };
    let len = MicLen::from_bits(scf.mic_len());
    let remaining = token::rest_len.parse_next(input)?;
    let Some(payload_len) = remaining.checked_sub(len.octets()) else {
        return Err(Error::TooShort(codec::whole(input)));
    };
    let payload_at = codec::at(input);
    let (payload, mic) = (token::take(payload_len), Mic::parser(len)).parse_next(input)?;
    let security = Security { encrypted: scf.encrypted(), key, counter, mic };
    let spans = SecuritySpans {
        scf: scf_at,
        counter: scf_at + 1..scf_at + 5,
        payload: payload_at..payload_at + payload_len,
        mic: payload_at + payload_len..codec::at(input),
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
mod tests;

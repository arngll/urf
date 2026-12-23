//! XID (Exchange Identification) parameter negotiation.
//!
//! Before a connection is made (6.3.2), the caller's XID command and
//! the peer's XID response negotiate operational parameters: modulus,
//! window size, I-field length, ack timer, retries, and HDLC optional
//! functions.  The SABM(E) that follows asks for what they settled.
//!
//! The info field of an XID U-frame uses ISO 8885 encoding:
//! FI (0x82) + GI (0x80) + 2-byte group length + PI/PL/PV tuples.
//!
//! Reference: AX.25 v2.2 spec section 4.3.3.7, figure 4.5.

use std::time::Duration;

use bitflags::bitflags;

use winnow::error::{EmptyError, ParserError};
use winnow::prelude::*;
use winnow::{binary, token};

use super::state::{Compression, NegotiatedParams, RejectMode, RetriesRestart, WindowSize};
use urf::codec::wire::Input;
use urf_protocol::ax25::Modulus;

// Wire format constants.
const FORMAT_IDENTIFIER: u8 = 0x82; // ISO 8885
const GROUP_IDENTIFIER: u8 = 0x80; // Parameter negotiation

// Parameter identifiers (PI).
const PI_CLASSES: u8 = 0x02;
const PI_HDLC_OPTIONS: u8 = 0x03;
const PI_I_FIELD_LENGTH_RX: u8 = 0x06;
const PI_WINDOW_SIZE_RX: u8 = 0x08;
const PI_ACK_TIMER: u8 = 0x09;
const PI_RETRIES: u8 = 0x0A;
const PI_CAN_COMPRESS: u8 = 0x10;
const PI_COMPRESS_OK: u8 = 0x11;

const DEFAULT_I_FIELD_LENGTH_RX: u16 = 256;
const DEFAULT_WINDOW_MOD8: u8 = 4;
const DEFAULT_WINDOW_MOD128: u8 = 32;
const DEFAULT_ACK_TIMER_MS: u32 = 3000;
const DEFAULT_RETRIES: u8 = 10;

/// AX.25 v2.0's I field, 256 octets: the least receive limit a peer
/// is believed to have.
pub const LEAST_RECEIVE_LIMIT: u16 = 256;

bitflags! {
    /// Classes of Procedures (PI 0x02), two octets, from figure 4.5:
    /// bit 0 balanced ABM is always one, bits 1-4 and 7-15 are always
    /// zero, and one of bit 5 half duplex or bit 6 full duplex is set.
    /// The modulus is not here; it is in the HDLC optional functions.
    /// A peer's bits the figure has at zero are kept as they came.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(crate) struct Classes: u16 {
        /// Balanced asynchronous mode: every AX.25 station.
        const ABM = 1 << 0;
        /// Half duplex: every AX.25 station.
        const HALF_DUPLEX = 1 << 5;
    }
}

bitflags! {
    /// HDLC Optional Functions (PI 0x03), three octets, from figure
    /// 4.5.  Four of them are always one: extended address, TEST
    /// command/response, the 16-bit FCS and synchronous transmit.
    /// Implicit reject is bit 1 and selective reject is bit 2, and
    /// clearing both is not allowed.  Modulo 8 is bit 10 with bit 11
    /// reset, and modulo 128 is bit 11 with bit 10 reset.  SREJ
    /// multiframe, bit 21, is one or zero.  Everything else the figure
    /// marks as always zero.  A peer's bits the figure has at zero are
    /// kept as they came.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(crate) struct HdlcOptions: u32 {
        /// Implicit reject.
        const REJ = 1 << 1;
        /// Selective reject.
        const SREJ = 1 << 2;
        /// Extended addressing: what tells the octets' order apart.
        const EXTENDED_ADDRESS = 1 << 7;
        /// Modulo 8 sequence numbers.
        const MOD8 = 1 << 10;
        /// Modulo 128 sequence numbers.
        const MOD128 = 1 << 11;
        /// The TEST command and response.
        const TEST = 1 << 13;
        /// The 16-bit frame check sequence.
        const FCS16 = 1 << 15;
        /// Synchronous transmission.
        const SYNC_TX = 1 << 17;
        /// SREJ multiframe: an SREJ may name more than one frame.
        const SREJ_MULTIFRAME = 1 << 21;
        /// The four bits figure 4.5 has at one in every XID.
        const ALWAYS = Self::EXTENDED_ADDRESS.bits()
            | Self::TEST.bits()
            | Self::FCS16.bits()
            | Self::SYNC_TX.bits();
    }
}

/// Which way round a bit field's octets go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Order {
    /// The lowest-numbered bits first, which is how figure 4.6's worked
    /// example reads and what Direwolf and JNOS2 send.  So a mod-128
    /// link proposing implicit reject sends 0x82 0xA8 0x02: extended
    /// address and reject in the first octet, the 16-bit FCS, TEST and
    /// modulo 128 in the second, synchronous transmit in the third.
    Figure,
    /// The most significant octet first, which is how LinBPQ reads and
    /// writes the field (L2Code.c, ProcessXIDCommand and L2SENDXID).
    Reversed,
}

impl Order {
    /// The three octets of a bit field, lowest-numbered bits first,
    /// put in this order.
    fn arrange(self, [a, b, c]: [u8; 3]) -> [u8; 3] {
        match self {
            Self::Figure => [a, b, c],
            Self::Reversed => [c, b, a],
        }
    }
}

/// A bit field's three octets, in `order`.
fn bits_to_octets(value: u32, order: Order) -> [u8; 3] {
    let [a, b, c, _] = value.to_le_bytes();
    order.arrange([a, b, c])
}

/// A bit field's bits from its three octets, in either order.
///
/// LinBPQ reverses these octets: it reads them into one integer
/// most-significant first and then uses figure 4.5's bit numbers on
/// that, so its own field decodes to nonsense under the figure -- no
/// extended address, no synchronous transmit, and two bits the figure
/// has at zero.  Reading either way costs nothing and is the only way
/// to make sense of the XID it sends before its SABM.  What decides is
/// the extended address bit, which figure 4.5 has at one always: it is
/// in the first octet one way round and the last the other.
fn octets_to_bits([a, b, c]: [u8; 3]) -> HdlcOptions {
    let forward = HdlcOptions::from_bits_retain(u32::from_le_bytes([a, b, c, 0]));
    if forward.contains(HdlcOptions::EXTENDED_ADDRESS) {
        return forward;
    }
    let reversed = HdlcOptions::from_bits_retain(u32::from_le_bytes([c, b, a, 0]));
    if reversed.contains(HdlcOptions::EXTENDED_ADDRESS) { reversed } else { forward }
}

/// Classes of procedures, read either way round as the HDLC field is:
/// balanced ABM, at one always, decides.  LinBPQ sends 0x00 0x21.
fn octets_to_classes([a, b]: [u8; 2]) -> Classes {
    let forward = Classes::from_bits_retain(u16::from_le_bytes([a, b]));
    let reversed = Classes::from_bits_retain(u16::from_be_bytes([a, b]));
    if !forward.contains(Classes::ABM) && reversed.contains(Classes::ABM) {
        reversed
    } else {
        forward
    }
}

/// A numeric field's value (figure 4.5's type B): its octets, most
/// significant first, however many there are up to four.  None where
/// there are none, which is the default, or more than fit.
fn number(pv: &[u8]) -> Option<u32> {
    (1..=4)
        .contains(&pv.len())
        .then(|| pv.iter().fold(0, |value, &octet| value << 8 | u32::from(octet)))
}

/// Error returned when XID info bytes cannot be parsed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// Info field too short for the FI/GI/GL header.
    #[error("XID info too short")]
    TooShort,
    /// Format identifier is not 0x82.
    #[error("bad XID format identifier: 0x{0:02X}")]
    BadFormatIdentifier(u8),
    /// Group identifier is not 0x80.
    #[error("bad XID group identifier: 0x{0:02X}")]
    BadGroupIdentifier(u8),
    /// Group length exceeds available data.
    #[error("XID group length exceeds data")]
    Truncated,
}

/// Parameters extracted from an XID frame's info field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct XidParams {
    /// Classes of Procedures (PI 0x02).
    pub(crate) classes: Classes,
    /// HDLC Optional Functions (PI 0x03).
    pub(crate) hdlc_options: HdlcOptions,
    /// Maximum I-field length this station can receive, in octets.
    pub(crate) i_field_length_rx: u16,
    /// Maximum window size this station can handle.
    pub(crate) window_size_rx: u8,
    /// Suggested acknowledgment timer (T1), in milliseconds.
    pub(crate) ack_timer_ms: u32,
    /// Maximum retries (N2).
    pub(crate) retries: u8,
    /// Whether this station supports data compression (PI 0x10/0x11).
    pub(crate) can_compress: bool,
}

impl<'a> ParserError<Input<'a>> for Error {
    type Inner = Self;

    /// Reached only when a byte of the header is wanted and none is
    /// left.
    fn from_input(_: &Input<'a>) -> Self {
        Self::TooShort
    }

    fn into_inner(self) -> Result<Self, Self> {
        Ok(self)
    }
}

/// One item of the group: its parameter identifier and its value, by
/// the length between them.  None where one does not fit.
fn item<'a>(input: &mut &'a [u8]) -> Result<(u8, &'a [u8]), EmptyError> {
    (binary::u8, binary::length_take(binary::u8)).parse_next(input)
}

fn offered_modulus(v22: bool) -> Modulus {
    if v22 { Modulus::Mod128 } else { Modulus::Mod8 }
}

fn reject_functions(mode: RejectMode) -> HdlcOptions {
    match mode {
        RejectMode::Rej => HdlcOptions::REJ,
        RejectMode::Srej => HdlcOptions::SREJ,
        RejectMode::SrejMultiframe => HdlcOptions::SREJ | HdlcOptions::SREJ_MULTIFRAME,
    }
}

impl XidParams {
    /// Build XID parameters from our negotiated params.
    pub(crate) fn from_params(params: &NegotiatedParams) -> Self {
        let modulus = match params.modulus() {
            Modulus::Mod8 => HdlcOptions::MOD8,
            Modulus::Mod128 => HdlcOptions::MOD128,
        };

        Self {
            classes: Classes::ABM | Classes::HALF_DUPLEX,
            hdlc_options: HdlcOptions::ALWAYS | reject_functions(params.reject_mode) | modulus,
            i_field_length_rx: params.max_info_len,
            window_size_rx: params.window_size.get(),
            ack_timer_ms: u32::try_from(params.ack_timeout.as_millis()).unwrap_or(u32::MAX),
            retries: params.max_retries,
            can_compress: params.compression != Compression::Off,
        }
    }

    /// What this station can do, rather than what a link is running.
    ///
    /// The answer to an XID command that arrives with no link: the
    /// peer is asking what we would agree to before it opens one, and
    /// the modulus is not settled until its SABM(E) says so.  `v22`
    /// is whether we would take a v2.2 link with this peer at all.
    pub(crate) fn capabilities(params: &NegotiatedParams, v22: bool) -> Self {
        Self::offer(&params.at(offered_modulus(v22)))
    }

    pub(crate) fn offer(params: &NegotiatedParams) -> Self {
        Self::from_params(&NegotiatedParams { reject_mode: RejectMode::SrejMultiframe, ..*params })
    }

    pub(crate) fn unsettled(params: &NegotiatedParams, v22: bool) -> Self {
        Self { can_compress: false, ..Self::from_params(&params.at(offered_modulus(v22))) }
    }

    /// Whether this station advertises modulo-128 capability.
    pub(crate) fn supports_mod128(&self) -> bool {
        self.hdlc_options.contains(HdlcOptions::MOD128)
    }

    pub(crate) fn reject_mode(&self) -> RejectMode {
        if self.hdlc_options.contains(HdlcOptions::SREJ_MULTIFRAME) {
            RejectMode::SrejMultiframe
        } else if self.hdlc_options.contains(HdlcOptions::SREJ) {
            RejectMode::Srej
        } else {
            RejectMode::Rej
        }
    }

    /// Whether this station supports data compression.
    pub(crate) fn supports_compress(&self) -> bool {
        self.can_compress
    }

    /// Parse XID parameters from the info field of an XID frame.
    pub(crate) fn parse(info: &[u8]) -> Result<Self, Error> {
        Self::parser(&mut Input::new(info))
    }

    /// The format and group identifiers, the group's length, then
    /// its items.
    fn parser(input: &mut Input<'_>) -> Result<Self, Error> {
        let (fi, gi, group_len) = (binary::u8, binary::u8, binary::be_u16).parse_next(input)?;
        if fi != FORMAT_IDENTIFIER {
            return Err(Error::BadFormatIdentifier(fi));
        }
        if gi != GROUP_IDENTIFIER {
            return Err(Error::BadGroupIdentifier(gi));
        }
        let group = token::take(usize::from(group_len))
            .parse_next(input)
            .map_err(|_: Error| Error::Truncated)?;
        Ok(Self::from_items(group))
    }

    /// A group's items while they fit: one that runs past the group
    /// ends the reading, and an unknown one is skipped.
    ///
    /// What an item does not name is 6.3.2's default for AX.25 2.2,
    /// which an XID says the station speaks: selective reject, modulo
    /// 128, and the window the named modulus has by default, 32 at 128
    /// and 4 at 8.  Before a connection there is nothing negotiated for
    /// an omitted field to keep (4.3.3.7), so the default set is it.
    fn from_items(mut group: &[u8]) -> Self {
        let mut params = Self {
            classes: Classes::ABM | Classes::HALF_DUPLEX,
            hdlc_options: HdlcOptions::ALWAYS | HdlcOptions::SREJ | HdlcOptions::MOD128,
            i_field_length_rx: DEFAULT_I_FIELD_LENGTH_RX,
            window_size_rx: DEFAULT_WINDOW_MOD128,
            ack_timer_ms: DEFAULT_ACK_TIMER_MS,
            retries: DEFAULT_RETRIES,
            can_compress: false,
        };
        let mut window = None;
        while let Ok((pi, pv)) = item(&mut group) {
            match (pi, pv) {
                (PI_WINDOW_SIZE_RX, &[named, ..]) => window = Some(named),
                _ => params.set(pi, pv),
            }
        }
        params.window_size_rx = window.unwrap_or_else(|| params.default_window());
        params
    }

    /// The window 4.3.3.7 gives the modulus this XID names.
    fn default_window(&self) -> u8 {
        if self.supports_mod128() { DEFAULT_WINDOW_MOD128 } else { DEFAULT_WINDOW_MOD8 }
    }

    /// One item's parameter, by its identifier and the shape of its
    /// value; the wrong shape, or an unknown identifier, says nothing.
    fn set(&mut self, pi: u8, pv: &[u8]) {
        match (pi, pv) {
            (PI_CLASSES, &[a, b, ..]) => self.classes = octets_to_classes([a, b]),
            (PI_HDLC_OPTIONS, &[a, b, c, ..]) => self.hdlc_options = octets_to_bits([a, b, c]),
            (PI_CAN_COMPRESS | PI_COMPRESS_OK, _) => self.can_compress = true,
            _ => self.set_number(pi, pv),
        }
    }

    /// One numeric item's parameter, by its identifier; a value of no
    /// octets, or more than four, says nothing.
    fn set_number(&mut self, pi: u8, pv: &[u8]) {
        let Some(value) = number(pv) else {
            return;
        };
        match pi {
            PI_I_FIELD_LENGTH_RX => {
                self.i_field_length_rx = u16::try_from(value / 8).unwrap_or(u16::MAX);
            }
            PI_ACK_TIMER => self.ack_timer_ms = value,
            PI_RETRIES => self.retries = u8::try_from(value).unwrap_or(u8::MAX),
            _ => {}
        }
    }

    /// The most the peer says it can receive, unless that is less than
    /// AX.25 v2.0's default: a limit below it is not credible.
    fn credible_receive_limit(&self) -> u16 {
        self.i_field_length_rx.max(LEAST_RECEIVE_LIMIT)
    }

    /// The receive limit this XID names, where it is one
    /// [`credible_receive_limit`](Self::credible_receive_limit) does
    /// not believe.
    pub(crate) fn ignored_receive_limit(&self) -> Option<u16> {
        (self.i_field_length_rx < LEAST_RECEIVE_LIMIT).then_some(self.i_field_length_rx)
    }

    /// Encode as an XID command: the bit fields in the figure's order,
    /// and compression, where offered, as PI 0x10.
    pub(crate) fn encode(&self) -> Vec<u8> {
        self.encode_in(Order::Figure, PI_CAN_COMPRESS)
    }

    /// Encode as an XID response: compression, where agreed, as PI
    /// 0x11, which is what LinBPQ reads in a response (L2Code.c).
    pub(crate) fn encode_answer(&self) -> Vec<u8> {
        self.encode_in(Order::Figure, PI_COMPRESS_OK)
    }

    /// The XID command that asks a peer what it can do, in `order`.
    /// Written LinBPQ's way it also offers modulo 8: without that or
    /// SREJ multiframe LinBPQ refuses it.
    pub(crate) fn command(params: &NegotiatedParams, v22: bool, order: Order) -> Vec<u8> {
        let mut ours = Self::capabilities(params, v22);
        ours.hdlc_options.insert(HdlcOptions::REJ);
        match order {
            Order::Figure => ours.encode(),
            Order::Reversed => Self { hdlc_options: ours.hdlc_options | HdlcOptions::MOD8, ..ours }
                .encode_in(order, PI_CAN_COMPRESS),
        }
    }

    /// Encode to XID info field bytes, the bit fields in `order`, and
    /// compression, where the station would compress, as `compression`.
    fn encode_in(&self, order: Order, compression: u8) -> Vec<u8> {
        let mut params_buf = Vec::new();

        // PI 0x02: Classes of Procedures.
        params_buf.extend_from_slice(&[PI_CLASSES, 2]);
        params_buf.extend_from_slice(&self.classes.bits().to_le_bytes());

        // PI 0x03: HDLC Optional Functions (3 bytes).
        params_buf.extend_from_slice(&[PI_HDLC_OPTIONS, 3]);
        params_buf.extend_from_slice(&bits_to_octets(self.hdlc_options.bits(), order));

        // PI 0x06: I Field Length Receive (in bits).
        params_buf.extend_from_slice(&[PI_I_FIELD_LENGTH_RX, 4]);
        let bits = u32::from(self.i_field_length_rx) * 8;
        params_buf.extend_from_slice(&bits.to_be_bytes());

        // PI 0x08: Window Size Receive.
        params_buf.extend_from_slice(&[PI_WINDOW_SIZE_RX, 1, self.window_size_rx]);

        // PI 0x09: Ack Timer (milliseconds).
        params_buf.extend_from_slice(&[PI_ACK_TIMER, 4]);
        params_buf.extend_from_slice(&self.ack_timer_ms.to_be_bytes());

        // PI 0x0A: Retries.
        params_buf.extend_from_slice(&[PI_RETRIES, 1, self.retries]);

        // PI 0x10 or 0x11: compression offered or accepted.
        if self.can_compress {
            params_buf.extend_from_slice(&[compression, 0x00]);
        }

        // Build complete info field.
        let group_len =
            u16::try_from(params_buf.len()).expect("an XID group fits its length field");
        let mut out = Vec::with_capacity(4 + params_buf.len());
        out.push(FORMAT_IDENTIFIER);
        out.push(GROUP_IDENTIFIER);
        out.extend_from_slice(&group_len.to_be_bytes());
        out.extend(params_buf);
        out
    }

    /// Negotiate parameters with the peer's XID.
    ///
    /// Sizes use the minimum (honor receiver limits).
    /// Capabilities use intersection (both must support).
    pub(crate) fn negotiate(&self, peer: &XidParams) -> NegotiatedParams {
        let both_mod128 = self.supports_mod128() && peer.supports_mod128();
        let modulus = if both_mod128 { Modulus::Mod128 } else { Modulus::Mod8 };

        let max_window = modulus.max_window();
        let raw_window = self.window_size_rx.min(peer.window_size_rx).min(max_window);
        // Clamp to 1 if both peers advertised 0 (defensive).
        let window_size = WindowSize::new(raw_window, modulus).unwrap_or(WindowSize::one(modulus));

        NegotiatedParams {
            window_size,
            max_info_len: self.i_field_length_rx.min(peer.credible_receive_limit()),
            ack_timeout: Duration::from_millis(u64::from(self.ack_timer_ms.max(peer.ack_timer_ms))),
            resp_delay: Duration::from_millis(500),
            idle_timeout: Some(Duration::from_secs(180)),
            max_retries: self.retries.max(peer.retries),
            retries_restart: RetriesRestart::default(),
            xid_max_retries: NegotiatedParams::DEFAULT_XID_MAX_RETRIES,
            reject_mode: self.reject_mode().min(peer.reject_mode()),
            compression: Compression::agreed(self.supports_compress() && peer.supports_compress()),
        }
    }
}

#[cfg(test)]
mod tests;

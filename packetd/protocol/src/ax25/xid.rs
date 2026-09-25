//! XID (Exchange Identification) parameter negotiation.
//!
//! After v2.2 connection setup (SABME → UA), both sides exchange XID
//! frames to negotiate operational parameters: modulus, window size,
//! I-field length, ack timer, retries, and HDLC optional functions.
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

use super::Modulus;
use super::state::{NegotiatedParams, RejectMode, WindowSize};
use crate::wire::Input;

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
    /// reset, and modulo 128 is bit 11 with bit 10 reset.  Everything
    /// else the figure marks as always zero, SREJ multiframe at bit 21
    /// included (ukza-7fy.24).  A peer's bits the figure has at zero
    /// are kept as they came.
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
        /// The four bits figure 4.5 has at one in every XID.
        const ALWAYS = Self::EXTENDED_ADDRESS.bits()
            | Self::TEST.bits()
            | Self::FCS16.bits()
            | Self::SYNC_TX.bits();
    }
}

/// A bit field's octets go out with the lowest-numbered bits first,
/// which is how figure 4.6's worked example reads and what Direwolf
/// does.  So a mod-128 link proposing implicit reject sends
/// 0x82 0xA8 0x02: extended address and reject in the first octet, the
/// 16-bit FCS, TEST and modulo 128 in the second, synchronous transmit
/// in the third.
fn bits_to_octets(value: u32) -> [u8; 3] {
    let [a, b, c, _] = value.to_le_bytes();
    [a, b, c]
}

/// The reverse, and tolerant of the other order.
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
    if reversed.contains(HdlcOptions::EXTENDED_ADDRESS) {
        reversed
    } else {
        forward
    }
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

impl XidParams {
    /// Build XID parameters from our negotiated params.
    pub(crate) fn from_params(params: &NegotiatedParams) -> Self {
        let reject = match params.reject_mode {
            RejectMode::Rej => HdlcOptions::REJ,
            RejectMode::Srej => HdlcOptions::SREJ,
        };
        let modulus = match params.modulus {
            Modulus::Mod8 => HdlcOptions::MOD8,
            Modulus::Mod128 => HdlcOptions::MOD128,
        };

        Self {
            classes: Classes::ABM | Classes::HALF_DUPLEX,
            hdlc_options: HdlcOptions::ALWAYS | reject | modulus,
            i_field_length_rx: params.max_info_len,
            window_size_rx: params.window_size.get(),
            ack_timer_ms: u32::try_from(params.ack_timeout.as_millis()).unwrap_or(u32::MAX),
            retries: params.max_retries,
            can_compress: params.compression,
        }
    }

    /// What this station can do, rather than what a link is running.
    ///
    /// The answer to an XID command that arrives with no link: the
    /// peer is asking what we would agree to before it opens one, and
    /// the modulus is not settled until its SABM(E) says so.  `v22`
    /// is whether we would take a v2.2 link with this peer at all.
    pub(crate) fn capabilities(params: &NegotiatedParams, v22: bool) -> Self {
        Self::from_params(&NegotiatedParams {
            modulus: if v22 { Modulus::Mod128 } else { Modulus::Mod8 },
            ..*params
        })
    }

    /// Whether this station advertises modulo-128 capability.
    pub(crate) fn supports_mod128(&self) -> bool {
        self.hdlc_options.contains(HdlcOptions::MOD128)
    }

    /// Whether this station advertises SREJ capability.
    pub(crate) fn supports_srej(&self) -> bool {
        self.hdlc_options.contains(HdlcOptions::SREJ)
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
    /// its items while they fit: one that runs past the group ends
    /// the reading, and an unknown one is skipped.
    fn parser(input: &mut Input<'_>) -> Result<Self, Error> {
        let (fi, gi, group_len) = (binary::u8, binary::u8, binary::be_u16).parse_next(input)?;
        if fi != FORMAT_IDENTIFIER {
            return Err(Error::BadFormatIdentifier(fi));
        }
        if gi != GROUP_IDENTIFIER {
            return Err(Error::BadGroupIdentifier(gi));
        }
        let mut group = token::take(usize::from(group_len))
            .parse_next(input)
            .map_err(|_: Error| Error::Truncated)?;
        let mut params = Self {
            classes: Classes::ABM | Classes::HALF_DUPLEX,
            hdlc_options: HdlcOptions::ALWAYS | HdlcOptions::REJ | HdlcOptions::MOD8,
            i_field_length_rx: 256,
            window_size_rx: 4,
            ack_timer_ms: 3000,
            retries: 10,
            can_compress: false,
        };
        while let Ok((pi, pv)) = item(&mut group) {
            params.set(pi, pv);
        }
        Ok(params)
    }

    /// One item's parameter, by its identifier and the shape of its
    /// value; the wrong shape, or an unknown identifier, says nothing.
    fn set(&mut self, pi: u8, pv: &[u8]) {
        match (pi, pv) {
            (PI_CLASSES, &[lo, hi, ..]) => {
                self.classes = Classes::from_bits_retain(u16::from_le_bytes([lo, hi]));
            }
            (PI_HDLC_OPTIONS, &[a, b, c, ..]) => self.hdlc_options = octets_to_bits([a, b, c]),
            (PI_I_FIELD_LENGTH_RX, &[a, b, c, d, ..]) => {
                let bits = u32::from_be_bytes([a, b, c, d]);
                self.i_field_length_rx = u16::try_from(bits / 8).unwrap_or(u16::MAX);
            }
            (PI_WINDOW_SIZE_RX, &[window, ..]) => self.window_size_rx = window,
            (PI_ACK_TIMER, &[a, b, c, d, ..]) => {
                self.ack_timer_ms = u32::from_be_bytes([a, b, c, d]);
            }
            (PI_RETRIES, &[retries, ..]) => self.retries = retries,
            (PI_CAN_COMPRESS | PI_COMPRESS_OK, _) => self.can_compress = true,
            _ => {}
        }
    }

    /// Encode to XID info field bytes.
    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut params_buf = Vec::new();

        // PI 0x02: Classes of Procedures.
        params_buf.extend_from_slice(&[PI_CLASSES, 2]);
        params_buf.extend_from_slice(&self.classes.bits().to_le_bytes());

        // PI 0x03: HDLC Optional Functions (3 bytes).
        params_buf.extend_from_slice(&[PI_HDLC_OPTIONS, 3]);
        params_buf.extend_from_slice(&bits_to_octets(self.hdlc_options.bits()));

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

        // PI 0x10: Compression capability.
        if self.can_compress {
            params_buf.extend_from_slice(&[PI_CAN_COMPRESS, 0x00]);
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
        let modulus = if both_mod128 {
            Modulus::Mod128
        } else {
            Modulus::Mod8
        };

        let both_srej = self.supports_srej() && peer.supports_srej();
        let reject_mode = if both_srej {
            RejectMode::Srej
        } else {
            RejectMode::Rej
        };

        let max_window = modulus.max_window();
        let raw_window = self.window_size_rx.min(peer.window_size_rx).min(max_window);
        // Clamp to 1 if both peers advertised 0 (defensive).
        let window_size = WindowSize::new(raw_window, modulus).unwrap_or_else(WindowSize::one);

        NegotiatedParams {
            modulus,
            window_size,
            max_info_len: self.i_field_length_rx.min(peer.i_field_length_rx),
            ack_timeout: Duration::from_millis(u64::from(self.ack_timer_ms.max(peer.ack_timer_ms))),
            resp_delay: Duration::from_millis(500),
            idle_timeout: Duration::from_secs(180),
            max_retries: self.retries.max(peer.retries),
            xid_max_retries: NegotiatedParams::DEFAULT_XID_MAX_RETRIES,
            reject_mode,
            compression: self.supports_compress() && peer.supports_compress(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v22_negotiated() -> NegotiatedParams {
        NegotiatedParams {
            modulus: Modulus::Mod128,
            window_size: WindowSize::new(7, Modulus::Mod128).unwrap(),
            max_info_len: 256,
            ack_timeout: Duration::from_millis(3000),
            resp_delay: Duration::from_millis(500),
            idle_timeout: Duration::from_secs(180),
            max_retries: 10,
            xid_max_retries: NegotiatedParams::DEFAULT_XID_MAX_RETRIES,
            reject_mode: RejectMode::Rej,
            compression: false,
        }
    }

    fn v22_params() -> XidParams {
        XidParams::from_params(&v22_negotiated())
    }

    #[test]
    fn roundtrip() {
        let original = v22_params();
        let encoded = original.encode();
        let parsed = XidParams::parse(&encoded).unwrap();
        assert_eq!(parsed, original);
    }

    #[test]
    fn parse_header_validation() {
        assert_eq!(XidParams::parse(&[]), Err(Error::TooShort));
        assert_eq!(
            XidParams::parse(&[0x00, 0x80, 0x00, 0x00]),
            Err(Error::BadFormatIdentifier(0x00))
        );
        assert_eq!(
            XidParams::parse(&[0x82, 0x00, 0x00, 0x00]),
            Err(Error::BadGroupIdentifier(0x00))
        );
    }

    #[test]
    fn parse_truncated() {
        // GL says 10 bytes but only 2 follow.
        assert_eq!(
            XidParams::parse(&[0x82, 0x80, 0x00, 0x0A, 0x00, 0x00]),
            Err(Error::Truncated)
        );
    }

    #[test]
    fn parse_unknown_parameters_skipped() {
        let mut data = vec![0x82, 0x80, 0x00, 0x00];
        // Unknown PI 0xFF with 2 bytes of value.
        data.extend_from_slice(&[0xFF, 0x02, 0xAA, 0xBB]);
        // Known PI 0x08 (window size).
        data.extend_from_slice(&[PI_WINDOW_SIZE_RX, 0x01, 0x05]);
        // Fix group length.
        let gl = (data.len() - 4) as u16;
        data[2..4].copy_from_slice(&gl.to_be_bytes());

        let parsed = XidParams::parse(&data).unwrap();
        assert_eq!(parsed.window_size_rx, 5);
    }

    #[test]
    fn an_item_that_runs_past_the_group_ends_the_reading_and_what_came_before_counts() {
        let mut data = vec![0x82, 0x80, 0x00, 0x00];
        data.extend_from_slice(&[PI_WINDOW_SIZE_RX, 0x01, 0x05]);
        // Retries claims five bytes; one follows.
        data.extend_from_slice(&[PI_RETRIES, 0x05, 0x09]);
        let gl = (data.len() - 4) as u16;
        data[2..4].copy_from_slice(&gl.to_be_bytes());
        let parsed = XidParams::parse(&data).unwrap();
        assert_eq!((parsed.window_size_rx, parsed.retries), (5, 10));
    }

    #[test]
    fn from_params_mod128() {
        let xid = v22_params();
        assert!(xid.supports_mod128());
        assert!(!xid.supports_srej());
        assert_eq!(xid.i_field_length_rx, 256);
        assert_eq!(xid.window_size_rx, 7);
        assert_eq!(xid.ack_timer_ms, 3000);
        assert_eq!(xid.retries, 10);
    }

    #[test]
    fn negotiate_uses_min_window() {
        let ours = XidParams {
            window_size_rx: 7,
            ..v22_params()
        };
        let theirs = XidParams {
            window_size_rx: 2,
            ..v22_params()
        };
        let result = ours.negotiate(&theirs);
        assert_eq!(result.window_size.get(), 2);
    }

    #[test]
    fn negotiate_uses_min_i_field() {
        let ours = XidParams {
            i_field_length_rx: 256,
            ..v22_params()
        };
        let theirs = XidParams {
            i_field_length_rx: 128,
            ..v22_params()
        };
        let result = ours.negotiate(&theirs);
        assert_eq!(result.max_info_len, 128);
    }

    #[test]
    fn negotiate_mod128_requires_both() {
        let mod128 = v22_params();
        let mut mod8_only = v22_params();
        mod8_only.hdlc_options.remove(HdlcOptions::MOD128);
        mod8_only.hdlc_options.insert(HdlcOptions::MOD8);

        let result = mod128.negotiate(&mod8_only);
        assert_eq!(result.modulus, Modulus::Mod8);
    }

    #[test]
    fn the_option_bits_are_the_figures_and_unknown_ones_are_kept_as_they_came() {
        assert_eq!(HdlcOptions::ALWAYS.bits(), 0x0002_A080);
        assert_eq!(Classes::all().bits(), 0x0021);
        let odd = XidParams::parse(&[0x82, 0x80, 0x00, 0x05, PI_HDLC_OPTIONS, 3, 0x86, 0xA8, 0x42])
            .unwrap();
        assert_eq!(odd.hdlc_options.bits(), 0x0042_A886);
        assert!(
            odd.hdlc_options
                .contains(HdlcOptions::ALWAYS | HdlcOptions::MOD128)
        );
        assert_eq!(odd.encode()[10..13], [0x86, 0xA8, 0x42]);
    }

    /// Every bit of the two fields figure 4.5 pins down, checked
    /// against the figure rather than against ourselves.  Getting these
    /// wrong is invisible between two ukza, which read the same table,
    /// and is what LinBPQ rejected with FRMR (ukza-7fy.22).
    #[test]
    fn the_negotiable_fields_are_the_bits_figure_4_5_names() {
        let mod128 = XidParams::from_params(&NegotiatedParams {
            modulus: Modulus::Mod128,
            reject_mode: RejectMode::Rej,
            ..v22_negotiated()
        });
        // Classes: bit 0 balanced ABM and bit 5 half duplex, nothing else.
        assert_eq!(mod128.classes.bits(), 0b0010_0001);
        // HDLC: bits 7, 13, 15, 17 always one, bit 1 implicit reject,
        // bit 11 modulo 128, and bit 10 modulo 8 reset.
        assert_eq!(mod128.hdlc_options.bits(), 0x02_A882);
        assert!(mod128.supports_mod128());
        assert!(!mod128.supports_srej());

        let mod8 = XidParams::from_params(&NegotiatedParams {
            modulus: Modulus::Mod8,
            reject_mode: RejectMode::Rej,
            ..v22_negotiated()
        });
        assert_eq!(mod8.hdlc_options.bits(), 0x02_A482, "modulo 8 is bit 10");
        assert!(!mod8.supports_mod128());

        let srej = XidParams::from_params(&NegotiatedParams {
            modulus: Modulus::Mod128,
            reject_mode: RejectMode::Srej,
            ..v22_negotiated()
        });
        assert_eq!(
            srej.hdlc_options.bits(),
            0x02_A884,
            "selective reject is bit 2"
        );
        assert!(srej.supports_srej());

        // Nothing figure 4.5 marks as always zero is ever set.
        let always_zero: u32 = !(0x02_A880 | (1 << 1) | (1 << 2) | (1 << 10)) & 0x00FF_FFFF;
        for params in [&mod128, &mod8, &srej] {
            assert_eq!(
                params.hdlc_options.bits() & always_zero,
                0,
                "a bit the figure has at zero: {:#08x}",
                params.hdlc_options.bits()
            );
        }
    }

    /// Figure 4.6's worked example, read as the figure reads it: the
    /// lowest-numbered bits are in the first octet.  Getting this
    /// backwards is a separate mistake from getting the bit numbers
    /// wrong, and this is the assertion that catches it (ukza-7fy.22).
    #[test]
    fn the_octets_go_out_lowest_bits_first() {
        let ours = XidParams::from_params(&NegotiatedParams {
            modulus: Modulus::Mod128,
            reject_mode: RejectMode::Rej,
            ..v22_negotiated()
        });
        let encoded = ours.encode();
        let at = encoded
            .windows(2)
            .position(|w| w == [PI_HDLC_OPTIONS, 3])
            .expect("the HDLC optional functions are in there");
        assert_eq!(
            &encoded[at + 2..at + 5],
            &[0x82, 0xA8, 0x02],
            "extended address and reject first, then FCS, TEST and modulo 128, then sync"
        );
        let classes_at = encoded
            .windows(2)
            .position(|w| w == [PI_CLASSES, 2])
            .expect("the classes are in there");
        assert_eq!(&encoded[classes_at + 2..classes_at + 4], &[0x21, 0x00]);

        // The figure's own example: SREJ/REJ and modulo 128.
        let figure =
            XidParams::parse(&[0x82, 0x80, 0x00, 0x05, PI_HDLC_OPTIONS, 3, 0x86, 0xA8, 0x02])
                .expect("figure 4.6's field");
        assert!(figure.supports_mod128());
        assert!(figure.supports_srej());

        // LinBPQ reverses the octets.  Read either way, since it sends
        // an XID before its SABM and nothing else makes sense of it.
        let linbpq =
            XidParams::parse(&[0x82, 0x80, 0x00, 0x05, PI_HDLC_OPTIONS, 3, 0x22, 0xA4, 0x80])
                .expect("what LinBPQ sends");
        assert!(!linbpq.supports_mod128(), "it offers modulo 8");
        assert_eq!(
            linbpq.hdlc_options & HdlcOptions::ALWAYS,
            HdlcOptions::ALWAYS,
            "and read the other way round it is well formed"
        );
    }

    #[test]
    fn negotiate_srej_requires_both() {
        let mut with_srej = v22_params();
        with_srej.hdlc_options.insert(HdlcOptions::SREJ);

        let without_srej = v22_params();
        assert_eq!(
            with_srej.negotiate(&without_srej).reject_mode,
            RejectMode::Rej
        );

        let mut both_srej = v22_params();
        both_srej.hdlc_options.insert(HdlcOptions::SREJ);
        assert_eq!(
            with_srej.negotiate(&both_srej).reject_mode,
            RejectMode::Srej
        );
    }

    #[test]
    fn negotiate_uses_max_timer() {
        let ours = XidParams {
            ack_timer_ms: 3000,
            ..v22_params()
        };
        let theirs = XidParams {
            ack_timer_ms: 5000,
            ..v22_params()
        };
        let result = ours.negotiate(&theirs);
        assert_eq!(result.ack_timeout, Duration::from_millis(5000));
    }

    #[test]
    fn roundtrip_with_compression() {
        let original = XidParams {
            can_compress: true,
            ..v22_params()
        };
        let encoded = original.encode();
        let parsed = XidParams::parse(&encoded).unwrap();
        assert!(parsed.can_compress);
        assert_eq!(parsed, original);
    }

    #[test]
    fn negotiate_compression_requires_both() {
        let with = XidParams {
            can_compress: true,
            ..v22_params()
        };
        let without = v22_params();
        assert!(!without.can_compress);

        // One side only — no compression.
        assert!(!with.negotiate(&without).compression);
        assert!(!without.negotiate(&with).compression);

        // Both sides — compression enabled.
        let both = XidParams {
            can_compress: true,
            ..v22_params()
        };
        assert!(with.negotiate(&both).compression);
    }

    #[test]
    fn parse_linbpq_compression_pi() {
        // Hand-craft XID with PI 0x10 (can_compress), length 0.
        let mut data = vec![0x82, 0x80, 0x00, 0x00];
        data.extend_from_slice(&[PI_CAN_COMPRESS, 0x00]);
        // Fix group length.
        let gl = (data.len() - 4) as u16;
        data[2..4].copy_from_slice(&gl.to_be_bytes());

        let parsed = XidParams::parse(&data).unwrap();
        assert!(parsed.can_compress);
    }

    mod properties {
        use proptest::prelude::*;

        use super::*;
        use crate::strategy;

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(strategy::CASES))]

            #[test]
            fn xid_parameters_parse_back(params in strategy::xid_params()) {
                prop_assert_eq!(XidParams::parse(&params.encode()), Ok(params));
            }

            #[test]
            fn any_info_parses_or_is_refused(
                bytes in prop::collection::vec(any::<u8>(), 0..96),
            ) {
                let _ = XidParams::parse(&bytes);
            }
        }
    }
}

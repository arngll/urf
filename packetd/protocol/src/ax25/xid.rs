// SPDX-License-Identifier: ISC

//! XID (Exchange Identification) parameter negotiation.
//!
//! Before a connection is made (6.3.2), the caller's XID command and
//! the peer's XID response negotiate operational parameters: modulus,
//! window size, I-field length, ack timer, retries, and HDLC optional
//! functions.  The SABM(E) that follows asks for what they settled.
//!
//! Reference: AX.25 v2.2 spec section 4.3.3.7, figure 4.5.

use std::num::NonZeroU16;
use std::time::Duration;

use super::recovery::Recovery;
use super::state::{Compression, NegotiatedParams, RejectMode, RetriesRestart, WindowSize};
pub(crate) use urf::ax25::codec::xid::{Classes, HdlcOptions, Order, XidParams};
use urf::ax25::{N2, T1};
use urf_protocol::ax25::Modulus;

/// AX.25 v2.0's I field, 256 octets: the least receive limit a peer
/// is believed to have.
pub const LEAST_RECEIVE_LIMIT: NonZeroU16 = NonZeroU16::new(256).unwrap();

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

/// The most the peer says it can receive, unless that is less than
/// AX.25 v2.0's default: a limit below it is not credible.
fn credible_receive_limit(peer: &XidParams) -> NonZeroU16 {
    NonZeroU16::new(peer.i_field_length_rx)
        .map_or(LEAST_RECEIVE_LIMIT, |named| named.max(LEAST_RECEIVE_LIMIT))
}

pub(crate) trait Negotiation: Sized {
    /// Build XID parameters from our negotiated params.
    fn from_params(params: &NegotiatedParams) -> Self;

    /// What this station can do, rather than what a link is running.
    ///
    /// The answer to an XID command that arrives with no link: the
    /// peer is asking what we would agree to before it opens one, and
    /// the modulus is not settled until its SABM(E) says so.  `v22`
    /// is whether we would take a v2.2 link with this peer at all.
    fn capabilities(params: &NegotiatedParams, v22: bool) -> Self;

    fn offer(params: &NegotiatedParams) -> Self;

    fn unsettled(params: &NegotiatedParams, v22: bool) -> Self;

    fn reject_mode(&self) -> RejectMode;

    /// The receive limit this XID names, where it is one
    /// [`credible_receive_limit`] does not believe.
    fn ignored_receive_limit(&self) -> Option<u16>;

    /// The XID command that asks a peer what it can do, in `order`.
    /// Written LinBPQ's way it also offers modulo 8: without that or
    /// SREJ multiframe LinBPQ refuses it.
    fn command(params: &NegotiatedParams, v22: bool, order: Order) -> Vec<u8>;

    /// Negotiate parameters with the peer's XID.
    ///
    /// Sizes use the minimum (honor receiver limits).
    /// Capabilities use intersection (both must support).
    fn negotiate(&self, peer: &XidParams) -> NegotiatedParams;
}

impl Negotiation for XidParams {
    fn from_params(params: &NegotiatedParams) -> Self {
        let modulus = match params.modulus() {
            Modulus::Mod8 => HdlcOptions::MOD8,
            Modulus::Mod128 => HdlcOptions::MOD128,
        };

        Self {
            classes: Classes::ABM | Classes::HALF_DUPLEX,
            hdlc_options: HdlcOptions::ALWAYS
                | reject_functions(params.recovery.reject_mode())
                | modulus,
            i_field_length_rx: params.max_info_len.get(),
            window_size_rx: params.recovery.window_size().get(),
            ack_timer_ms: u32::try_from(params.ack_timeout.as_millis()).unwrap_or(u32::MAX),
            retries: params.max_retries,
            can_compress: params.compression != Compression::Off,
        }
    }

    fn capabilities(params: &NegotiatedParams, v22: bool) -> Self {
        Self::offer(&params.at(offered_modulus(v22)))
    }

    fn offer(params: &NegotiatedParams) -> Self {
        let recovery = Recovery::new(RejectMode::SrejMultiframe, params.recovery.window_size());
        Self::from_params(&NegotiatedParams { recovery, ..*params })
    }

    fn unsettled(params: &NegotiatedParams, v22: bool) -> Self {
        Self { can_compress: false, ..Self::from_params(&params.at(offered_modulus(v22))) }
    }

    fn reject_mode(&self) -> RejectMode {
        if self.hdlc_options.contains(HdlcOptions::SREJ_MULTIFRAME) {
            RejectMode::SrejMultiframe
        } else if self.hdlc_options.contains(HdlcOptions::SREJ) {
            RejectMode::Srej
        } else {
            RejectMode::Rej
        }
    }

    fn ignored_receive_limit(&self) -> Option<u16> {
        (self.i_field_length_rx < LEAST_RECEIVE_LIMIT.get()).then_some(self.i_field_length_rx)
    }

    fn command(params: &NegotiatedParams, v22: bool, order: Order) -> Vec<u8> {
        let mut ours = Self::capabilities(params, v22);
        ours.hdlc_options.insert(HdlcOptions::REJ);
        match order {
            Order::Figure => ours.encode(),
            Order::Reversed => {
                ours.hdlc_options.insert(HdlcOptions::MOD8);
                ours.window_size_rx = Self::capabilities(params, false).window_size_rx;
                ours.encode_command(order)
            }
        }
    }

    fn negotiate(&self, peer: &XidParams) -> NegotiatedParams {
        let both_mod128 = self.supports_mod128() && peer.supports_mod128();
        let modulus = if both_mod128 { Modulus::Mod128 } else { Modulus::Mod8 };

        let max_window = modulus.max_window();
        let raw_window = self.window_size_rx.min(peer.window_size_rx).min(max_window);
        // Clamp to 1 if both peers advertised 0 (defensive).
        let window_size = WindowSize::new(raw_window, modulus).unwrap_or(WindowSize::one(modulus));

        let peer_takes = credible_receive_limit(peer);
        let max_info_len =
            NonZeroU16::new(self.i_field_length_rx).map_or(peer_takes, |ours| ours.min(peer_takes));

        let our_t1 = Duration::from_millis(u64::from(self.ack_timer_ms));
        let peer_t1 = Duration::from_millis(u64::from(peer.ack_timer_ms));

        NegotiatedParams {
            recovery: Recovery::new(self.reject_mode().min(peer.reject_mode()), window_size),
            max_info_len,
            ack_timeout: our_t1.max(peer_t1.min(T1::MOST)),
            resp_delay: Duration::from_millis(500),
            idle_timeout: Some(Duration::from_secs(180)),
            max_retries: self.retries.max(peer.retries.min(N2::MOST)),
            retries_restart: RetriesRestart::default(),
            missing_frame_limit: None,
            xid_max_retries: NegotiatedParams::DEFAULT_XID_MAX_RETRIES,
            compression: Compression::agreed(self.supports_compress() && peer.supports_compress()),
        }
    }
}

#[cfg(test)]
mod tests;

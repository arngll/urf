//! AX.25 data-link state machine.
//!
//! Each protocol state is a distinct Rust type; transition methods consume
//! the current state and produce the next, making invalid transitions a
//! compile-time error.
//!
//! Design: [architecture](../../../docs/design/ax25-netrom-architecture.md)

use std::collections::VecDeque;
use std::fmt;
use std::ops::Deref;
use std::time::Duration;

use smallvec::{SmallVec, smallvec};

use super::{Frame, Seq, UnnumberedKind};
use crate::station;

// ---------------------------------------------------------------------------
// Modulus
// ---------------------------------------------------------------------------

/// The operational modulus of an AX.25 link.
///
/// Determines sequence number range and control field encoding:
/// - `Mod8`: 3-bit sequence numbers (0–7), single-byte control field (v2.0).
/// - `Mod128`: 7-bit sequence numbers (0–127), two-byte control field (v2.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Modulus {
    /// Modulo-8 operation (AX.25 v2.0).
    Mod8,
    /// Modulo-128 operation (AX.25 v2.2).
    Mod128,
}

impl Modulus {
    /// The numeric modulus value: 8 or 128.
    pub fn value(self) -> u8 {
        match self {
            Self::Mod8 => 8,
            Self::Mod128 => 128,
        }
    }

    /// Maximum window size for this modulus: 7 or 127.
    pub fn max_window(self) -> u8 {
        match self {
            Self::Mod8 => 7,
            Self::Mod128 => 127,
        }
    }
}

// ---------------------------------------------------------------------------
// RejectMode
// ---------------------------------------------------------------------------

/// How a link handles out-of-sequence I-frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RejectMode {
    /// Implicit reject: REJ on sequence error (v2.0 default).
    Rej,
    /// Selective reject: SREJ for specific missing frames (v2.2 option).
    Srej,
}

// ---------------------------------------------------------------------------
// TimerId
// ---------------------------------------------------------------------------

/// The three AX.25 data-link timers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TimerId {
    /// T1: outstanding I-frame or P-bit acknowledgment.
    T1,
    /// T2: response delay (delayed acknowledgment).
    T2,
    /// T3: idle link supervision.
    T3,
}

// ---------------------------------------------------------------------------
// ErrorCode
// ---------------------------------------------------------------------------

/// AX.25 data-link error codes (spec section 6.4).
///
/// Single-letter codes are standard AX.25 nomenclature.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorCode {
    /// F=1 received but P=1 not outstanding.
    A,
    /// Unexpected DM with F=1 in connected states.
    B,
    /// Unexpected UA in connected states.
    C,
    /// UA received without outstanding P=1.
    D,
    /// DM received in connected states.
    E,
    /// SABM(E) received in connected states (data link reset).
    F,
    /// Connection timed out.
    G,
    /// Disconnect timed out.
    H,
    /// N2 retries exceeded, no response to enquiry.
    I,
    /// N(R) sequence error.
    J,
    /// FRMR received.
    K,
}

impl std::error::Error for ErrorCode {}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::A => f.write_str("A: F=1 received but P=1 not outstanding"),
            Self::B => f.write_str("B: unexpected DM with F=1"),
            Self::C => f.write_str("C: unexpected UA"),
            Self::D => f.write_str("D: UA without outstanding P=1"),
            Self::E => f.write_str("E: DM in connected state"),
            Self::F => f.write_str("F: data link reset (SABM(E) while connected)"),
            Self::G => f.write_str("G: connection timed out"),
            Self::H => f.write_str("H: disconnect timed out"),
            Self::I => f.write_str("I: N2 retries exceeded"),
            Self::J => f.write_str("J: N(R) sequence error"),
            Self::K => f.write_str("K: FRMR received"),
        }
    }
}

// ---------------------------------------------------------------------------
// TimerControl
// ---------------------------------------------------------------------------

/// Timer commands emitted by state machine transitions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimerControl {
    /// Start a timer with the given duration.
    Start(TimerId, Duration),
    /// Stop a running timer.
    Stop(TimerId),
    /// Stop and restart a timer with a new duration.
    Restart(TimerId, Duration),
}

// ---------------------------------------------------------------------------
// Indication
// ---------------------------------------------------------------------------

/// Events delivered to the upper layer by the data-link state machine.
///
/// These correspond to the DL-* service primitives in the AX.25 spec.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Indication {
    /// DL-CONNECT Indication: incoming connection from peer.
    Connect { remote: station::Id },
    /// DL-CONNECT Confirm: outgoing connection request succeeded.
    ConnectConfirm,
    /// DL-DISCONNECT Indication: peer initiated disconnect.
    Disconnect { remote: station::Id },
    /// DL-DISCONNECT Confirm: our disconnect request completed.
    DisconnectConfirm,
    /// DL-DATA Indication: received I-frame payload.
    Data { data: Vec<u8> },
    /// DL-UNIT-DATA Indication: received UI frame payload.
    UnitData { data: Vec<u8> },
    /// DL-ERROR Indication: protocol error occurred.
    Error { code: ErrorCode },
}

// ---------------------------------------------------------------------------
// Output
// ---------------------------------------------------------------------------

/// Actions emitted by state machine transitions.
///
/// The port thread executes these: transmit frames, manage timers,
/// deliver indications to the upper layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Output {
    /// Transmit a frame on the radio port.
    Transmit(Frame),
    /// Start, stop, or restart a timer.
    Timer(TimerControl),
    /// Indication to the upper layer.
    Indication(Indication),
}

// ---------------------------------------------------------------------------
// NegotiatedParams
// ---------------------------------------------------------------------------

/// Parameters governing a data-link connection.
///
/// Begin at v2.0 defaults; updated by XID negotiation in v2.2 mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NegotiatedParams {
    /// Sequence number modulus (8 or 128).
    pub(crate) modulus: Modulus,
    /// k: maximum outstanding I-frames (window size).
    pub(crate) window_size: u8,
    /// N1: maximum I-field length in octets.
    pub(crate) max_info_len: u16,
    /// T1: outstanding frame acknowledgment timeout.
    pub(crate) ack_timeout: Duration,
    /// T2: response delay (delayed acknowledgment) timeout.
    pub(crate) resp_delay: Duration,
    /// T3: idle link supervision timeout.
    pub(crate) idle_timeout: Duration,
    /// N2: maximum retry count.
    pub(crate) max_retries: u8,
    /// Reject recovery mode.
    pub(crate) reject_mode: RejectMode,
}

#[allow(dead_code)] // Callers arrive in Tasks 15-21 (state transitions).
impl NegotiatedParams {
    /// Default parameters for AX.25 v2.0 operation.
    pub(crate) fn v2_0_defaults() -> Self {
        Self {
            modulus: Modulus::Mod8,
            window_size: 4,
            max_info_len: 256,
            ack_timeout: Duration::from_millis(3000),
            resp_delay: Duration::from_millis(500),
            idle_timeout: Duration::from_secs(180),
            max_retries: 10,
            reject_mode: RejectMode::Rej,
        }
    }
}

// ---------------------------------------------------------------------------
// PendingIframe
// ---------------------------------------------------------------------------

/// An I-frame transmitted but not yet acknowledged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingIframe {
    /// The N(S) this frame was sent with.
    pub(crate) ns: Seq,
    /// The I-field payload.
    pub(crate) data: Vec<u8>,
}

// ---------------------------------------------------------------------------
// State types
// ---------------------------------------------------------------------------

/// State 0: no connection exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Disconnected;

/// States 1/5: SABM or SABME sent, awaiting UA or DM.
///
/// State 1 = Mod8 (SABM sent), state 5 = Mod128 (SABME sent).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwaitingConnection {
    /// Modulus attempted: Mod128 for SABME, Mod8 for SABM fallback.
    pub(crate) modulus: Modulus,
    /// Connection attempts so far.
    pub(crate) retry_count: u8,
}

/// State 2: DISC sent, awaiting UA or DM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwaitingRelease {
    /// Disconnect attempts so far.
    pub(crate) retry_count: u8,
}

/// State 3: active data transfer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Connected {
    /// V(S): send state variable — next N(S) to assign.
    pub(crate) vs: Seq,
    /// V(R): receive state variable — next expected N(S).
    pub(crate) vr: Seq,
    /// V(A): acknowledge state variable — last acknowledged N(S).
    pub(crate) va: Seq,
    /// Operational modulus.
    pub(crate) modulus: Modulus,
    /// Reject recovery mode.
    pub(crate) reject_mode: RejectMode,
    /// Peer's receiver is busy (received RNR).
    pub(crate) peer_busy: bool,
    /// Our receiver is busy (layer 3 flow control).
    pub(crate) own_busy: bool,
    /// An acknowledgment is pending (T2 running).
    pub(crate) ack_pending: bool,
    /// REJ has been sent, awaiting retransmission.
    pub(crate) reject_exception: bool,
    /// Retransmission attempt count.
    pub(crate) retry_count: u8,
    /// Outbound I-frames queued for transmission.
    pub(crate) iframe_queue: VecDeque<Vec<u8>>,
    /// Transmitted I-frames awaiting acknowledgment.
    pub(crate) pending_iframes: VecDeque<PendingIframe>,
}

#[allow(dead_code)] // Callers arrive in Tasks 15-21 (state transitions).
impl Connected {
    /// Initial Connected state: all sequences zero, all flags clear.
    pub(crate) fn initial(modulus: Modulus, reject_mode: RejectMode) -> Self {
        Self {
            vs: Seq(0),
            vr: Seq(0),
            va: Seq(0),
            modulus,
            reject_mode,
            peer_busy: false,
            own_busy: false,
            ack_pending: false,
            reject_exception: false,
            retry_count: 0,
            iframe_queue: VecDeque::new(),
            pending_iframes: VecDeque::new(),
        }
    }

    /// Whether SREJ mode is enabled for this link.
    pub(crate) fn srej_enabled(&self) -> bool {
        self.reject_mode == RejectMode::Srej
    }
}

/// State 4: timer recovery — retransmission after T1 expiry.
///
/// Wraps `Connected` because they share nearly identical data.
/// Shared logic delegates to `Connected` via `Deref`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimerRecovery {
    /// The underlying connected state.
    pub(crate) inner: Connected,
}

impl Deref for TimerRecovery {
    type Target = Connected;

    fn deref(&self) -> &Connected {
        &self.inner
    }
}

// ---------------------------------------------------------------------------
// LinkContext
// ---------------------------------------------------------------------------

/// Per-link context threaded through transition methods.
///
/// Carries identity and negotiated parameters, separate from protocol
/// state so that transitions remain pure data transformations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkContext {
    /// Our station identity on this link.
    pub(crate) local_id: station::Id,
    /// The peer's station identity.
    pub(crate) remote_id: station::Id,
    /// Current negotiated parameters.
    pub(crate) params: NegotiatedParams,
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Build a command U-frame with P=1 addressed via a `LinkContext`.
///
/// All state machine commands set P=1 (requesting a response with F=1).
fn command_u(ctx: &LinkContext, kind: UnnumberedKind) -> Frame {
    Frame::command_u(ctx.remote_id, ctx.local_id, kind, true)
}

#[allow(dead_code)] // Used by AwaitingConnection transitions.
/// Build a response U-frame (F=0) addressed via a `LinkContext`.
fn response_u(ctx: &LinkContext, kind: UnnumberedKind) -> Frame {
    Frame::response_u(ctx.remote_id, ctx.local_id, kind)
}

/// Build a response U-frame with F bit copied from incoming frame.
fn response_u_echoing(ctx: &LinkContext, kind: UnnumberedKind, frame: &Frame) -> Frame {
    Frame::response_u_final(ctx.remote_id, ctx.local_id, kind, frame.poll_final())
}

// ---------------------------------------------------------------------------
// Disconnected transitions (spec Appendix C4, state 0)
// ---------------------------------------------------------------------------

impl Disconnected {
    /// Upper layer requests connection.  Send SABME P=1, start T1.
    pub fn on_connect_request(
        self,
        ctx: &mut LinkContext,
    ) -> (AwaitingConnection, SmallVec<[Output; 4]>) {
        let sabme = command_u(ctx, UnnumberedKind::Sabme);
        let outputs = smallvec![
            Output::Transmit(sabme),
            Output::Timer(TimerControl::Start(TimerId::T1, ctx.params.ack_timeout)),
        ];
        let next = AwaitingConnection {
            modulus: Modulus::Mod128,
            retry_count: 0,
        };
        (next, outputs)
    }

    /// Peer sends SABM — accept v2.0 connection.
    pub fn on_sabm(
        self,
        ctx: &mut LinkContext,
        frame: &Frame,
    ) -> (Connected, SmallVec<[Output; 4]>) {
        accept_connection(ctx, frame, Modulus::Mod8, RejectMode::Rej)
    }

    /// Peer sends SABME — accept v2.2 connection.
    pub fn on_sabme(
        self,
        ctx: &mut LinkContext,
        frame: &Frame,
    ) -> (Connected, SmallVec<[Output; 4]>) {
        accept_connection(ctx, frame, Modulus::Mod128, RejectMode::Rej)
    }

    /// Peer sends DISC while disconnected — respond with DM.
    pub fn on_disc(
        self,
        ctx: &LinkContext,
        frame: &Frame,
    ) -> (Disconnected, SmallVec<[Output; 4]>) {
        let dm = response_u_echoing(ctx, UnnumberedKind::Dm, frame);
        (Disconnected, smallvec![Output::Transmit(dm)])
    }

    /// Peer sends UI while disconnected — deliver payload.
    pub fn on_ui(self, ctx: &LinkContext, frame: &Frame) -> (Disconnected, SmallVec<[Output; 4]>) {
        let mut outputs: SmallVec<[Output; 4]> =
            smallvec![Output::Indication(Indication::UnitData {
                data: frame.info.clone(),
            })];
        if frame.poll_final() {
            outputs.push(Output::Transmit(Frame::response_u_final(
                ctx.remote_id,
                ctx.local_id,
                UnnumberedKind::Dm,
                true,
            )));
        }
        (Disconnected, outputs)
    }
}

/// Accept an incoming connection (shared by on_sabm and on_sabme).
fn accept_connection(
    ctx: &mut LinkContext,
    frame: &Frame,
    modulus: Modulus,
    reject_mode: RejectMode,
) -> (Connected, SmallVec<[Output; 4]>) {
    ctx.params.modulus = modulus;
    ctx.params.reject_mode = reject_mode;
    let ua = response_u_echoing(ctx, UnnumberedKind::Ua, frame);
    let connected = Connected::initial(modulus, reject_mode);
    let outputs = smallvec![
        Output::Transmit(ua),
        Output::Timer(TimerControl::Start(TimerId::T3, ctx.params.idle_timeout)),
        Output::Indication(Indication::Connect {
            remote: ctx.remote_id,
        }),
    ];
    (connected, outputs)
}

// ---------------------------------------------------------------------------
// AwaitingConnection transitions (spec Appendix C4, states 1/5)
// ---------------------------------------------------------------------------

impl AwaitingConnection {
    /// UA received — connection established.
    pub fn on_ua(
        self,
        ctx: &mut LinkContext,
        _frame: &Frame,
    ) -> (Connected, SmallVec<[Output; 4]>) {
        let reject_mode = match self.modulus {
            Modulus::Mod128 => ctx.params.reject_mode,
            Modulus::Mod8 => RejectMode::Rej,
        };
        ctx.params.modulus = self.modulus;
        let connected = Connected::initial(self.modulus, reject_mode);
        let outputs = smallvec![
            Output::Timer(TimerControl::Stop(TimerId::T1)),
            Output::Indication(Indication::ConnectConfirm),
        ];
        (connected, outputs)
    }

    /// DM received — v2.0 fallback (if Mod128) or give up (if Mod8).
    pub fn on_dm(self, ctx: &mut LinkContext, _frame: &Frame) -> AwaitingConnectionDmResult {
        match self.modulus {
            Modulus::Mod128 => {
                // Peer rejected SABME — fall back to SABM (v2.0).
                let sabm = command_u(ctx, UnnumberedKind::Sabm);
                let outputs = smallvec![
                    Output::Transmit(sabm),
                    Output::Timer(TimerControl::Restart(TimerId::T1, ctx.params.ack_timeout)),
                ];
                let next = AwaitingConnection {
                    modulus: Modulus::Mod8,
                    retry_count: 0,
                };
                AwaitingConnectionDmResult::Fallback(next, outputs)
            }
            Modulus::Mod8 => {
                // Peer rejected SABM too — give up.
                let outputs =
                    smallvec![Output::Indication(Indication::Error { code: ErrorCode::G })];
                AwaitingConnectionDmResult::Disconnected(Disconnected, outputs)
            }
        }
    }

    /// T1 expired — retry or give up.
    pub fn on_t1_expired(self, ctx: &LinkContext) -> AwaitingConnectionT1Result {
        if self.retry_count >= ctx.params.max_retries {
            let outputs = smallvec![Output::Indication(Indication::Error { code: ErrorCode::G })];
            return AwaitingConnectionT1Result::GiveUp(Disconnected, outputs);
        }
        let kind = match self.modulus {
            Modulus::Mod128 => UnnumberedKind::Sabme,
            Modulus::Mod8 => UnnumberedKind::Sabm,
        };
        let frame = command_u(ctx, kind);
        let outputs = smallvec![
            Output::Transmit(frame),
            Output::Timer(TimerControl::Start(TimerId::T1, ctx.params.ack_timeout)),
        ];
        let next = AwaitingConnection {
            modulus: self.modulus,
            retry_count: self.retry_count + 1,
        };
        AwaitingConnectionT1Result::Retry(next, outputs)
    }
}

/// Result of receiving DM in AwaitingConnection: either fallback or disconnect.
pub enum AwaitingConnectionDmResult {
    /// Fall back to v2.0: send SABM, stay in AwaitingConnection(Mod8).
    Fallback(AwaitingConnection, SmallVec<[Output; 4]>),
    /// Give up: peer rejected both SABME and SABM.
    Disconnected(Disconnected, SmallVec<[Output; 4]>),
}

/// Result of T1 expiry in AwaitingConnection: retry or give up.
pub enum AwaitingConnectionT1Result {
    /// Retry: resend SABME/SABM, stay in AwaitingConnection.
    Retry(AwaitingConnection, SmallVec<[Output; 4]>),
    /// Give up: N2 retries exceeded.
    GiveUp(Disconnected, SmallVec<[Output; 4]>),
}

// ---------------------------------------------------------------------------
// AwaitingRelease transitions (spec Appendix C4, state 2)
// ---------------------------------------------------------------------------

impl AwaitingRelease {
    /// UA received — disconnect confirmed.
    pub fn on_ua(
        self,
        _ctx: &LinkContext,
        _frame: &Frame,
    ) -> (Disconnected, SmallVec<[Output; 4]>) {
        (
            Disconnected,
            smallvec![
                Output::Timer(TimerControl::Stop(TimerId::T1)),
                Output::Indication(Indication::DisconnectConfirm),
            ],
        )
    }

    /// DM received — peer already disconnected, same effect as UA.
    pub fn on_dm(
        self,
        _ctx: &LinkContext,
        _frame: &Frame,
    ) -> (Disconnected, SmallVec<[Output; 4]>) {
        (
            Disconnected,
            smallvec![
                Output::Timer(TimerControl::Stop(TimerId::T1)),
                Output::Indication(Indication::DisconnectConfirm),
            ],
        )
    }

    /// T1 expired — retry DISC or give up.
    pub fn on_t1_expired(self, ctx: &LinkContext) -> AwaitingReleaseT1Result {
        if self.retry_count >= ctx.params.max_retries {
            let outputs = smallvec![Output::Indication(Indication::Error { code: ErrorCode::H })];
            return AwaitingReleaseT1Result::GiveUp(Disconnected, outputs);
        }
        let disc = command_u(ctx, UnnumberedKind::Disc);
        let outputs = smallvec![
            Output::Transmit(disc),
            Output::Timer(TimerControl::Start(TimerId::T1, ctx.params.ack_timeout)),
        ];
        let next = AwaitingRelease {
            retry_count: self.retry_count + 1,
        };
        AwaitingReleaseT1Result::Retry(next, outputs)
    }
}

/// Result of T1 expiry in AwaitingRelease: retry or give up.
pub enum AwaitingReleaseT1Result {
    /// Retry: resend DISC, stay in AwaitingRelease.
    Retry(AwaitingRelease, SmallVec<[Output; 4]>),
    /// Give up: N2 retries exceeded.
    GiveUp(Disconnected, SmallVec<[Output; 4]>),
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::super::{ControlField, UnnumberedKind};
    use super::*;
    use crate::station::WireId;

    // --- Modulus ---

    #[test]
    fn modulus_mod8_value_is_8() {
        assert_eq!(Modulus::Mod8.value(), 8);
    }

    #[test]
    fn modulus_mod128_value_is_128() {
        assert_eq!(Modulus::Mod128.value(), 128);
    }

    #[test]
    fn modulus_mod8_max_window_is_7() {
        assert_eq!(Modulus::Mod8.max_window(), 7);
    }

    #[test]
    fn modulus_mod128_max_window_is_127() {
        assert_eq!(Modulus::Mod128.max_window(), 127);
    }

    // --- NegotiatedParams v2.0 defaults ---

    #[test]
    fn v2_0_defaults_modulus_is_mod8() {
        assert_eq!(NegotiatedParams::v2_0_defaults().modulus, Modulus::Mod8);
    }

    #[test]
    fn v2_0_defaults_window_size_is_4() {
        assert_eq!(NegotiatedParams::v2_0_defaults().window_size, 4);
    }

    #[test]
    fn v2_0_defaults_max_info_len_is_256() {
        assert_eq!(NegotiatedParams::v2_0_defaults().max_info_len, 256);
    }

    #[test]
    fn v2_0_defaults_reject_mode_is_rej() {
        assert_eq!(
            NegotiatedParams::v2_0_defaults().reject_mode,
            RejectMode::Rej
        );
    }

    #[test]
    fn v2_0_defaults_max_retries_is_10() {
        assert_eq!(NegotiatedParams::v2_0_defaults().max_retries, 10);
    }

    // --- Connected initial state ---

    #[test]
    fn connected_initial_sequences_are_zero() {
        let conn = Connected::initial(Modulus::Mod8, RejectMode::Rej);
        assert_eq!(conn.vs.value(), 0);
        assert_eq!(conn.vr.value(), 0);
        assert_eq!(conn.va.value(), 0);
        assert_eq!(conn.modulus, Modulus::Mod8);
        assert_eq!(conn.reject_mode, RejectMode::Rej);
    }

    #[test]
    fn connected_initial_flags_are_clear() {
        let conn = Connected::initial(Modulus::Mod8, RejectMode::Rej);
        assert!(!conn.peer_busy);
        assert!(!conn.own_busy);
        assert!(!conn.ack_pending);
        assert!(!conn.reject_exception);
        assert!(!conn.srej_enabled());
        assert_eq!(conn.retry_count, 0);
    }

    #[test]
    fn connected_initial_queues_are_empty() {
        let conn = Connected::initial(Modulus::Mod8, RejectMode::Rej);
        assert!(conn.iframe_queue.is_empty());
        assert!(conn.pending_iframes.is_empty());
    }

    #[test]
    fn connected_initial_mod128_srej() {
        let conn = Connected::initial(Modulus::Mod128, RejectMode::Srej);
        assert_eq!(conn.modulus, Modulus::Mod128);
        assert_eq!(conn.reject_mode, RejectMode::Srej);
        assert!(conn.srej_enabled());
    }

    // --- TimerRecovery ---

    #[test]
    fn timer_recovery_derefs_to_connected() {
        let conn = Connected::initial(Modulus::Mod8, RejectMode::Rej);
        let tr = TimerRecovery { inner: conn };
        assert_eq!(tr.modulus, Modulus::Mod8);
    }

    // --- ErrorCode ---

    #[test]
    fn error_code_display_includes_letter() {
        assert!(ErrorCode::A.to_string().starts_with("A:"));
        assert!(ErrorCode::G.to_string().starts_with("G:"));
        assert!(ErrorCode::K.to_string().starts_with("K:"));
    }

    // --- Disconnected transitions ---

    fn test_ctx() -> LinkContext {
        LinkContext {
            local_id: station::Id::try_from("NJ7P").unwrap(),
            remote_id: station::Id::try_from("N7LEM").unwrap(),
            params: NegotiatedParams::v2_0_defaults(),
        }
    }

    /// Build a command U-frame from peer (NJ7P←N7LEM) for testing.
    fn inbound_u_frame(kind: UnnumberedKind, poll: bool) -> Frame {
        Frame {
            dst: WireId::new(station::Id::try_from("NJ7P").unwrap(), true),
            src: WireId::new(station::Id::try_from("N7LEM").unwrap(), false),
            digipeaters: vec![],
            control: ControlField::U {
                kind,
                poll_final: poll,
            },
            pid: None,
            info: Vec::new(),
        }
    }

    fn ui_frame(poll: bool, data: &[u8]) -> Frame {
        Frame {
            dst: WireId::new(station::Id::try_from("NJ7P").unwrap(), true),
            src: WireId::new(station::Id::try_from("N7LEM").unwrap(), false),
            digipeaters: vec![],
            control: ControlField::U {
                kind: UnnumberedKind::Ui,
                poll_final: poll,
            },
            pid: Some(super::super::Pid::NoLayer3),
            info: data.to_vec(),
        }
    }

    #[test]
    fn disconnected_connect_request() {
        let mut ctx = test_ctx();
        let t1 = ctx.params.ack_timeout;
        let (state, outputs) = Disconnected.on_connect_request(&mut ctx);

        assert_eq!(
            state,
            AwaitingConnection {
                modulus: Modulus::Mod128,
                retry_count: 0,
            }
        );
        assert_eq!(outputs.len(), 2);

        // SABME P=1, command (dst C=1, src C=0)
        let Output::Transmit(ref frame) = outputs[0] else {
            panic!("expected Transmit");
        };
        assert_eq!(frame.dst.id, ctx.remote_id);
        assert!(frame.dst.c_or_h);
        assert_eq!(frame.src.id, ctx.local_id);
        assert!(!frame.src.c_or_h);
        assert_eq!(
            frame.control,
            ControlField::U {
                kind: UnnumberedKind::Sabme,
                poll_final: true,
            }
        );

        assert_eq!(
            outputs[1],
            Output::Timer(TimerControl::Start(TimerId::T1, t1))
        );
    }

    #[test]
    fn disconnected_on_sabm() {
        let mut ctx = test_ctx();
        let t3 = ctx.params.idle_timeout;
        let remote = ctx.remote_id;
        let (state, outputs) =
            Disconnected.on_sabm(&mut ctx, &inbound_u_frame(UnnumberedKind::Sabm, true));

        // Connected in mod-8 mode
        assert_eq!(state.vs.value(), 0);
        assert_eq!(state.vr.value(), 0);
        assert_eq!(state.va.value(), 0);
        assert_eq!(state.modulus, Modulus::Mod8);
        assert_eq!(state.reject_mode, RejectMode::Rej);

        // Context updated to mod-8
        assert_eq!(ctx.params.modulus, Modulus::Mod8);

        assert_eq!(outputs.len(), 3);

        // UA F=1 (copies P=1), response (dst C=0, src C=1)
        let Output::Transmit(ref ua) = outputs[0] else {
            panic!("expected Transmit");
        };
        assert!(!ua.dst.c_or_h);
        assert!(ua.src.c_or_h);
        assert_eq!(
            ua.control,
            ControlField::U {
                kind: UnnumberedKind::Ua,
                poll_final: true,
            }
        );

        assert_eq!(
            outputs[1],
            Output::Timer(TimerControl::Start(TimerId::T3, t3))
        );
        assert_eq!(
            outputs[2],
            Output::Indication(Indication::Connect { remote })
        );
    }

    #[test]
    fn disconnected_on_sabme() {
        let mut ctx = test_ctx();
        let (state, outputs) =
            Disconnected.on_sabme(&mut ctx, &inbound_u_frame(UnnumberedKind::Sabme, true));

        assert_eq!(state.modulus, Modulus::Mod128);
        assert_eq!(state.vs.value(), 0);
        assert_eq!(ctx.params.modulus, Modulus::Mod128);
        assert_eq!(outputs.len(), 3);

        let Output::Transmit(ref ua) = outputs[0] else {
            panic!("expected Transmit");
        };
        assert_eq!(
            ua.control,
            ControlField::U {
                kind: UnnumberedKind::Ua,
                poll_final: true,
            }
        );
    }

    #[test]
    fn disconnected_on_disc() {
        let ctx = test_ctx();
        let (state, outputs) =
            Disconnected.on_disc(&ctx, &inbound_u_frame(UnnumberedKind::Disc, true));

        assert_eq!(state, Disconnected);
        assert_eq!(outputs.len(), 1);

        // DM F=1 (copies P=1), response
        let Output::Transmit(ref dm) = outputs[0] else {
            panic!("expected Transmit");
        };
        assert!(!dm.dst.c_or_h);
        assert!(dm.src.c_or_h);
        assert_eq!(
            dm.control,
            ControlField::U {
                kind: UnnumberedKind::Dm,
                poll_final: true,
            }
        );
    }

    #[test]
    fn disconnected_on_disc_p0() {
        let ctx = test_ctx();
        let (_, outputs) =
            Disconnected.on_disc(&ctx, &inbound_u_frame(UnnumberedKind::Disc, false));

        let Output::Transmit(ref dm) = outputs[0] else {
            panic!("expected Transmit");
        };
        assert_eq!(
            dm.control,
            ControlField::U {
                kind: UnnumberedKind::Dm,
                poll_final: false,
            }
        );
    }

    #[test]
    fn disconnected_on_ui_delivers_payload() {
        let ctx = test_ctx();
        let (state, outputs) = Disconnected.on_ui(&ctx, &ui_frame(false, b"hello"));

        assert_eq!(state, Disconnected);
        assert_eq!(outputs.len(), 1);
        assert_eq!(
            outputs[0],
            Output::Indication(Indication::UnitData {
                data: b"hello".to_vec(),
            })
        );
    }

    #[test]
    fn disconnected_on_ui_p1_also_sends_dm() {
        let ctx = test_ctx();
        let (_, outputs) = Disconnected.on_ui(&ctx, &ui_frame(true, b"poll"));

        assert_eq!(outputs.len(), 2);
        assert_eq!(
            outputs[0],
            Output::Indication(Indication::UnitData {
                data: b"poll".to_vec(),
            })
        );

        let Output::Transmit(ref dm) = outputs[1] else {
            panic!("expected Transmit");
        };
        assert_eq!(
            dm.control,
            ControlField::U {
                kind: UnnumberedKind::Dm,
                poll_final: true,
            }
        );
    }

    // --- AwaitingConnection transitions ---

    fn ua_frame() -> Frame {
        inbound_u_frame(UnnumberedKind::Ua, true)
    }

    fn dm_frame() -> Frame {
        inbound_u_frame(UnnumberedKind::Dm, true)
    }

    #[test]
    fn awaiting_mod128_on_ua_connects() {
        let mut ctx = test_ctx();
        let state = AwaitingConnection {
            modulus: Modulus::Mod128,
            retry_count: 0,
        };
        let (connected, outputs) = state.on_ua(&mut ctx, &ua_frame());

        assert_eq!(connected.modulus, Modulus::Mod128);
        assert_eq!(connected.vs.value(), 0);
        assert_eq!(connected.vr.value(), 0);
        assert_eq!(ctx.params.modulus, Modulus::Mod128);

        assert_eq!(outputs.len(), 2);
        assert_eq!(outputs[0], Output::Timer(TimerControl::Stop(TimerId::T1)));
        assert_eq!(outputs[1], Output::Indication(Indication::ConnectConfirm));
    }

    #[test]
    fn awaiting_mod8_on_ua_connects() {
        let mut ctx = test_ctx();
        let state = AwaitingConnection {
            modulus: Modulus::Mod8,
            retry_count: 2,
        };
        let (connected, outputs) = state.on_ua(&mut ctx, &ua_frame());

        assert_eq!(connected.modulus, Modulus::Mod8);
        assert_eq!(connected.reject_mode, RejectMode::Rej);
        assert_eq!(outputs.len(), 2);
    }

    #[test]
    fn awaiting_mod128_on_dm_falls_back_to_sabm() {
        let mut ctx = test_ctx();
        let t1 = ctx.params.ack_timeout;
        let state = AwaitingConnection {
            modulus: Modulus::Mod128,
            retry_count: 0,
        };
        let result = state.on_dm(&mut ctx, &dm_frame());

        let AwaitingConnectionDmResult::Fallback(next, outputs) = result else {
            panic!("expected Fallback");
        };
        assert_eq!(next.modulus, Modulus::Mod8);
        assert_eq!(next.retry_count, 0);

        assert_eq!(outputs.len(), 2);
        // SABM P=1 (command)
        let Output::Transmit(ref frame) = outputs[0] else {
            panic!("expected Transmit");
        };
        assert_eq!(
            frame.control,
            ControlField::U {
                kind: UnnumberedKind::Sabm,
                poll_final: true,
            }
        );
        assert_eq!(
            outputs[1],
            Output::Timer(TimerControl::Restart(TimerId::T1, t1))
        );
    }

    #[test]
    fn awaiting_mod8_on_dm_disconnects() {
        let mut ctx = test_ctx();
        let state = AwaitingConnection {
            modulus: Modulus::Mod8,
            retry_count: 0,
        };
        let result = state.on_dm(&mut ctx, &dm_frame());

        let AwaitingConnectionDmResult::Disconnected(next, outputs) = result else {
            panic!("expected Disconnected");
        };
        assert_eq!(next, Disconnected);
        assert_eq!(outputs.len(), 1);
        assert_eq!(
            outputs[0],
            Output::Indication(Indication::Error { code: ErrorCode::G })
        );
    }

    #[test]
    fn awaiting_t1_retries_when_under_n2() {
        let ctx = test_ctx();
        let t1 = ctx.params.ack_timeout;
        let state = AwaitingConnection {
            modulus: Modulus::Mod128,
            retry_count: 0,
        };
        let result = state.on_t1_expired(&ctx);

        let AwaitingConnectionT1Result::Retry(next, outputs) = result else {
            panic!("expected Retry");
        };
        assert_eq!(next.modulus, Modulus::Mod128);
        assert_eq!(next.retry_count, 1);

        assert_eq!(outputs.len(), 2);
        let Output::Transmit(ref frame) = outputs[0] else {
            panic!("expected Transmit");
        };
        assert_eq!(
            frame.control,
            ControlField::U {
                kind: UnnumberedKind::Sabme,
                poll_final: true,
            }
        );
        assert_eq!(
            outputs[1],
            Output::Timer(TimerControl::Start(TimerId::T1, t1))
        );
    }

    #[test]
    fn awaiting_t1_gives_up_at_n2() {
        let ctx = test_ctx();
        let state = AwaitingConnection {
            modulus: Modulus::Mod128,
            retry_count: ctx.params.max_retries,
        };
        let result = state.on_t1_expired(&ctx);

        let AwaitingConnectionT1Result::GiveUp(next, outputs) = result else {
            panic!("expected GiveUp");
        };
        assert_eq!(next, Disconnected);
        assert_eq!(outputs.len(), 1);
        assert_eq!(
            outputs[0],
            Output::Indication(Indication::Error { code: ErrorCode::G })
        );
    }

    // --- AwaitingRelease transitions ---

    #[test]
    fn awaiting_release_on_ua() {
        let ctx = test_ctx();
        let state = AwaitingRelease { retry_count: 0 };
        let (next, outputs) = state.on_ua(&ctx, &ua_frame());

        assert_eq!(next, Disconnected);
        assert_eq!(outputs.len(), 2);
        assert_eq!(outputs[0], Output::Timer(TimerControl::Stop(TimerId::T1)));
        assert_eq!(
            outputs[1],
            Output::Indication(Indication::DisconnectConfirm)
        );
    }

    #[test]
    fn awaiting_release_on_dm() {
        let ctx = test_ctx();
        let state = AwaitingRelease { retry_count: 0 };
        let (next, outputs) = state.on_dm(&ctx, &dm_frame());

        assert_eq!(next, Disconnected);
        assert_eq!(outputs.len(), 2);
        assert_eq!(outputs[0], Output::Timer(TimerControl::Stop(TimerId::T1)));
        assert_eq!(
            outputs[1],
            Output::Indication(Indication::DisconnectConfirm)
        );
    }

    #[test]
    fn awaiting_release_t1_retries() {
        let ctx = test_ctx();
        let t1 = ctx.params.ack_timeout;
        let state = AwaitingRelease { retry_count: 0 };
        let result = state.on_t1_expired(&ctx);

        let AwaitingReleaseT1Result::Retry(next, outputs) = result else {
            panic!("expected Retry");
        };
        assert_eq!(next.retry_count, 1);

        assert_eq!(outputs.len(), 2);
        let Output::Transmit(ref disc) = outputs[0] else {
            panic!("expected Transmit");
        };
        assert_eq!(
            disc.control,
            ControlField::U {
                kind: UnnumberedKind::Disc,
                poll_final: true,
            }
        );
        assert_eq!(
            outputs[1],
            Output::Timer(TimerControl::Start(TimerId::T1, t1))
        );
    }

    #[test]
    fn awaiting_release_t1_gives_up() {
        let ctx = test_ctx();
        let state = AwaitingRelease {
            retry_count: ctx.params.max_retries,
        };
        let result = state.on_t1_expired(&ctx);

        let AwaitingReleaseT1Result::GiveUp(next, outputs) = result else {
            panic!("expected GiveUp");
        };
        assert_eq!(next, Disconnected);
        assert_eq!(outputs.len(), 1);
        assert_eq!(
            outputs[0],
            Output::Indication(Indication::Error { code: ErrorCode::H })
        );
    }
}

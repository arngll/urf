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

use bytes::Bytes;
use smallvec::{SmallVec, smallvec};

use super::{ControlField, Final, Frame, Modulus, Pid, Poll, Seq, SupervisoryKind, UnnumberedKind};
use crate::station;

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
    Data { data: Bytes },
    /// DL-UNIT-DATA Indication: received UI frame payload.
    UnitData { data: Bytes },
    /// DL-ERROR Indication: protocol error occurred.
    Error { code: ErrorCode },
    /// DL-DATA Request rejected: window full or peer busy.
    /// Returns the data to the caller for retry or buffering.
    DataRequestRejected { data: Bytes },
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
    pub(crate) data: Bytes,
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
    /// XID exchange pending (v2.2 parameter negotiation in progress).
    pub(crate) xid_pending: bool,
    /// Transmitted I-frames awaiting acknowledgment.
    pub(crate) pending_iframes: VecDeque<PendingIframe>,
}

// In-state operations use `&mut self` rather than consume-and-produce because
// the state type does not change.  State-changing transitions (disc, sabm
// received, t1 expiry) consume self and return the new state type.
#[allow(dead_code)] // Methods used by tests and upcoming transition tasks.
impl Connected {
    /// Initial Connected state: all sequences zero, all flags clear.
    pub(crate) fn initial(modulus: Modulus, reject_mode: RejectMode) -> Self {
        Self {
            vs: Seq::zero(modulus),
            vr: Seq::zero(modulus),
            va: Seq::zero(modulus),
            modulus,
            reject_mode,
            peer_busy: false,
            own_busy: false,
            ack_pending: false,
            reject_exception: false,
            retry_count: 0,
            xid_pending: false,
            pending_iframes: VecDeque::new(),
        }
    }

    /// Whether SREJ mode is enabled for this link.
    pub(crate) fn srej_enabled(&self) -> bool {
        self.reject_mode == RejectMode::Srej
    }

    /// Advance V(A) to `nr` and drain acknowledged frames from
    /// `pending_iframes`.
    fn acknowledge_up_to(&mut self, nr: Seq) {
        while let Some(front) = self.pending_iframes.front() {
            if front.ns != self.va {
                break;
            }
            if self.va == nr {
                break;
            }
            self.pending_iframes.pop_front();
            self.va = self.va.next();
        }
        self.va = nr;
        self.retry_count = 0;
    }

    /// T2 expired — send pending acknowledgment if one is due.
    pub fn on_t2_expired(&mut self, ctx: &LinkContext) -> SmallVec<[Output; 4]> {
        let mut outputs: SmallVec<[Output; 4]> = SmallVec::new();
        if self.ack_pending {
            self.ack_pending = false;
            let rr = Frame::response_s(
                ctx.remote_id,
                ctx.local_id,
                SupervisoryKind::Rr,
                self.vr,
                Final::NotFinal,
            );
            outputs.push(Output::Transmit(rr));
        }
        outputs
    }

    /// T3 expired — idle supervision.  Send enquiry (RR P=1) to check
    /// if the peer is still alive.  Enters timer recovery.
    pub fn on_t3_expired(
        self,
        ctx: &LinkContext,
    ) -> (super::state::TimerRecovery, SmallVec<[Output; 4]>) {
        let rr = Frame::command_s(
            ctx.remote_id,
            ctx.local_id,
            SupervisoryKind::Rr,
            self.vr,
            Poll::Poll,
        );
        let outputs = smallvec![
            Output::Timer(TimerControl::Stop(TimerId::T3)),
            Output::Transmit(rr),
            Output::Timer(TimerControl::Start(TimerId::T1, ctx.params.ack_timeout)),
        ];
        (TimerRecovery { inner: self }, outputs)
    }

    /// Upper layer requests data transmission.  Returns `Err(data)` if
    /// the send window is full or the peer is busy, giving the data back.
    pub fn on_data_request(
        &mut self,
        ctx: &LinkContext,
        data: Bytes,
    ) -> Result<SmallVec<[Output; 4]>, Bytes> {
        if self.peer_busy || self.xid_pending {
            return Err(data);
        }
        let outstanding = self.vs.distance_from(self.va);
        if outstanding >= ctx.params.window_size {
            return Err(data);
        }

        let iframe = Frame::command_i(
            ctx.remote_id,
            ctx.local_id,
            self.vs,
            self.vr,
            Poll::NoPoll,
            Pid::NoLayer3,
            &data,
        );
        self.pending_iframes
            .push_back(PendingIframe { ns: self.vs, data });
        self.vs = self.vs.next();
        self.ack_pending = false;

        let mut outputs: SmallVec<[Output; 4]> = smallvec![Output::Transmit(iframe)];
        // Start T1 if this is the first outstanding frame.
        if outstanding == 0 {
            outputs.push(Output::Timer(TimerControl::Start(
                TimerId::T1,
                ctx.params.ack_timeout,
            )));
        }
        Ok(outputs)
    }

    /// Received a supervisory frame (RR, RNR, REJ, SREJ) from the peer.
    pub fn on_s_frame(&mut self, ctx: &LinkContext, frame: &Frame) -> SmallVec<[Output; 4]> {
        let mut outputs: SmallVec<[Output; 4]> = SmallVec::new();

        let (kind, nr) = match frame.control {
            ControlField::S { kind, nr, .. } => (kind, nr),
            _ => return outputs,
        };

        // Validate and advance V(A), drain acknowledged frames.
        if !nr.in_window(self.va, self.vs) {
            outputs.push(Output::Indication(Indication::Error { code: ErrorCode::J }));
            return outputs;
        }
        self.acknowledge_up_to(nr);

        match kind {
            SupervisoryKind::Rr => {
                self.peer_busy = false;
                if self.va == self.vs {
                    outputs.push(Output::Timer(TimerControl::Stop(TimerId::T1)));
                }
            }
            SupervisoryKind::Rnr => {
                self.peer_busy = true;
            }
            SupervisoryKind::Rej => {
                self.peer_busy = false;
                self.reject_exception = false;
                // Retransmit pending I-frames from N(R) onward.
                for pending in &self.pending_iframes {
                    if pending.ns.in_window(nr, self.vs) && pending.ns != self.vs {
                        outputs.push(Output::Transmit(Frame::command_i(
                            ctx.remote_id,
                            ctx.local_id,
                            pending.ns,
                            self.vr,
                            Poll::NoPoll,
                            Pid::NoLayer3,
                            &pending.data,
                        )));
                    }
                }
            }
            SupervisoryKind::Srej => {
                // Retransmit only the specific frame at N(R).
                if let Some(pending) = self.pending_iframes.iter().find(|p| p.ns == nr) {
                    outputs.push(Output::Transmit(Frame::command_i(
                        ctx.remote_id,
                        ctx.local_id,
                        pending.ns,
                        self.vr,
                        Poll::NoPoll,
                        Pid::NoLayer3,
                        &pending.data,
                    )));
                }
            }
        }

        outputs
    }

    /// Received an I-frame from the peer.
    pub fn on_i_frame(&mut self, ctx: &LinkContext, frame: &Frame) -> SmallVec<[Output; 4]> {
        let mut outputs: SmallVec<[Output; 4]> = SmallVec::new();

        // Extract sequence numbers from the I-frame control field.
        let (ns, nr) = match frame.control {
            ControlField::I { ns, nr, .. } => (ns, nr),
            _ => return outputs, // Not an I-frame — ignore.
        };

        // Process N(R): acknowledge our frames up to N(R).
        if nr.in_window(self.va, self.vs) {
            self.acknowledge_up_to(nr);
        } else {
            outputs.push(Output::Indication(Indication::Error { code: ErrorCode::J }));
            return outputs;
        }

        // Check N(S) against V(R).
        if ns == self.vr {
            // In sequence: deliver data, advance V(R).
            outputs.push(Output::Indication(Indication::Data {
                data: frame.info.clone(),
            }));
            self.vr = self.vr.next();
            self.ack_pending = true;
        } else if !self.reject_exception {
            // Out of sequence and no REJ outstanding: send REJ.
            self.reject_exception = true;
            let rej = Frame::response_s(
                ctx.remote_id,
                ctx.local_id,
                SupervisoryKind::Rej,
                self.vr,
                Final::NotFinal,
            );
            outputs.push(Output::Transmit(rej));
        }

        outputs
    }

    /// Upper layer requests disconnect.  Send DISC, start T1.
    pub fn on_disconnect_request(
        self,
        ctx: &LinkContext,
    ) -> (AwaitingRelease, SmallVec<[Output; 4]>) {
        let disc = command_u(ctx, UnnumberedKind::Disc);
        let outputs = smallvec![
            Output::Transmit(disc),
            Output::Timer(TimerControl::Stop(TimerId::T3)),
            Output::Timer(TimerControl::Start(TimerId::T1, ctx.params.ack_timeout)),
        ];
        (AwaitingRelease { retry_count: 0 }, outputs)
    }

    /// Peer sends DISC — disconnect.
    pub fn on_disc(
        self,
        ctx: &LinkContext,
        frame: &Frame,
    ) -> (Disconnected, SmallVec<[Output; 4]>) {
        let ua = response_u_echoing(ctx, UnnumberedKind::Ua, frame);
        let outputs = smallvec![
            Output::Transmit(ua),
            Output::Timer(TimerControl::Stop(TimerId::T1)),
            Output::Timer(TimerControl::Stop(TimerId::T3)),
            Output::Indication(Indication::Disconnect {
                remote: ctx.remote_id,
            }),
        ];
        (Disconnected, outputs)
    }

    /// SABM(E) received while connected — link reset (error F).
    pub fn on_sabm_while_connected(
        self,
        ctx: &mut LinkContext,
        frame: &Frame,
    ) -> (Connected, SmallVec<[Output; 4]>) {
        let modulus = match frame.control {
            ControlField::U {
                kind: UnnumberedKind::Sabme,
                ..
            } => Modulus::Mod128,
            _ => Modulus::Mod8,
        };
        ctx.params.modulus = modulus;
        let ua = response_u_echoing(ctx, UnnumberedKind::Ua, frame);
        let connected = Connected::initial(modulus, RejectMode::Rej);
        let outputs = smallvec![
            Output::Transmit(ua),
            Output::Timer(TimerControl::Start(TimerId::T3, ctx.params.idle_timeout)),
            Output::Indication(Indication::Error { code: ErrorCode::F }),
        ];
        (connected, outputs)
    }

    /// XID response received — negotiate parameters with peer.
    pub fn on_xid_response(
        &mut self,
        ctx: &mut LinkContext,
        frame: &Frame,
    ) -> SmallVec<[Output; 4]> {
        let mut outputs: SmallVec<[Output; 4]> = SmallVec::new();
        if !self.xid_pending {
            return outputs;
        }
        self.xid_pending = false;
        outputs.push(Output::Timer(TimerControl::Stop(TimerId::T1)));

        let our_xid = super::xid::XidParams::from_params(&ctx.params);
        if let Ok(peer_xid) = super::xid::XidParams::parse(&frame.info) {
            ctx.params = our_xid.negotiate(&peer_xid);
            self.modulus = ctx.params.modulus;
            self.reject_mode = ctx.params.reject_mode;
        }
        // XID exchange complete — connection is now fully established.
        outputs.push(Output::Indication(Indication::ConnectConfirm));
        outputs
    }

    /// FRMR received — peer doesn't understand our frame (e.g., XID).
    /// Fall back to v2.0 defaults if XID was pending.
    pub fn on_frmr(&mut self, ctx: &mut LinkContext) -> SmallVec<[Output; 4]> {
        let mut outputs: SmallVec<[Output; 4]> = SmallVec::new();
        if self.xid_pending {
            self.xid_pending = false;
            outputs.push(Output::Timer(TimerControl::Stop(TimerId::T1)));
            // Peer doesn't support XID — use v2.0 defaults.
            ctx.params = NegotiatedParams::v2_0_defaults();
            self.modulus = ctx.params.modulus;
            self.reject_mode = ctx.params.reject_mode;
            // Fallback complete — connection established with v2.0 params.
            outputs.push(Output::Indication(Indication::ConnectConfirm));
        }
        outputs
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

impl TimerRecovery {
    /// T1 expired — send enquiry (RR P=1) or give up.
    pub fn on_t1_expired(mut self, ctx: &LinkContext) -> TimerRecoveryT1Result {
        if self.inner.retry_count >= ctx.params.max_retries {
            let outputs = smallvec![Output::Indication(Indication::Error { code: ErrorCode::I })];
            return TimerRecoveryT1Result::GiveUp(Disconnected, outputs);
        }
        self.inner.retry_count += 1;
        let rr = Frame::command_s(
            ctx.remote_id,
            ctx.local_id,
            SupervisoryKind::Rr,
            self.inner.vr,
            Poll::Poll,
        );
        let outputs = smallvec![
            Output::Transmit(rr),
            Output::Timer(TimerControl::Start(TimerId::T1, ctx.params.ack_timeout)),
        ];
        TimerRecoveryT1Result::Retry(self, outputs)
    }

    /// RR/RNR response with F=1 — recovery complete, return to Connected.
    pub fn on_final_response(
        mut self,
        ctx: &LinkContext,
        frame: &Frame,
    ) -> (Connected, SmallVec<[Output; 4]>) {
        let mut outputs: SmallVec<[Output; 4]> = SmallVec::new();

        // Process N(R) from the response.
        if let ControlField::S { nr, kind, .. } = frame.control {
            if nr.in_window(self.inner.va, self.inner.vs) {
                self.inner.acknowledge_up_to(nr);
            }
            self.inner.peer_busy = kind == SupervisoryKind::Rnr;
            if self.inner.va == self.inner.vs {
                outputs.push(Output::Timer(TimerControl::Stop(TimerId::T1)));
            }
        }

        // Restart T3 (idle supervision) now that recovery is complete.
        outputs.push(Output::Timer(TimerControl::Start(
            TimerId::T3,
            ctx.params.idle_timeout,
        )));

        (self.inner, outputs)
    }

    /// Received an I-frame during timer recovery — delegate to Connected.
    pub fn on_i_frame(&mut self, ctx: &LinkContext, frame: &Frame) -> SmallVec<[Output; 4]> {
        self.inner.on_i_frame(ctx, frame)
    }
}

/// Result of T1 expiry in TimerRecovery.
pub enum TimerRecoveryT1Result {
    /// Retry: send enquiry, stay in TimerRecovery.
    Retry(TimerRecovery, SmallVec<[Output; 4]>),
    /// Give up: N2 retries exceeded.
    GiveUp(Disconnected, SmallVec<[Output; 4]>),
}

// ---------------------------------------------------------------------------
// LinkContext
// ---------------------------------------------------------------------------

/// Per-link context threaded through transition methods.
///
/// Carries identity and negotiated parameters, separate from protocol
/// state.  Connection-establishing transitions (accept_connection,
/// on_ua, on_sabm_while_connected) update `params` to reflect the
/// negotiated mode — this is intentional mutation via `&mut self`.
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
    Frame::command_u(ctx.remote_id, ctx.local_id, kind, Poll::Poll)
}

/// Build a response U-frame with F copied from incoming frame's P bit.
fn response_u_echoing(ctx: &LinkContext, kind: UnnumberedKind, frame: &Frame) -> Frame {
    Frame::response_u(
        ctx.remote_id,
        ctx.local_id,
        kind,
        Final::from_bit(frame.poll_final()),
    )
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
            outputs.push(Output::Transmit(Frame::response_u(
                ctx.remote_id,
                ctx.local_id,
                UnnumberedKind::Dm,
                Final::Final,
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
    ///
    /// For v2.2 (Mod128): sends XID command to negotiate parameters and
    /// sets `xid_pending`.  For v2.0 (Mod8): connection is fully established.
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
        let mut connected = Connected::initial(self.modulus, reject_mode);
        let mut outputs: SmallVec<[Output; 4]> =
            smallvec![Output::Timer(TimerControl::Stop(TimerId::T1)),];

        if self.modulus == Modulus::Mod128 {
            // v2.2: send XID command to negotiate parameters.
            // ConnectConfirm is deferred until on_xid_response completes.
            let xid_info = super::xid::XidParams::from_params(&ctx.params).encode();
            let mut xid_frame =
                Frame::command_u(ctx.remote_id, ctx.local_id, UnnumberedKind::Xid, Poll::Poll);
            xid_frame.info = Bytes::from(xid_info);
            outputs.push(Output::Transmit(xid_frame));
            outputs.push(Output::Timer(TimerControl::Start(
                TimerId::T1,
                ctx.params.ack_timeout,
            )));
            connected.xid_pending = true;
        } else {
            // v2.0: connection fully established, no XID needed.
            outputs.push(Output::Indication(Indication::ConnectConfirm));
        }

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
        self.release_confirmed()
    }

    /// DM received — peer already disconnected, same effect as UA.
    pub fn on_dm(
        self,
        _ctx: &LinkContext,
        _frame: &Frame,
    ) -> (Disconnected, SmallVec<[Output; 4]>) {
        self.release_confirmed()
    }

    fn release_confirmed(self) -> (Disconnected, SmallVec<[Output; 4]>) {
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
    use super::super::{ControlField, SupervisoryKind, UnnumberedKind};
    use super::*;
    use crate::station::WireId;
    use bytes::Bytes;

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
    fn connected_initial_pending_empty() {
        let conn = Connected::initial(Modulus::Mod8, RejectMode::Rej);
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
            info: Bytes::new(),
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
            info: Bytes::copy_from_slice(data),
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
                data: Bytes::from_static(b"hello"),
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
                data: Bytes::from_static(b"poll"),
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

        // v2.2: 3 outputs — stop T1, XID command, restart T1.
        // ConnectConfirm deferred until XID response.
        assert_eq!(outputs.len(), 3);
        assert_eq!(outputs[0], Output::Timer(TimerControl::Stop(TimerId::T1)));
        let Output::Transmit(ref xid) = outputs[1] else {
            panic!("expected XID Transmit");
        };
        assert_eq!(
            xid.control,
            ControlField::U {
                kind: UnnumberedKind::Xid,
                poll_final: true,
            }
        );
        assert!(!xid.info.is_empty()); // XID info field present.
        assert!(connected.xid_pending);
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

    // --- Connected I-frame send/receive ---

    fn inbound_i_frame(ns: u8, nr: u8, data: &[u8]) -> Frame {
        Frame {
            dst: WireId::new(station::Id::try_from("NJ7P").unwrap(), true),
            src: WireId::new(station::Id::try_from("N7LEM").unwrap(), false),
            digipeaters: vec![],
            control: ControlField::I {
                ns: Seq::new(ns, Modulus::Mod8).unwrap(),
                nr: Seq::new(nr, Modulus::Mod8).unwrap(),
                poll: Poll::NoPoll,
            },
            pid: Some(super::super::Pid::NoLayer3),
            info: Bytes::copy_from_slice(data),
        }
    }

    #[test]
    fn connected_send_i_frame() {
        let ctx = test_ctx();
        let mut conn = Connected::initial(Modulus::Mod8, RejectMode::Rej);
        let outputs = conn
            .on_data_request(&ctx, Bytes::from_static(b"hello"))
            .unwrap();

        // I-frame: N(S)=0, N(R)=0, command, P=0
        let Output::Transmit(ref frame) = outputs[0] else {
            panic!("expected Transmit");
        };
        assert!(frame.dst.c_or_h); // command
        assert!(!frame.src.c_or_h);
        assert_eq!(
            frame.control,
            ControlField::I {
                ns: Seq::new(0, Modulus::Mod8).unwrap(),
                nr: Seq::new(0, Modulus::Mod8).unwrap(),
                poll: Poll::NoPoll,
            }
        );
        assert_eq!(&frame.info[..], b"hello");
    }

    #[test]
    fn connected_send_increments_vs() {
        let ctx = test_ctx();
        let mut conn = Connected::initial(Modulus::Mod8, RejectMode::Rej);
        let _ = conn.on_data_request(&ctx, Bytes::from_static(b"first"));
        assert_eq!(conn.vs.value(), 1);

        let _ = conn.on_data_request(&ctx, Bytes::from_static(b"second"));
        assert_eq!(conn.vs.value(), 2);
    }

    #[test]
    fn connected_send_starts_t1() {
        let ctx = test_ctx();
        let mut conn = Connected::initial(Modulus::Mod8, RejectMode::Rej);
        let outputs = conn
            .on_data_request(&ctx, Bytes::from_static(b"data"))
            .unwrap();

        assert!(
            outputs
                .iter()
                .any(|o| matches!(o, Output::Timer(TimerControl::Start(TimerId::T1, _))))
        );
    }

    #[test]
    fn connected_send_window_full() {
        let mut ctx = test_ctx();
        ctx.params.window_size = 2;
        let mut conn = Connected::initial(Modulus::Mod8, RejectMode::Rej);

        // Fill the window (2 frames).
        assert!(
            conn.on_data_request(&ctx, Bytes::from_static(b"one"))
                .is_ok()
        );
        assert!(
            conn.on_data_request(&ctx, Bytes::from_static(b"two"))
                .is_ok()
        );

        // Window full — third send returns None.
        assert!(
            conn.on_data_request(&ctx, Bytes::from_static(b"three"))
                .is_err()
        );
    }

    #[test]
    fn connected_receive_i_frame() {
        let ctx = test_ctx();
        let mut conn = Connected::initial(Modulus::Mod8, RejectMode::Rej);
        let outputs = conn.on_i_frame(&ctx, &inbound_i_frame(0, 0, b"payload"));

        // Data delivered to upper layer.
        assert!(outputs.contains(&Output::Indication(Indication::Data {
            data: Bytes::from_static(b"payload"),
        })));

        // V(R) incremented.
        assert_eq!(conn.vr.value(), 1);
    }

    #[test]
    fn connected_receive_out_of_sequence() {
        let ctx = test_ctx();
        let mut conn = Connected::initial(Modulus::Mod8, RejectMode::Rej);

        // Expect N(S)=0, receive N(S)=2 — out of sequence.
        let outputs = conn.on_i_frame(&ctx, &inbound_i_frame(2, 0, b"skipped"));

        // REJ sent with N(R)=V(R)=0.
        let Output::Transmit(frame) = outputs
            .iter()
            .find(|o| matches!(o, Output::Transmit(_)))
            .unwrap()
        else {
            unreachable!()
        };
        assert_eq!(
            frame.control,
            ControlField::S {
                kind: SupervisoryKind::Rej,
                nr: Seq::new(0, Modulus::Mod8).unwrap(),
                poll_final: false,
            }
        );

        // V(R) unchanged.
        assert_eq!(conn.vr.value(), 0);

        // No data delivered.
        assert!(
            !outputs
                .iter()
                .any(|o| matches!(o, Output::Indication(Indication::Data { .. })))
        );
    }

    #[test]
    fn connected_receive_updates_va() {
        let ctx = test_ctx();
        let mut conn = Connected::initial(Modulus::Mod8, RejectMode::Rej);

        // Send two frames so V(S)=2.
        let _ = conn.on_data_request(&ctx, Bytes::from_static(b"a"));
        let _ = conn.on_data_request(&ctx, Bytes::from_static(b"b"));
        assert_eq!(conn.vs.value(), 2);
        assert_eq!(conn.va.value(), 0);

        assert_eq!(conn.pending_iframes.len(), 2);

        // Receive I-frame with N(R)=2 — peer acks both our frames.
        conn.on_i_frame(&ctx, &inbound_i_frame(0, 2, b"reply"));
        assert_eq!(conn.va.value(), 2);
        // Acknowledged frames drained from pending queue.
        assert!(conn.pending_iframes.is_empty());
    }

    #[test]
    fn connected_rr_drains_pending() {
        let ctx = test_ctx();
        let mut conn = Connected::initial(Modulus::Mod8, RejectMode::Rej);
        let _ = conn.on_data_request(&ctx, Bytes::from_static(b"a"));
        let _ = conn.on_data_request(&ctx, Bytes::from_static(b"b"));
        let _ = conn.on_data_request(&ctx, Bytes::from_static(b"c"));
        assert_eq!(conn.pending_iframes.len(), 3);

        // RR N(R)=2 — acks frames 0 and 1, frame 2 still pending.
        conn.on_s_frame(&ctx, &inbound_s_frame(SupervisoryKind::Rr, 2, false));
        assert_eq!(conn.va.value(), 2);
        assert_eq!(conn.pending_iframes.len(), 1);
        assert_eq!(&conn.pending_iframes[0].data[..], b"c");
    }

    #[test]
    fn connected_receive_invalid_nr() {
        let ctx = test_ctx();
        let mut conn = Connected::initial(Modulus::Mod8, RejectMode::Rej);

        // V(S)=0, V(A)=0. N(R)=5 is outside [0, 0] → error J.
        let outputs = conn.on_i_frame(&ctx, &inbound_i_frame(0, 5, b"bad_nr"));

        assert_eq!(outputs.len(), 1);
        assert_eq!(
            outputs[0],
            Output::Indication(Indication::Error { code: ErrorCode::J })
        );
        // V(A) unchanged.
        assert_eq!(conn.va.value(), 0);
    }

    // --- Connected supervisory frame handling ---

    fn inbound_s_frame(kind: SupervisoryKind, nr: u8, poll: bool) -> Frame {
        Frame {
            dst: WireId::new(station::Id::try_from("NJ7P").unwrap(), true),
            src: WireId::new(station::Id::try_from("N7LEM").unwrap(), false),
            digipeaters: vec![],
            control: ControlField::S {
                kind,
                nr: Seq::new(nr, Modulus::Mod8).unwrap(),
                poll_final: poll,
            },
            pid: None,
            info: Bytes::new(),
        }
    }

    #[test]
    fn connected_rr_advances_va() {
        let ctx = test_ctx();
        let mut conn = Connected::initial(Modulus::Mod8, RejectMode::Rej);

        // Send 3 frames: V(S)=3, V(A)=0.
        for i in 0..3 {
            let _ = conn.on_data_request(&ctx, Bytes::from(vec![i]));
        }
        assert_eq!(conn.vs.value(), 3);

        // RR N(R)=2 → V(A) advances to 2.
        let outputs = conn.on_s_frame(&ctx, &inbound_s_frame(SupervisoryKind::Rr, 2, false));
        assert_eq!(conn.va.value(), 2);

        // Still have frame 2 outstanding, so T1 not stopped.
        assert!(
            !outputs
                .iter()
                .any(|o| matches!(o, Output::Timer(TimerControl::Stop(TimerId::T1))))
        );
    }

    #[test]
    fn connected_rr_all_acked_stops_t1() {
        let ctx = test_ctx();
        let mut conn = Connected::initial(Modulus::Mod8, RejectMode::Rej);

        // Send 2 frames.
        let _ = conn.on_data_request(&ctx, Bytes::from_static(b"a"));
        let _ = conn.on_data_request(&ctx, Bytes::from_static(b"b"));

        // RR N(R)=2 → all acked, T1 stopped.
        let outputs = conn.on_s_frame(&ctx, &inbound_s_frame(SupervisoryKind::Rr, 2, false));
        assert_eq!(conn.va.value(), 2);
        assert!(outputs.contains(&Output::Timer(TimerControl::Stop(TimerId::T1))));
    }

    #[test]
    fn connected_rnr_sets_peer_busy() {
        let ctx = test_ctx();
        let mut conn = Connected::initial(Modulus::Mod8, RejectMode::Rej);

        let _ = conn.on_data_request(&ctx, Bytes::from_static(b"a"));
        conn.on_s_frame(&ctx, &inbound_s_frame(SupervisoryKind::Rnr, 1, false));

        assert!(conn.peer_busy);
        // Can't send while peer is busy.
        assert!(
            conn.on_data_request(&ctx, Bytes::from_static(b"b"))
                .is_err()
        );
    }

    #[test]
    fn connected_rej_retransmits() {
        let ctx = test_ctx();
        let mut conn = Connected::initial(Modulus::Mod8, RejectMode::Rej);

        // Send 3 frames: N(S) = 0, 1, 2.
        let _ = conn.on_data_request(&ctx, Bytes::from_static(b"zero"));
        let _ = conn.on_data_request(&ctx, Bytes::from_static(b"one"));
        let _ = conn.on_data_request(&ctx, Bytes::from_static(b"two"));
        assert_eq!(conn.vs.value(), 3);

        // REJ N(R)=1 → acks frame 0, retransmit from 1.
        let outputs = conn.on_s_frame(&ctx, &inbound_s_frame(SupervisoryKind::Rej, 1, false));
        assert_eq!(conn.va.value(), 1);

        // Should retransmit frames 1 and 2.
        let transmits: Vec<_> = outputs
            .iter()
            .filter(|o| matches!(o, Output::Transmit(_)))
            .collect();
        assert_eq!(transmits.len(), 2);

        // V(S) stays at 3 (retransmits don't change V(S) — they reuse the
        // original N(S) values).
        assert_eq!(conn.vs.value(), 3);
    }

    #[test]
    fn connected_srej_retransmits_one() {
        let ctx = test_ctx();
        let mut conn = Connected::initial(Modulus::Mod8, RejectMode::Srej);

        // Send 3 frames.
        let _ = conn.on_data_request(&ctx, Bytes::from_static(b"zero"));
        let _ = conn.on_data_request(&ctx, Bytes::from_static(b"one"));
        let _ = conn.on_data_request(&ctx, Bytes::from_static(b"two"));

        // SREJ N(R)=1 → retransmit only frame 1.
        let outputs = conn.on_s_frame(&ctx, &inbound_s_frame(SupervisoryKind::Srej, 1, false));

        let transmits: Vec<_> = outputs
            .iter()
            .filter(|o| matches!(o, Output::Transmit(_)))
            .collect();
        assert_eq!(transmits.len(), 1);
        // Verify it's the right frame.
        let Output::Transmit(frame) = transmits[0] else {
            unreachable!()
        };
        assert_eq!(&frame.info[..], b"one");
    }

    // --- Connected disconnect and link reset ---

    #[test]
    fn connected_disconnect_request() {
        let ctx = test_ctx();
        let conn = Connected::initial(Modulus::Mod8, RejectMode::Rej);
        let (state, outputs) = conn.on_disconnect_request(&ctx);

        assert_eq!(state, AwaitingRelease { retry_count: 0 });

        // DISC command.
        let Output::Transmit(ref disc) = outputs[0] else {
            panic!("expected Transmit");
        };
        assert!(disc.dst.c_or_h); // command
        assert_eq!(
            disc.control,
            ControlField::U {
                kind: UnnumberedKind::Disc,
                poll_final: true,
            }
        );

        // T1 started.
        assert!(outputs.contains(&Output::Timer(TimerControl::Start(
            TimerId::T1,
            ctx.params.ack_timeout,
        ))));
    }

    #[test]
    fn connected_on_disc() {
        let ctx = test_ctx();
        let conn = Connected::initial(Modulus::Mod8, RejectMode::Rej);
        let (state, outputs) = conn.on_disc(&ctx, &inbound_u_frame(UnnumberedKind::Disc, true));

        assert_eq!(state, Disconnected);

        // UA response with F=1.
        let Output::Transmit(ref ua) = outputs[0] else {
            panic!("expected Transmit");
        };
        assert!(!ua.dst.c_or_h); // response
        assert_eq!(
            ua.control,
            ControlField::U {
                kind: UnnumberedKind::Ua,
                poll_final: true,
            }
        );

        // T1 and T3 stopped.
        assert!(outputs.contains(&Output::Timer(TimerControl::Stop(TimerId::T1))));
        assert!(outputs.contains(&Output::Timer(TimerControl::Stop(TimerId::T3))));

        // Disconnect indication.
        assert!(
            outputs.contains(&Output::Indication(Indication::Disconnect {
                remote: ctx.remote_id,
            }))
        );
    }

    #[test]
    fn connected_sabm_while_connected_resets() {
        let mut ctx = test_ctx();
        let mut conn = Connected::initial(Modulus::Mod8, RejectMode::Rej);

        // Advance sequence state.
        let _ = conn.on_data_request(&ctx, Bytes::from_static(b"data"));
        assert_eq!(conn.vs.value(), 1);

        // SABM received while connected → link reset.
        let (reset, outputs) =
            conn.on_sabm_while_connected(&mut ctx, &inbound_u_frame(UnnumberedKind::Sabm, true));

        // All sequence numbers reset to zero.
        assert_eq!(reset.vs.value(), 0);
        assert_eq!(reset.vr.value(), 0);
        assert_eq!(reset.va.value(), 0);

        // UA sent.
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

        // Error F indication.
        assert!(outputs.contains(&Output::Indication(Indication::Error {
            code: ErrorCode::F,
        })));
    }

    // --- TimerRecovery ---

    #[test]
    fn timer_recovery_t1_sends_enquiry() {
        let ctx = test_ctx();
        let conn = Connected::initial(Modulus::Mod8, RejectMode::Rej);
        let tr = TimerRecovery { inner: conn };
        let result = tr.on_t1_expired(&ctx);

        let TimerRecoveryT1Result::Retry(next, outputs) = result else {
            panic!("expected Retry");
        };
        assert_eq!(next.inner.retry_count, 1);

        // RR P=1 enquiry (command).
        let Output::Transmit(ref rr) = outputs[0] else {
            panic!("expected Transmit");
        };
        assert!(rr.dst.c_or_h); // command
        assert_eq!(
            rr.control,
            ControlField::S {
                kind: SupervisoryKind::Rr,
                nr: Seq::zero(Modulus::Mod8),
                poll_final: true,
            }
        );

        // T1 restarted.
        assert!(outputs.contains(&Output::Timer(TimerControl::Start(
            TimerId::T1,
            ctx.params.ack_timeout,
        ))));
    }

    #[test]
    fn timer_recovery_t1_gives_up() {
        let ctx = test_ctx();
        let mut conn = Connected::initial(Modulus::Mod8, RejectMode::Rej);
        conn.retry_count = ctx.params.max_retries;
        let tr = TimerRecovery { inner: conn };
        let result = tr.on_t1_expired(&ctx);

        let TimerRecoveryT1Result::GiveUp(next, outputs) = result else {
            panic!("expected GiveUp");
        };
        assert_eq!(next, Disconnected);
        assert_eq!(
            outputs[0],
            Output::Indication(Indication::Error { code: ErrorCode::I })
        );
    }

    #[test]
    fn timer_recovery_final_response_recovers() {
        let ctx = test_ctx();
        let mut conn = Connected::initial(Modulus::Mod8, RejectMode::Rej);

        // Send a frame so V(S)=1, V(A)=0.
        let _ = conn.on_data_request(&ctx, Bytes::from_static(b"test"));

        let tr = TimerRecovery { inner: conn };

        // RR F=1 with N(R)=1 — acks our frame, recovery complete.
        let rr_response = Frame {
            dst: WireId::new(station::Id::try_from("NJ7P").unwrap(), false),
            src: WireId::new(station::Id::try_from("N7LEM").unwrap(), true),
            digipeaters: vec![],
            control: ControlField::S {
                kind: SupervisoryKind::Rr,
                nr: Seq::new(1, Modulus::Mod8).unwrap(),
                poll_final: true,
            },
            pid: None,
            info: Bytes::new(),
        };

        let (connected, outputs) = tr.on_final_response(&ctx, &rr_response);
        assert_eq!(connected.va.value(), 1);
        assert_eq!(connected.retry_count, 0);
        // T1 stopped since all acked.
        assert!(outputs.contains(&Output::Timer(TimerControl::Stop(TimerId::T1))));
    }

    #[test]
    fn timer_recovery_delegates_i_frame() {
        let ctx = test_ctx();
        let conn = Connected::initial(Modulus::Mod8, RejectMode::Rej);
        let mut tr = TimerRecovery { inner: conn };

        let outputs = tr.on_i_frame(&ctx, &inbound_i_frame(0, 0, b"during_recovery"));

        // Data delivered.
        assert!(outputs.contains(&Output::Indication(Indication::Data {
            data: Bytes::from_static(b"during_recovery"),
        })));
        // V(R) advanced.
        assert_eq!(tr.inner.vr.value(), 1);
    }

    // --- XID integration ---

    #[test]
    fn xid_response_negotiates_params() {
        let mut ctx = test_ctx();
        ctx.params.modulus = Modulus::Mod128;
        ctx.params.window_size = 7;
        let mut conn = Connected::initial(Modulus::Mod128, RejectMode::Rej);
        conn.xid_pending = true;

        // Peer XID response with smaller window.
        let mut peer_xid = super::super::xid::XidParams::from_params(&ctx.params);
        peer_xid.window_size_rx = 2;
        let xid_info = peer_xid.encode();

        let mut xid_frame = inbound_u_frame(UnnumberedKind::Xid, false);
        xid_frame.info = Bytes::from(xid_info);

        let outputs = conn.on_xid_response(&mut ctx, &xid_frame);

        assert!(!conn.xid_pending);
        assert_eq!(ctx.params.window_size, 2); // Negotiated to peer's smaller value.
        assert!(outputs.contains(&Output::Timer(TimerControl::Stop(TimerId::T1))));
    }

    #[test]
    fn frmr_falls_back_to_v20() {
        let mut ctx = test_ctx();
        ctx.params.modulus = Modulus::Mod128;
        let mut conn = Connected::initial(Modulus::Mod128, RejectMode::Rej);
        conn.xid_pending = true;

        let outputs = conn.on_frmr(&mut ctx);

        assert!(!conn.xid_pending);
        assert_eq!(ctx.params.modulus, Modulus::Mod8);
        assert_eq!(conn.modulus, Modulus::Mod8);
        assert!(outputs.contains(&Output::Timer(TimerControl::Stop(TimerId::T1))));
    }

    #[test]
    fn frmr_ignored_when_no_xid_pending() {
        let mut ctx = test_ctx();
        let mut conn = Connected::initial(Modulus::Mod8, RejectMode::Rej);

        let outputs = conn.on_frmr(&mut ctx);
        assert!(outputs.is_empty());
    }
}

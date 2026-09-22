//! AX.25 data-link state machine.
//!
//! Each protocol state is a distinct Rust type; transition methods consume
//! the current state and produce the next, making invalid transitions a
//! compile-time error.
//!
//! Design: [architecture](../../../docs/design/ax25-netrom-architecture.md)

use std::fmt;
use std::marker::PhantomData;
use std::num::{NonZeroU8, NonZeroU16, NonZeroU32};
use std::time::Duration;

use super::{
    CommandResponse, ControlField, Final, Frame, Modulus, Poll, Seq, SupervisoryKind,
    UnnumberedKind,
};
use crate::station;
use bytes::Bytes;

// ---------------------------------------------------------------------------
// RejectMode
// ---------------------------------------------------------------------------

/// How a link handles out-of-sequence I-frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum RejectMode {
    /// Implicit reject: REJ on sequence error (v2.0 default).
    Rej,
    /// Selective reject: SREJ for specific missing frames (v2.2 option).
    Srej,
}

// ---------------------------------------------------------------------------
// TimerId
// ---------------------------------------------------------------------------

/// The three AX.25 data-link timers, and the frame lifetime guard's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TimerId {
    /// T1: outstanding I-frame or P-bit acknowledgment.
    T1,
    /// T2: response delay (delayed acknowledgment).
    T2,
    /// T3: idle link supervision.
    T3,
    /// The frame lifetime: turns the epochs of acknowledgments the
    /// lifetime guard counts (ukza-ekp).
    Lifetime,
}

impl TimerId {
    /// The timer's name, as logs and metrics say it.
    pub fn name(self) -> &'static str {
        match self {
            Self::T1 => "T1",
            Self::T2 => "T2",
            Self::T3 => "T3",
            Self::Lifetime => "lifetime",
        }
    }
}

impl fmt::Display for TimerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

// ---------------------------------------------------------------------------
// ErrorCode
// ---------------------------------------------------------------------------

/// AX.25 data-link error codes (Appendix C4, spec p.86).
///
/// Single-letter codes A–V are standard AX.25 nomenclature.
/// All codes defined by the spec are represented; not all are
/// currently raised — see doc comments on each variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
pub enum ErrorCode {
    /// F=1 received but P=1 not outstanding.
    #[error("A: F=1 received but P=1 not outstanding")]
    A,
    /// Unexpected DM with F=1 in states 3, 4, or 5.
    #[error("B: unexpected DM with F=1")]
    B,
    /// Unexpected UA in states 3, 4, or 5.
    #[error("C: unexpected UA")]
    C,
    /// UA received without F=1 when SABM or DISC was sent P=1.
    #[error("D: UA without outstanding P=1")]
    D,
    /// DM received in states 3, 4, or 5.
    #[error("E: DM in connected state")]
    E,
    /// Data link reset: SABM received in states 3, 4, or 5.
    #[error("F: data link reset (SABM(E) while connected)")]
    F,
    /// Connection timed out.
    #[error("G: connection timed out")]
    G,
    /// Disconnect timed out.
    #[error("H: disconnect timed out")]
    H,
    /// N2 timeouts: unacknowledged data.
    #[error("I: N2 timeouts, unacknowledged data")]
    I,
    /// N(R) sequence error.
    #[error("J: N(R) sequence error")]
    J,
    /// FRMR received.
    #[error("K: FRMR received")]
    K,
    /// Control field invalid or not implemented.
    #[error("L: control field invalid or not implemented")]
    L,
    /// Information field in U- or S-type frame.
    ///
    /// Not currently raised — lenient for interop (LinBPQ and
    /// Direwolf also ignore this condition).
    #[error("M: info field in U- or S-frame")]
    M,
    /// Length of frame incorrect for frame type.
    ///
    /// Not currently raised — lenient for interop.
    #[error("N: frame length incorrect for type")]
    N,
    /// I-frame exceeded maximum allowed length (N1).
    #[error("O: I-frame exceeded max length")]
    O,
    /// N(S) out of the window.
    #[error("P: N(S) out of the window")]
    P,
    /// UI response received, or UI command with P=1.
    ///
    /// Not currently raised — lenient for interop.
    #[error("Q: UI response or UI command P=1")]
    Q,
    /// UI frame exceeded maximum allowed length.
    ///
    /// Not currently raised — lenient for interop.
    #[error("R: UI frame exceeded max length")]
    R,
    /// I response received (I-frame should be a command).
    ///
    /// Not currently raised — lenient for interop.
    #[error("S: I response received")]
    S,
    /// N2 timeouts: no response to enquiry.
    #[error("T: N2 timeouts, no response to enquiry")]
    T,
    /// N2 timeouts: extended peer busy condition.
    #[error("U: N2 timeouts, extended peer busy")]
    U,
    /// No DL machines available to establish connection.
    #[error("V: no DL machines available")]
    V,
}

/// What a terminal error means for the link it ended.
///
/// Every error that ends a link ends it in one of these two ways, so
/// whoever is told the link is gone can say why without a guess.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fatal {
    /// N2 expiries: the peer answered nothing (G, H, I, T, U).
    RetriesExhausted,
    /// No DL machine to give the connection (V).
    NoMachine,
}

impl ErrorCode {
    /// How this error ends the link, if it ends it.
    ///
    /// The errors that do (G, H, I, T, U, V) accompany transitions to
    /// Disconnected state.  All other errors are recoverable within
    /// a connected link.
    pub fn fatal(&self) -> Option<Fatal> {
        match self {
            Self::G | Self::H | Self::I | Self::T | Self::U => Some(Fatal::RetriesExhausted),
            Self::V => Some(Fatal::NoMachine),
            _ => None,
        }
    }

    /// True if this error means the link is dead and should be torn down.
    pub fn is_terminal(&self) -> bool {
        self.fatal().is_some()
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
    /// DL-UNIT-DATA Indication: received UI frame payload.
    UnitData { data: Bytes },
    /// What the peer sent that the session had not taken when the link
    /// went.  The receive window is dropped with the state, so a
    /// teardown hands out what is left in it rather than losing it
    /// (ukza-6tc.6).
    Data { pid: super::Pid, data: Bytes },
    /// DL-ERROR Indication: protocol error occurred.
    Error { code: ErrorCode },
    /// DL-DATA Request rejected: window full or peer busy.
    /// Returns the piece to the caller, PID and all, to offer again.
    DataRequestRejected { pid: super::Pid, data: Bytes },
    /// The peer sent a SABME this link will not take, and was
    /// answered DM.  Where the link was up it is down: the peer
    /// asked to continue in a version this link does not speak.
    ConnectRefused,
}

impl Indication {
    /// True if this indication signals the link has been torn down.
    ///
    /// Terminal indications: Disconnect, DisconnectConfirm, and errors
    /// with terminal codes (G, H, I).
    pub fn is_terminal(&self) -> bool {
        match self {
            Self::Disconnect { .. } | Self::DisconnectConfirm | Self::ConnectRefused => true,
            Self::Error { code } => code.is_terminal(),
            _ => false,
        }
    }
}

// ---------------------------------------------------------------------------
// Effects
// ---------------------------------------------------------------------------

/// Timer actions from a state machine transition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Timers {
    /// No timer changes.
    None,
    /// A single timer operation.
    One(TimerControl),
    /// Two timer operations (e.g., stop T1 + start T3).
    Two(TimerControl, TimerControl),
}

/// Where a round trip the link is timing begins and ends.
///
/// The link keeps no clock: it says when it puts something on the
/// air whose answer will measure the channel, and when that answer
/// comes, and whoever drives it stamps the two and hands
/// [`LinkContext::measured`] the difference.  Karn's rule is the
/// link's to keep, since only it knows what went out twice: a frame
/// or enquiry sent again is `Discard`ed, and its answer measures
/// nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RoundTrip {
    /// Nothing to time, and nothing timed.
    #[default]
    None,
    /// A fresh frame or enquiry went out: stamp now.
    Begin,
    /// Its answer came: the time since the stamp, plus `allowance`,
    /// is a sample of what T1 must cover.  An enquiry is a short
    /// frame answered at once, so its allowance is a longest data
    /// frame's air time and the response delay a peer may take; a
    /// data frame's acknowledgment already covers both.
    End {
        /// What the sample is short of a data frame's round trip.
        allowance: Duration,
    },
    /// What was being timed went out again, or ran out of time:
    /// nothing that comes back for it can be told apart.
    Discard,
}

impl RoundTrip {
    /// This, unless it is nothing, in which case `other`: what an
    /// acknowledgment ended comes before what the same frame then did.
    fn or(self, other: Self) -> Self {
        match self {
            Self::None => other,
            ended => ended,
        }
    }
}

/// Structured effects from a state machine transition.
///
/// Each transition says what to transmit, up to two timer operations,
/// and what the upper layer is told.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use = "ignoring effects loses transmissions and timer updates"]
pub struct Effects {
    /// The frames to put on the air, in order.
    ///
    /// Empty is not the same as nothing to send: a link under a DAMA
    /// master has frames in its window it may not send until polled,
    /// and [`Link::holding`](super::link::Link::holding) is what says so.
    pub transmit: Vec<Frame>,
    /// Timer start/stop/restart operations.
    pub timers: Timers,
    /// What the upper layer is told, in order.
    pub indications: Vec<Indication>,
    /// Where a round trip the link is timing begins or ends.
    pub round_trip: RoundTrip,
}

impl Effects {
    /// Empty effects — nothing to transmit, no timer changes, nothing
    /// told.
    pub const EMPTY: Self = Self {
        transmit: Vec::new(),
        timers: Timers::None,
        indications: Vec::new(),
        round_trip: RoundTrip::None,
    };
}

// ---------------------------------------------------------------------------
// NegotiatedParams
// ---------------------------------------------------------------------------

/// Validated window size (k): 1..=max_window for the modulus.
///
/// Guarantees non-zero and within the modulus limit at construction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowSize(u8);

impl WindowSize {
    /// Create a validated window size.  Returns `None` if `value` is
    /// 0 or exceeds the modulus limit.
    pub const fn new(value: u8, modulus: Modulus) -> Option<Self> {
        if value == 0 || value > modulus.max_window() {
            None
        } else {
            Some(Self(value))
        }
    }

    /// The minimum valid window size (1) for any modulus.
    pub fn one() -> Self {
        Self(1)
    }

    /// The raw window size value.
    pub fn get(self) -> u8 {
        self.0
    }
}

/// The parameters a port's links start from, as the operator set
/// them: what [`NegotiatedParams`] is before any XID exchange moves
/// it.  The defaults are AX.25 v2.0's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Configured {
    /// k: the window a link starts at, within modulo 8.
    pub window_size: WindowSize,
    /// N1: maximum I-field length in octets.
    pub max_info_len: NonZeroU16,
    /// T1: outstanding I-frame or P-bit timeout.
    pub t1: Duration,
    /// T2: response delay timer.
    pub t2: Duration,
    /// T3: inactive link timer.
    pub t3: Duration,
    /// N2: maximum retransmission count.
    pub n2: NonZeroU8,
    /// How many times an unanswered XID command goes again before the
    /// station is taken for v2.0 and the connection made with SABM.
    pub xid_retries: u8,
}

impl Default for Configured {
    fn default() -> Self {
        Self {
            window_size: WindowSize::new(4, Modulus::Mod8).expect("four is a window at modulo 8"),
            max_info_len: NonZeroU16::new(256).expect("two hundred and fifty-six"),
            t1: Duration::from_millis(3000),
            t2: Duration::from_millis(500),
            t3: Duration::from_secs(180),
            n2: NonZeroU8::new(10).expect("ten"),
            xid_retries: NegotiatedParams::DEFAULT_XID_MAX_RETRIES,
        }
    }
}

impl From<Configured> for NegotiatedParams {
    /// A link starts at modulo 8 with REJ recovery and no compression;
    /// version negotiation and XID move it from there.
    fn from(configured: Configured) -> Self {
        Self {
            modulus: Modulus::Mod8,
            window_size: configured.window_size,
            max_info_len: configured.max_info_len.get(),
            ack_timeout: configured.t1,
            resp_delay: configured.t2,
            idle_timeout: configured.t3,
            max_retries: configured.n2.get(),
            xid_max_retries: configured.xid_retries,
            reject_mode: RejectMode::Rej,
            compression: false,
        }
    }
}

/// Parameters governing a data-link connection.
///
/// Begin at v2.0 defaults; updated by XID negotiation in v2.2 mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NegotiatedParams {
    /// Sequence number modulus (8 or 128).
    pub(crate) modulus: Modulus,
    /// k: maximum outstanding I-frames (window size).
    pub(crate) window_size: WindowSize,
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
    /// Maximum SABME retries before falling back to SABM.
    ///
    /// After this many unanswered XID commands, a station that
    /// answers none is taken for v2.0 and the connection is made with
    /// SABM.  Section 6.3.2 has no timeout in it; this is what a
    /// station that says nothing at all costs.
    pub(crate) xid_max_retries: u8,
    /// Reject recovery mode.
    pub(crate) reject_mode: RejectMode,
    /// Whether both sides agreed to use data compression.
    pub(crate) compression: bool,
}

impl NegotiatedParams {
    /// Default SABME retry limit before falling back to SABM.
    /// How many times an unanswered XID goes again.
    ///
    /// One, not the three a SABM(E) fallback used to take.  Section
    /// 6.3.2 gives the negotiation no retry count, and what asking
    /// costs falls on the station that answers none -- LinBPQ ignores an
    /// XID for a station it already holds a link with, which is every
    /// node it exchanges NET/ROM with (ukza-7fy.23).  A lost XID costs
    /// the capability, not the call: the connection is still made, at
    /// modulo 8.
    pub(crate) const DEFAULT_XID_MAX_RETRIES: u8 = 1;

    /// The most information one frame may hold under these
    /// parameters, which is what a UI frame on the port keeps to as
    /// much as an I-frame on a link does.
    pub fn max_info_len(&self) -> u16 {
        self.max_info_len
    }

    /// What a negotiation settled, with this station's own response
    /// delay (T2), idle timeout (T3) and XID retry count: XID has no
    /// field for any of them, so neither an answer nor the default set
    /// a silent peer is taken to have can say otherwise (ukza-buu).
    pub(crate) fn settled(&self, agreed: NegotiatedParams) -> NegotiatedParams {
        NegotiatedParams {
            resp_delay: self.resp_delay,
            idle_timeout: self.idle_timeout,
            xid_max_retries: self.xid_max_retries,
            ..agreed
        }
    }

    /// Default parameters for AX.25 v2.0 operation.
    pub fn v2_0_defaults() -> Self {
        Self::from(Configured::default())
    }

    /// The default parameters of a link at `modulus`: the v2.0 values,
    /// with the window the specification gives that modulus.
    ///
    /// What a v2.2 link runs with when the XID exchange comes to
    /// nothing.  The peer took SABME, so it is at modulo 128 whatever
    /// it makes of XID; the modulus is not the exchange's to lose.
    pub(crate) fn defaults_at(modulus: Modulus) -> Self {
        let window_size = match modulus {
            Modulus::Mod8 => WindowSize::new(4, Modulus::Mod8),
            Modulus::Mod128 => WindowSize::new(32, Modulus::Mod128),
        };
        Self {
            modulus,
            window_size: window_size.expect("the specification's default window fits its modulus"),
            ..Self::v2_0_defaults()
        }
    }

    /// Create a fresh `Windows` pair matching these parameters.
    /// The same parameters with compression agreed or not, as XID
    /// would leave them; for tests of what sits above the link.
    pub fn with_compression(mut self, compression: bool) -> Self {
        self.compression = compression;
        self
    }
}

// ---------------------------------------------------------------------------
// State types
// ---------------------------------------------------------------------------

/// State 0: no connection exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Disconnected;

/// XID sent, awaiting the response that says what the peer can do.
///
/// The 2017 revision of section 6.3.2: "Parameter negotiation occurs
/// only before the connection is made.  It is accomplished by sending
/// the XID command frame and receiving the XID response frame...  The
/// receipt of an XID response from the other station establishes that
/// both stations are using AX.25 version 2.2 or higher."  Nothing is
/// committed to here: no SABM(E) is out, so there is no request a
/// stale answer could complete and no second modulus for one to
/// choose between.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XidSent {
    /// XID commands sent so far.
    pub(crate) retry_count: u8,
}

/// What a SABM or a SABME asks for: the modulus a UA to it brings
/// the link up at.
pub trait Asked: Copy + std::fmt::Debug + PartialEq + Eq {
    /// The command sent, and sent again on T1.
    const KIND: UnnumberedKind;
    /// The modulus a UA to it is acceptance of.
    const MODULUS: Modulus;
}

/// A SABM: modulo 8.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sabm;

impl Asked for Sabm {
    const KIND: UnnumberedKind = UnnumberedKind::Sabm;
    const MODULUS: Modulus = Modulus::Mod8;
}

/// A SABME: modulo 128, by 4.3.3.2.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sabme;

impl Asked for Sabme {
    const KIND: UnnumberedKind = UnnumberedKind::Sabme;
    const MODULUS: Modulus = Modulus::Mod128;
}

/// State 5: a SABM or a SABME sent, awaiting UA or DM.
///
/// A link that comes up from here runs at the modulus the command
/// asked for.  There is no field saying which: the type is what says
/// it, and a UA answering a SABM cannot be read as agreement to
/// anything else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asking<M: Asked> {
    /// Connection attempts so far.
    pub(crate) retry_count: u8,
    pub(crate) asked: PhantomData<M>,
}

/// SABM sent, awaiting UA or DM: modulo 8 when it comes up.
pub(crate) type SabmSent = Asking<Sabm>;

/// SABME sent, awaiting UA or DM: modulo 128 when it comes up.
pub(crate) type SabmeSent = Asking<Sabme>;

/// State 2: DISC sent, awaiting UA or DM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwaitingRelease {
    /// Disconnect attempts so far.
    pub(crate) retry_count: u8,
}

/// Flow control sub-state within Connected.
///
/// Determines frame generation behavior: which directions can
/// send data and what supervisory responses are produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FlowState {
    /// Normal operation — both directions open.
    Ready,
    /// Our receiver is full, we sent RNR.  We owe the peer an RR
    /// when space opens (via `take_rx_data`).
    RxBusy,
    /// Peer sent us RNR — we cannot transmit I-frames.
    TxBusy,
    /// Both directions blocked.
    BothBusy,
}

impl FlowState {
    /// True if we have sent RNR (our receiver is busy).
    pub(crate) fn rx_busy(self) -> bool {
        matches!(self, Self::RxBusy | Self::BothBusy)
    }

    /// True if the peer has sent RNR (we cannot transmit).
    pub(crate) fn tx_busy(self) -> bool {
        matches!(self, Self::TxBusy | Self::BothBusy)
    }

    /// Transition: we sent RNR (receiver full).
    pub(crate) fn set_rx_busy(self) -> Self {
        match self {
            Self::Ready => Self::RxBusy,
            Self::TxBusy => Self::BothBusy,
            other => other, // already rx-busy
        }
    }

    /// Transition: we cleared RNR (space opened, sending RR).
    pub(crate) fn clear_rx_busy(self) -> Self {
        match self {
            Self::RxBusy => Self::Ready,
            Self::BothBusy => Self::TxBusy,
            other => other, // already not rx-busy
        }
    }

    /// Transition: peer sent RNR.
    pub(crate) fn set_tx_busy(self) -> Self {
        match self {
            Self::Ready => Self::TxBusy,
            Self::RxBusy => Self::BothBusy,
            other => other, // already tx-busy
        }
    }

    /// Transition: peer sent RR (cleared their busy).
    pub(crate) fn clear_tx_busy(self) -> Self {
        match self {
            Self::TxBusy => Self::Ready,
            Self::BothBusy => Self::RxBusy,
            other => other, // already not tx-busy
        }
    }
}

/// Protocol I/O windows: what has been sent and not acknowledged, and
/// what has arrived and not been taken.  Symmetric pair.
///
/// Held by [`Connected`], and so by [`TimerRecovery`], which are the
/// only states either can be non-empty in.  Boxed there, so a state
/// that is consumed and produced moves one word.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Windows {
    /// Receive-side resequencing buffer for I-frames.
    pub(crate) rx: super::recv_window::ReceiveWindow,
    /// Transmit window — pending I-frame ring buffer + output queue.
    pub(crate) tx: super::tx_window::TransmitWindow,
}

impl Windows {
    /// Create new windows for a fresh connection.
    pub fn new(window_size: WindowSize, modulus: Modulus) -> Self {
        Self {
            rx: super::recv_window::ReceiveWindow::new(window_size.get(), Seq::zero(modulus)),
            tx: super::tx_window::TransmitWindow::new(window_size.get(), modulus),
        }
    }

    /// On a port with a frame lifetime, the transmit window counts
    /// what it has acknowledged within one (ukza-ekp).
    pub(crate) fn guard_lifetime(&mut self, ctx: &LinkContext) {
        if ctx.frame_lifetime.is_some() {
            self.tx.guard_lifetime();
        }
    }

    /// Reset windows for parameter renegotiation (XID).
    pub fn reset(&mut self, window_size: WindowSize, modulus: Modulus) {
        *self = Self::new(window_size, modulus);
    }

    /// I frames sent and not yet acknowledged by the peer.
    ///
    /// What a DISC would discard: a link that comes down with frames
    /// outstanding loses them, since the peer never said it had them.
    pub fn outstanding(&self) -> u8 {
        self.tx.outstanding()
    }

    /// True while nothing sequenced has passed either way and nothing
    /// waits to go out.
    ///
    /// New windows start V(S) and V(R) over and drop what is queued,
    /// so this is the one state in which replacing them loses nothing.
    pub(crate) fn untouched(&self) -> bool {
        self.tx.untouched() && self.rx.vr() == Seq::zero(self.rx.vr().modulus())
    }
}

/// State 3: active data transfer.
///
/// Holds the I/O windows, which exist for exactly as long as this
/// state and [`TimerRecovery`] do: boxed, so that consume-and-produce
/// moves one word rather than the windows themselves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Connected {
    /// What has been sent and not acknowledged, and what has arrived
    /// and not been taken.
    pub(crate) windows: Box<Windows>,
    /// Reject recovery mode.
    pub(crate) reject_mode: RejectMode,
    /// Flow control sub-state.
    pub(crate) flow: FlowState,
    /// The peer is owed N(R) for what the session has taken.  T2 sends
    /// it, unless a frame with N(R) goes out first.
    pub(crate) ack_pending: bool,
    /// REJ has been sent, awaiting retransmission.
    pub(crate) reject_exception: bool,
    /// Retransmission attempt count.
    pub(crate) retry_count: u8,
    /// REJ-driven retransmits in a row with nothing acknowledged
    /// since, bounded by N2 as T1 expiries are.
    pub(crate) rejects: u8,
    /// What is being timed for T1, while something is: the first
    /// frame out, or an enquiry.
    pub(crate) timed: Option<Timed>,
}

/// What a link times a round trip of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Timed {
    /// A data frame, whose acknowledgment covers everything T1 must.
    Frame,
    /// An enquiry, answered at once, whose answer is short of that
    /// by a data frame's allowance.
    Poll,
}

// In-state operations use `&mut self` rather than consume-and-produce because
// the state type does not change.  State-changing transitions (disc, sabm
// received, t1 expiry) consume self and return the new state type.
impl Connected {
    /// Initial Connected state: all sequences zero, all flags clear,
    /// and windows sized to what was negotiated.
    pub(crate) fn initial(
        modulus: Modulus,
        reject_mode: RejectMode,
        window_size: WindowSize,
    ) -> Self {
        Self {
            windows: Box::new(Windows::new(window_size, modulus)),
            reject_mode,
            flow: FlowState::Ready,
            ack_pending: false,
            reject_exception: false,
            retry_count: 0,
            rejects: 0,
            timed: None,
        }
    }

    /// Drain all frames from the transmit window for transmission.
    #[cfg(test)]
    pub(crate) fn take_frames(&mut self) -> Vec<Frame> {
        self.windows.tx.take_frames()
    }

    /// Operational modulus.
    pub(crate) fn modulus(&self) -> Modulus {
        self.windows.rx.vr().modulus()
    }

    /// V(S): next sequence number to assign (delegates to tx_window).
    pub(crate) fn vs(&self) -> Seq {
        self.windows.tx.vs()
    }

    /// V(A): oldest unacknowledged sequence number (delegates to tx_window).
    pub(crate) fn va(&self) -> Seq {
        self.windows.tx.va()
    }

    /// Apply negotiated parameters after XID exchange or FRMR fallback.
    ///
    /// Resets windows unconditionally via `Windows::reset`.
    pub(crate) fn apply_negotiated_params(&mut self, ctx: &LinkContext) {
        self.windows
            .reset(ctx.params.window_size, ctx.params.modulus);
        self.windows.guard_lifetime(ctx);
        self.reject_mode = ctx.params.reject_mode;
    }

    // ---------------------------------------------------------------
    // Flow control transitions — each produces the correct Effects.
    // ---------------------------------------------------------------

    /// Transition to RxBusy: our receiver is full, send RNR.  RNR
    /// names N(R), so nothing is owed after it.
    fn enter_rx_busy(&mut self, ctx: &LinkContext) -> Effects {
        self.flow = self.flow.set_rx_busy();
        self.windows
            .tx
            .push(response_s(ctx, SupervisoryKind::Rnr, self.windows.rx.vr()));
        self.ack_pending = false;
        Effects {
            transmit: Vec::new(),
            ..Effects::EMPTY
        }
    }

    /// Transition: peer sent RNR — we cannot transmit.
    fn enter_tx_busy(&mut self) {
        self.flow = self.flow.set_tx_busy();
    }

    /// Transition: peer sent RR or REJ — we can transmit again.
    fn exit_tx_busy(&mut self) {
        self.flow = self.flow.clear_tx_busy();
    }

    /// The PID of the next deliverable frame, if there is one, so the
    /// caller can take it only when whoever it is for has room.
    pub fn next_rx_pid(&self) -> Option<super::Pid> {
        self.windows.rx.peek_pid()
    }

    /// Consume the next deliverable frame for the session.
    ///
    /// Returns `Some((pid, data, effects))` if the head slot is occupied.
    /// Advances V(R).  The caller (or a compression layer above) interprets
    /// the PID to handle compressed batches.
    ///
    /// The frame was acknowledged when it arrived, so taking it says
    /// nothing to the peer -- except where the buffer was full and
    /// this made room, which is the RNR withdrawn: an RR at the same
    /// N(R) tells the peer it may send again.
    pub fn take_rx_data(&mut self, ctx: &LinkContext) -> Option<(super::Pid, Bytes, Effects)> {
        let (pid, data) = self.windows.rx.take_next()?;

        let transmit = if self.flow.rx_busy() && !self.windows.rx.is_full() {
            self.flow = self.flow.clear_rx_busy();
            self.windows
                .tx
                .push(response_s(ctx, SupervisoryKind::Rr, self.windows.rx.vr()));
            self.ack_pending = false;
            self.windows.tx.take_frames()
        } else {
            Vec::new()
        };

        Some((
            pid,
            data,
            Effects {
                transmit,
                ..Effects::EMPTY
            },
        ))
    }

    /// What the session has not taken, in order, as the indications a
    /// teardown hands out.
    ///
    /// Empty on a link the session has kept up with, which is the
    /// usual case: the link thread takes each frame as it arrives.
    pub(crate) fn undelivered(&mut self) -> Vec<Indication> {
        std::iter::from_fn(|| self.windows.rx.take_next())
            .map(|(pid, data)| Indication::Data { pid, data })
            .collect()
    }

    /// Whether SREJ mode is enabled for this link.
    #[cfg(test)]
    pub(crate) fn srej_enabled(&self) -> bool {
        self.reject_mode == RejectMode::Srej
    }

    /// Advance V(A) to `nr` and drain acknowledged frames.
    ///
    /// The pending queue is contiguous by construction — entry `i`
    /// has N(S) = `va.advance(i)`.  The drain count is exact.
    /// Take the acknowledgment up to `nr`.  The first frame out is
    /// the one being timed, so an acknowledgment that moves V(A) ends
    /// its round trip.
    fn acknowledge_up_to(&mut self, nr: Seq) -> RoundTrip {
        let advanced = nr != self.va();
        if advanced {
            // A frame got through in sequence: not a REJ storm.
            self.rejects = 0;
        }
        self.windows.tx.acknowledge_up_to(nr);
        self.retry_count = 0;
        if advanced && self.timed == Some(Timed::Frame) {
            self.timed = None;
            return RoundTrip::End {
                allowance: Duration::ZERO,
            };
        }
        RoundTrip::None
    }

    /// What was being timed goes out again: Karn's rule discards it,
    /// an answer being to either copy.
    fn sent_again(&mut self) -> RoundTrip {
        match self.timed.take() {
            Some(_) => RoundTrip::Discard,
            None => RoundTrip::None,
        }
    }

    /// The lifetime timer expired: the acknowledgments the guard
    /// counts move an epoch on, and the timer runs on while anything is
    /// outstanding or still counted.
    pub(crate) fn on_lifetime_expired(&mut self, ctx: &LinkContext) -> Effects {
        let timers = match ctx
            .frame_lifetime
            .filter(|_| self.windows.tx.turn_lifetime_epoch())
        {
            Some(lifetime) => Timers::One(TimerControl::Start(TimerId::Lifetime, lifetime)),
            None => Timers::None,
        };
        Effects {
            timers,
            ..Effects::EMPTY
        }
    }

    /// T2 expired — send pending acknowledgment if one is due.
    pub(crate) fn on_t2_expired(&mut self, ctx: &LinkContext) -> Effects {
        if self.ack_pending {
            self.ack_pending = false;
            self.windows.tx.push(Frame::response_s(
                ctx.remote_id,
                ctx.local_id,
                SupervisoryKind::Rr,
                self.windows.rx.vr(),
                Final::NotFinal,
            ));
            return Effects {
                transmit: Vec::new(),
                ..Effects::EMPTY
            };
        }
        Effects::EMPTY
    }

    /// T3 expired — idle supervision.  Send enquiry (RR P=1) to check
    /// if the peer is still alive.  Enters timer recovery.
    pub(crate) fn on_t3_expired(
        mut self,
        ctx: &LinkContext,
    ) -> (super::state::TimerRecovery, Effects) {
        let rr = Frame::command_s(
            ctx.remote_id,
            ctx.local_id,
            SupervisoryKind::Rr,
            self.windows.rx.vr(),
            Poll::Poll,
        );
        self.timed = Some(Timed::Poll);
        self.windows.tx.push(rr);
        let effects = Effects {
            transmit: Vec::new(),
            timers: Timers::Two(
                TimerControl::Stop(TimerId::T3),
                TimerControl::Start(TimerId::T1, ctx.timing.t1()),
            ),
            round_trip: RoundTrip::Begin,
            ..Effects::EMPTY
        };
        (TimerRecovery { inner: self }, effects)
    }

    /// Upper layer requests data transmission.  Returns `Err(data)` if
    /// the send window is full or the peer is busy, giving the data back.
    /// Upper layer requests data transmission.
    ///
    /// The `pid` is passed through to the transmit window and preserved
    /// on retransmission.  Callers above the state machine (compression,
    /// segmentation) set the PID; the state machine does not interpret it.
    ///
    /// Returns `Err(data)` if the send window is full or the peer is busy,
    /// giving the data back for retry.
    pub(crate) fn on_data_request(
        &mut self,
        ctx: &LinkContext,
        pid: super::Pid,
        data: Bytes,
    ) -> Result<Effects, Bytes> {
        // A caller holds its data until the answer settles the window
        // and the I field it may fill.  The station that answered a
        // SABME holds nothing: its own defaults are what a v2.0 link
        // would use, and its XID only asks whether the far end agrees
        // about the modulus, so waiting would cost a round trip on
        // every inbound link, and a T1 where the far end does no XID.
        if self.flow.tx_busy() {
            return Err(data);
        }
        let was_idle = self.windows.tx.outstanding() == 0;
        self.windows
            .tx
            .send(ctx.local_id, ctx.remote_id, self.windows.rx.vr(), pid, data)?;
        self.ack_pending = false;

        // Start T1 if this is the first outstanding frame, and the
        // lifetime timer if it is not running.
        let t1 = TimerControl::Start(TimerId::T1, ctx.timing.t1());
        let lifetime = ctx
            .frame_lifetime
            .filter(|_| self.windows.tx.start_lifetime())
            .map(|lifetime| TimerControl::Start(TimerId::Lifetime, lifetime));
        let timers = match (was_idle, lifetime) {
            (true, Some(lifetime)) => Timers::Two(t1, lifetime),
            (true, None) => Timers::One(t1),
            (false, Some(lifetime)) => Timers::One(lifetime),
            (false, None) => Timers::None,
        };
        let round_trip = if was_idle {
            self.timed = Some(Timed::Frame);
            RoundTrip::Begin
        } else {
            RoundTrip::None
        };
        Ok(Effects {
            transmit: Vec::new(),
            timers,
            round_trip,
            ..Effects::EMPTY
        })
    }

    /// Received a supervisory frame (RR, RNR, REJ, SREJ) from the peer.
    pub(crate) fn on_s_frame(&mut self, ctx: &LinkContext, frame: &Frame) -> Effects {
        let (kind, nr) = match frame.control {
            ControlField::S { kind, nr, .. } => (kind, nr),
            _ => return Effects::EMPTY,
        };

        // Validate and advance V(A), drain acknowledged frames.
        if !nr.in_window(self.va(), self.vs()) {
            return Effects {
                indications: vec![Indication::Error { code: ErrorCode::J }],
                ..Effects::EMPTY
            };
        }
        let ended = self.acknowledge_up_to(nr);

        let out = self.on_s_kind(ctx, kind, nr);
        let out = Effects {
            round_trip: ended.or(out.round_trip),
            ..out
        };
        if is_poll(frame) {
            // An enquiry: answered at once with F set, whatever else
            // the frame did.
            self.answer_poll(ctx);
            return Effects {
                transmit: Vec::new(),
                ..out
            };
        }
        out
    }

    /// The enquiry response: RR, or RNR while we are busy, as a
    /// response with F set at V(R).  It says what any owed
    /// acknowledgment would have, so none is owed.
    fn answer_poll(&mut self, ctx: &LinkContext) {
        let kind = if self.flow.rx_busy() {
            SupervisoryKind::Rnr
        } else {
            SupervisoryKind::Rr
        };
        self.ack_pending = false;
        self.windows.tx.push(Frame::response_s(
            ctx.remote_id,
            ctx.local_id,
            kind,
            self.windows.rx.vr(),
            Final::Final,
        ));
    }

    /// What an S-frame's kind does once its N(R) is taken.
    fn on_s_kind(&mut self, ctx: &LinkContext, kind: SupervisoryKind, nr: Seq) -> Effects {
        match kind {
            SupervisoryKind::Rr => {
                self.exit_tx_busy();
                let timers = if self.va() == self.vs() {
                    Timers::One(TimerControl::Stop(TimerId::T1))
                } else {
                    Timers::None
                };
                Effects {
                    timers,
                    ..Effects::EMPTY
                }
            }
            SupervisoryKind::Rnr => {
                self.enter_tx_busy();
                Effects::EMPTY
            }
            SupervisoryKind::Rej => {
                self.exit_tx_busy();
                self.reject_exception = false;
                // A REJ has the rest sent again at once, which is its
                // point: recovery from one frame lost or out of order
                // without waiting for T1.  A peer that answers every
                // burst with another REJ would have the link retransmit
                // as fast as the channel takes it and never reach N2,
                // which every other recovery path counts toward (Linux
                // net/ax25 had this: linux-netdev/mod-orphan PR 8).  So
                // a REJ counts as a T1 expiry does; past N2 with
                // nothing acknowledged since, the burst waits for T1,
                // and recovery gives up as it always did (ukza-1nl.25).
                if self.rejects >= ctx.params.max_retries {
                    return Effects::EMPTY;
                }
                self.rejects += 1;
                self.windows.tx.retransmit_from(
                    ctx.local_id,
                    ctx.remote_id,
                    self.windows.rx.vr(),
                    nr,
                );
                Effects {
                    transmit: Vec::new(),
                    round_trip: self.sent_again(),
                    ..Effects::EMPTY
                }
            }
            SupervisoryKind::Srej => {
                self.windows.tx.retransmit_one(
                    ctx.local_id,
                    ctx.remote_id,
                    self.windows.rx.vr(),
                    nr,
                );
                Effects {
                    transmit: Vec::new(),
                    round_trip: self.sent_again(),
                    ..Effects::EMPTY
                }
            }
        }
    }

    /// Received an I-frame from the peer.
    ///
    /// Inserts the frame into the receive window and sends the
    /// appropriate protocol response.  Data delivery is NOT through
    /// `Effects` — the session pulls via `recv_window.take_next()`.
    pub(crate) fn on_i_frame(&mut self, ctx: &LinkContext, frame: &Frame) -> Effects {
        let out = self.on_i_content(ctx, frame);
        if is_poll(frame) {
            self.answer_poll(ctx);
            return Effects {
                transmit: Vec::new(),
                ..out
            };
        }
        out
    }

    /// What an I-frame's numbers and text do, before any enquiry it
    /// makes is answered.
    fn on_i_content(&mut self, ctx: &LinkContext, frame: &Frame) -> Effects {
        // Extract sequence numbers from the I-frame control field.
        let (ns, nr) = match frame.control {
            ControlField::I { ns, nr, .. } => (ns, nr),
            _ => return Effects::EMPTY,
        };

        // Error O: I-frame exceeds maximum allowed length.
        if frame.info.len() > ctx.params.max_info_len as usize {
            return Effects {
                indications: vec![Indication::Error { code: ErrorCode::O }],
                ..Effects::EMPTY
            };
        }

        // Process N(R): acknowledge our frames up to N(R).
        if !nr.in_window(self.va(), self.vs()) {
            return Effects {
                indications: vec![Indication::Error { code: ErrorCode::J }],
                ..Effects::EMPTY
            };
        }
        let ended = self.acknowledge_up_to(nr);
        let out = self.on_i_ns(ctx, frame, ns);
        Effects {
            round_trip: ended.or(out.round_trip),
            ..out
        }
    }

    /// What an I-frame's N(S) and text do, its N(R) taken.
    fn on_i_ns(&mut self, ctx: &LinkContext, frame: &Frame, ns: Seq) -> Effects {
        // Check N(S) against the receive window, whose room is
        // measured from what the session has not taken.
        let read = self.windows.rx.read();
        let distance = ns.distance_from(read) as usize;
        let window_size = self.windows.rx.capacity();

        // Window full — cannot accept.  Check before the distance
        // heuristic: with window_size >= modulus/2, the frame just
        // past the window edge is ambiguous (the modulus-distance
        // boundary overlaps the window boundary).
        if self.windows.rx.is_full() {
            return self.enter_rx_busy(ctx);
        }

        // A frame ahead by a is told from one behind by b only while
        // a + b cannot reach the modulus: a legitimate frame is at
        // most k - 1 ahead of V(R) and a stale copy at most k behind,
        // so with k past half the modulus the band [M - k, k) is
        // ambiguous, and filing such a frame as ahead would deliver a
        // stale copy in a later frame's place.  It is treated as out
        // of sequence and answered with REJ, which is right either
        // way: the sender goes back to V(R), and a stale copy's data
        // is acknowledged by the N(R).
        let modulus = self.modulus().value() as usize;
        let ahead = ns.distance_from(self.windows.rx.vr()) as usize;
        if ahead >= modulus - window_size && ahead < window_size {
            if !self.reject_exception {
                self.reject_exception = true;
                self.windows
                    .tx
                    .push(response_s(ctx, SupervisoryKind::Rej, self.windows.rx.vr()));
                return Effects {
                    transmit: Vec::new(),
                    ..Effects::EMPTY
                };
            }
            return Effects::EMPTY;
        }

        if distance >= window_size {
            // Outside the window.  Distinguish below-low (retransmit
            // of already-consumed frame) from above-window.
            if distance >= modulus / 2 {
                // Below the read cursor — already taken.  Reaffirm
                // where we are.
                self.windows
                    .tx
                    .push(response_s(ctx, SupervisoryKind::Rr, self.windows.rx.vr()));
                return Effects {
                    transmit: Vec::new(),
                    ..Effects::EMPTY
                };
            }
            // Above window — peer skipped sequence numbers (Error P).
            // Sequencing error, not flow control.  Trigger reject
            // recovery (REJ per §4.3.2.4), not RxBusy.
            if !self.reject_exception {
                self.reject_exception = true;
                self.windows
                    .tx
                    .push(response_s(ctx, SupervisoryKind::Rej, self.windows.rx.vr()));
                return Effects {
                    transmit: Vec::new(),
                    indications: vec![Indication::Error { code: ErrorCode::P }],
                    ..Effects::EMPTY
                };
            }
            return Effects {
                indications: vec![Indication::Error { code: ErrorCode::P }],
                ..Effects::EMPTY
            };
        }

        // Insert into the window.
        let old_high = self.windows.rx.high();
        // I-frames always have a PID; default to NoLayer3 defensively.
        let pid = frame.pid.unwrap_or(super::Pid::NoLayer3);
        if !self.windows.rx.insert(ns, pid, frame.info.clone()) {
            // Duplicate — slot already occupied.
            return Effects::EMPTY;
        }

        // Received is acknowledged: V(R) has moved, and the peer is
        // owed word of it, which T2 sends unless a frame with N(R)
        // goes out first.  Acknowledging only what the session has
        // read would look, to the peer, exactly like the frame having
        // been lost.
        self.ack_pending = true;

        // Check for gaps requiring reject.
        let out = self.reject_response(ctx, ns, old_high);

        // Nowhere to put another: that is what RNR says, and it is
        // how a session that has stopped reading stops the peer.
        if self.windows.rx.is_full() {
            return self.enter_rx_busy(ctx);
        }

        Effects {
            timers: Timers::One(TimerControl::Restart(TimerId::T2, ctx.params.resp_delay)),
            ..out
        }
    }

    /// Compute reject response after inserting a frame into the window.
    ///
    /// In REJ mode: send REJ(V(R)) if any gap exists and no REJ is
    /// already outstanding.
    ///
    /// In SREJ mode: send SREJ for each sequence in the newly revealed
    /// gap range `old_high..ns` (half-open).  If the gap is large
    /// (more than half the window or > 8), fall back to REJ(V(R)).
    ///
    /// The extent arithmetic is measured from the read cursor, which
    /// is what the buffer is indexed by; V(R) is what the frames it
    /// sends name, since that is the first one missing.
    fn reject_response(&mut self, ctx: &LinkContext, ns: Seq, old_high: Seq) -> Effects {
        let read = self.windows.rx.read();

        match self.reject_mode {
            RejectMode::Rej => {
                if !self.reject_exception && self.windows.rx.has_gap() {
                    self.reject_exception = true;
                    self.windows.tx.push(response_s(
                        ctx,
                        SupervisoryKind::Rej,
                        self.windows.rx.vr(),
                    ));
                    Effects {
                        transmit: Vec::new(),
                        ..Effects::EMPTY
                    }
                } else {
                    Effects::EMPTY
                }
            }
            RejectMode::Srej => {
                // Only SREJ for newly revealed gaps (old_high..ns).
                // If ns didn't extend high, this is a gap-fill — the
                // missing frame was already requested.
                let new_high = ns.next();
                let gap_len = if new_high.distance_from(read) > old_high.distance_from(read) {
                    ns.distance_from(old_high) as usize
                } else {
                    0
                };

                if gap_len == 0 {
                    return Effects::EMPTY;
                }

                // Large gap → fall back to REJ.
                let window_size = self.windows.rx.capacity();
                if gap_len > window_size / 2 || gap_len > 8 {
                    self.reject_exception = true;
                    self.windows.tx.push(response_s(
                        ctx,
                        SupervisoryKind::Rej,
                        self.windows.rx.vr(),
                    ));
                    return Effects {
                        transmit: Vec::new(),
                        ..Effects::EMPTY
                    };
                }

                // Send SREJ for each sequence in the gap range.
                if gap_len == 1 {
                    self.windows
                        .tx
                        .push(response_s(ctx, SupervisoryKind::Srej, old_high));
                } else {
                    for i in 0..gap_len {
                        self.windows.tx.push(response_s(
                            ctx,
                            SupervisoryKind::Srej,
                            old_high.advance(i as u8),
                        ));
                    }
                }
                Effects {
                    transmit: Vec::new(),
                    ..Effects::EMPTY
                }
            }
        }
    }

    /// Upper layer requests disconnect.  Send DISC, start T1.
    ///
    /// The DISC goes in hand rather than through the tx_window
    /// because this method consumes `self` — the Connected state, and
    /// the windows it holds, are dropped for AwaitingRelease.
    pub(crate) fn on_disconnect_request(self, ctx: &LinkContext) -> (AwaitingRelease, Effects) {
        let disc = command_u(ctx, UnnumberedKind::Disc);
        let effects = Effects {
            transmit: vec![disc],
            timers: Timers::Two(
                TimerControl::Stop(TimerId::T3),
                TimerControl::Start(TimerId::T1, ctx.timing.t1()),
            ),
            ..Effects::EMPTY
        };
        (AwaitingRelease { retry_count: 0 }, effects)
    }

    /// The peer's DM while we are connected: it has no link with us,
    /// whatever we thought, so ours is down (error E): T1 and T3 stop
    /// and the session is told.  Nothing is sent; there is nobody to
    /// send it to.
    pub(crate) fn on_peer_dm(self, ctx: &LinkContext) -> (Disconnected, Effects) {
        let effects = Effects {
            timers: Timers::Two(
                TimerControl::Stop(TimerId::T1),
                TimerControl::Stop(TimerId::T3),
            ),
            indications: vec![Indication::Disconnect {
                remote: ctx.remote_id,
            }],
            ..Effects::EMPTY
        };
        (Disconnected, effects)
    }

    /// Peer sends DISC — disconnect.
    ///
    /// The UA goes in hand rather than through the tx_window because
    /// this method consumes `self` — the Connected state, and the
    /// windows it holds, are dropped for Disconnected.
    pub(crate) fn on_disc(mut self, ctx: &LinkContext, frame: &Frame) -> (Disconnected, Effects) {
        let ua = response_u_echoing(ctx, UnnumberedKind::Ua, frame);
        // What the peer sent before it hung up goes first: the window
        // it is in goes with this state.
        let mut indications = self.undelivered();
        indications.push(Indication::Disconnect {
            remote: ctx.remote_id,
        });
        let effects = Effects {
            transmit: vec![ua],
            timers: Timers::Two(
                TimerControl::Stop(TimerId::T1),
                TimerControl::Stop(TimerId::T3),
            ),
            indications,
            round_trip: RoundTrip::None,
        };
        (Disconnected, effects)
    }

    /// SABME received while connected on a link that does not speak
    /// v2.2 — refuse it and come down.
    ///
    /// The peer has asked to continue in a version this link cannot
    /// read, and what it had is gone with the reset it asked for:
    /// DM says so, and the link is disconnected rather than left
    /// pretending.
    pub(crate) fn refuse_connection(
        self,
        ctx: &LinkContext,
        frame: &Frame,
    ) -> (Disconnected, Effects) {
        let dm = response_u_echoing(ctx, UnnumberedKind::Dm, frame);
        let effects = Effects {
            transmit: vec![dm],
            timers: Timers::Two(
                TimerControl::Stop(TimerId::T1),
                TimerControl::Stop(TimerId::T3),
            ),
            indications: vec![Indication::ConnectRefused],
            round_trip: RoundTrip::None,
        };
        (Disconnected, effects)
    }

    /// SABM(E) received while connected: the peer starts the link over
    /// at the modulus it asks for, and the reset is reported (error F).
    pub(crate) fn on_sabm_while_connected(
        self,
        ctx: &mut LinkContext,
        frame: &Frame,
    ) -> (Connected, Effects) {
        let modulus = match frame.control {
            ControlField::U {
                kind: UnnumberedKind::Sabme,
                ..
            } => Modulus::Mod128,
            _ => Modulus::Mod8,
        };
        ctx.params.modulus = modulus;
        let ua = response_u_echoing(ctx, UnnumberedKind::Ua, frame);
        let mut connected = Connected::initial(modulus, RejectMode::Rej, ctx.params.window_size);
        connected.windows.guard_lifetime(ctx);
        connected.windows.tx.push(ua);
        let effects = Effects {
            transmit: Vec::new(),
            timers: Timers::Two(
                TimerControl::Stop(TimerId::T1),
                TimerControl::Start(TimerId::T3, ctx.params.idle_timeout),
            ),
            indications: vec![Indication::Error { code: ErrorCode::F }],
            round_trip: RoundTrip::None,
        };
        (connected, effects)
    }

    /// XID command received: the peer proposes parameters, as the
    /// caller does once its SABME is taken, or as either end may on a
    /// link that is up.  What both proposals agree on is applied here,
    /// and the answer says what was applied, so the peer applies the
    /// same.  The modulus is not reopened: SABM(E) settled it, and a
    /// proposal that disagrees with it, or cannot be read, gets the
    /// defaults at it.
    pub(crate) fn on_xid_command(&mut self, ctx: &mut LinkContext, frame: &Frame) -> Effects {
        let modulus = ctx.params.modulus;
        let our_xid = super::xid::XidParams::from_params(&ctx.params);
        let agreed = match super::xid::XidParams::parse(&frame.info) {
            Ok(peer_xid) => match our_xid.negotiate(&peer_xid) {
                agreed if agreed.modulus == modulus => agreed,
                _ => NegotiatedParams::defaults_at(modulus),
            },
            Err(_) => NegotiatedParams::defaults_at(modulus),
        };
        ctx.params = ctx.params.settled(agreed);
        // Applying them replaces the windows, which starts V(S) and
        // V(R) over and drops what is queued.  That is right for a
        // link coming up and wrong for one that is up, in three ways:
        // our unacknowledged frames go, and the acknowledgment then
        // arrives naming a frame we no longer own; V(R) starts over
        // while the peer goes on numbering from where it was, so every
        // frame it sends after is out of sequence; and anything held
        // for a turn under a DAMA master is dropped.  So the windows
        // are replaced only while they hold nothing to lose
        // (ukza-6tc.4).  What a new frame is built from lives in ctx
        // and takes effect either way.
        //
        // The reject mode is the exception: it holds no sequence state
        // and says how the next S-frame is built, so a peer that has
        // just said it does not read SREJ must be believed at once.
        self.reject_mode = ctx.params.reject_mode;
        if self.windows.untouched() {
            self.apply_negotiated_params(ctx);
        }
        let mut answer = response_u_echoing(ctx, UnnumberedKind::Xid, frame);
        answer.info = Bytes::from(super::xid::XidParams::from_params(&ctx.params).encode());
        Effects {
            transmit: vec![answer],
            ..Effects::EMPTY
        }
    }
}

/// State 4: timer recovery — retransmission after T1 expiry.
///
/// Wraps `Connected`, which it is with the peer being asked: what
/// the peer sent before is still the session's, so the link reaches
/// the `Connected` inside through [`Link::connected`](super::link::Link::connected).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimerRecovery {
    /// The underlying connected state.
    pub(crate) inner: Connected,
}

impl TimerRecovery {
    /// T1 expired — send enquiry (RR P=1) or give up.
    ///
    /// On give-up, distinguishes:
    /// - Error T: no response to enquiry (peer silent)
    /// - Error U: extended peer busy (peer sent RNR, never cleared)
    pub(crate) fn on_t1_expired(mut self, ctx: &LinkContext) -> Retry<Self> {
        if self.inner.retry_count >= ctx.params.max_retries {
            // Distinguish T (no response) from U (extended peer busy).
            let code = if self.inner.flow.tx_busy() {
                ErrorCode::U
            } else {
                ErrorCode::T
            };
            let effects = Effects {
                indications: vec![Indication::Error { code }],
                ..Effects::EMPTY
            };
            return Retry::GiveUp(Disconnected, effects);
        }
        self.inner.retry_count += 1;
        let rr = Frame::command_s(
            ctx.remote_id,
            ctx.local_id,
            SupervisoryKind::Rr,
            self.inner.windows.rx.vr(),
            Poll::Poll,
        );
        let effects = Effects {
            transmit: vec![rr],
            timers: Timers::One(TimerControl::Start(TimerId::T1, ctx.timing.t1())),
            round_trip: self.inner.sent_again(),
            ..Effects::EMPTY
        };
        Retry::Again(self, effects)
    }

    /// Ending in Connected: T1 ran out with something unanswered, and the
    /// enquiry recovery sends is a fresh command, timed.
    pub(crate) fn on_first_t1_expired(mut self, ctx: &LinkContext) -> Retry<Self> {
        self.inner.timed = None;
        match self.on_t1_expired(ctx) {
            Retry::Again(mut recovering, mut effects) => {
                recovering.inner.timed = Some(Timed::Poll);
                effects.round_trip = RoundTrip::Begin;
                Retry::Again(recovering, effects)
            }
            gave_up => gave_up,
        }
    }

    /// RR/RNR response with F=1 — recovery complete, return to Connected.
    pub(crate) fn on_final_response(
        mut self,
        ctx: &LinkContext,
        frame: &Frame,
    ) -> (Connected, Effects) {
        // The enquiry's answer, and the round trip it measures: an
        // enquiry is short and answered at once, so a data frame's
        // allowance is added.
        let round_trip = match self.inner.timed.take() {
            Some(Timed::Poll) => RoundTrip::End {
                allowance: ctx.timing.poll_allowance(ctx.params.resp_delay),
            },
            _ => RoundTrip::None,
        };
        // Process N(R) from the response.
        if let ControlField::S { nr, kind, .. } = frame.control {
            if nr.in_window(self.inner.va(), self.inner.vs()) {
                self.inner.acknowledge_up_to(nr);
            }
            if kind == SupervisoryKind::Rnr {
                self.inner.enter_tx_busy();
            } else {
                self.inner.exit_tx_busy();
            }
        }

        // Everything sent is acknowledged: T1 stops and T3 watches
        // the idle link.  Something is not: it goes again from V(A),
        // as the SDL's "invoke retransmission", and T1 runs on it.
        let all_acknowledged = self.inner.va() == self.inner.vs();
        if all_acknowledged {
            return (
                self.inner,
                Effects {
                    timers: Timers::Two(
                        TimerControl::Stop(TimerId::T1),
                        TimerControl::Start(TimerId::T3, ctx.params.idle_timeout),
                    ),
                    round_trip,
                    ..Effects::EMPTY
                },
            );
        }
        let from = self.inner.va();
        self.inner.windows.tx.retransmit_from(
            ctx.local_id,
            ctx.remote_id,
            self.inner.windows.rx.vr(),
            from,
        );
        (
            self.inner,
            Effects {
                transmit: Vec::new(),
                timers: Timers::Two(
                    TimerControl::Start(TimerId::T1, ctx.timing.t1()),
                    TimerControl::Stop(TimerId::T3),
                ),
                round_trip,
                ..Effects::EMPTY
            },
        )
    }

    /// Received an I-frame during timer recovery — delegate to Connected.
    pub(crate) fn on_i_frame(&mut self, ctx: &LinkContext, frame: &Frame) -> Effects {
        self.inner.on_i_frame(ctx, frame)
    }
}

/// What T1 running out with something unanswered comes to: the same
/// again from state `S`, or, at N2, giving up.
pub enum Retry<S> {
    /// Asked again, and T1 restarted.
    Again(S, Effects),
    /// N2 attempts and no answer.
    GiveUp(Disconnected, Effects),
}

// ---------------------------------------------------------------------------
// LinkContext
// ---------------------------------------------------------------------------

/// Per-link context threaded through transition methods.
///
/// Holds identity and negotiated parameters, separate from protocol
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
    /// How long the link waits: T1, floored by the channel, and a
    /// question's own time.
    pub(crate) timing: super::timer::Timing,
    /// How long the port's medium may hold a copy of a frame, when it
    /// may duplicate or reorder them; `None` on a medium that does
    /// neither.
    pub(crate) frame_lifetime: Option<Duration>,
    /// Whether the link answers to a DAMA master.
    pub(crate) dama: Dama,
    /// Per-peer version override.
    pub(crate) version: Version,
}

impl LinkContext {
    /// Construct a new link context for a peer connection.
    ///
    /// `baud_rate` is the physical link speed (e.g. 1200 for AFSK1200),
    /// which floors T1 so it never expires before a frame could go and
    /// come back.
    pub fn new(
        local_id: station::Id,
        remote_id: station::Id,
        params: NegotiatedParams,
        baud_rate: NonZeroU32,
    ) -> Self {
        // Dest(7) + Src(7) + Control(2) + PID(1) + FCS(2) + Flag(1).
        const AX25_OVERHEAD: u32 = 20;
        let max_frame_octets = params.max_info_len as u32 + AX25_OVERHEAD;
        let timing = super::timer::Timing::new(params.ack_timeout, baud_rate, max_frame_octets);
        Self {
            local_id,
            remote_id,
            params,
            timing,
            frame_lifetime: None,
            dama: Dama::None,
            version: Version::Auto,
        }
    }

    /// A port whose medium may hold a copy of a frame for `lifetime`:
    /// the sender guards its sequence numbers against copies that old
    /// (ukza-ekp).
    pub fn with_frame_lifetime(mut self, lifetime: Duration) -> Self {
        self.frame_lifetime = Some(lifetime);
        self
    }

    /// Set the per-peer version negotiation override.
    /// The modulus the link's sequence numbers run under, and so the
    /// width of its I- and S-frames' control fields.  Set by connection
    /// establishment, which is all U-frames, before any I- or S-frame
    /// can arrive.
    pub fn modulus(&self) -> Modulus {
        self.params.modulus
    }

    /// T1: how long the link waits for an acknowledgment, as the
    /// channel has been answering.
    pub fn t1(&self) -> Duration {
        self.timing.t1()
    }

    /// A round trip measured on this link, allowance included: T1
    /// adapts to it.
    pub fn measured(&mut self, round_trip: Duration) {
        self.timing.measured(round_trip);
    }

    /// The largest I-field the link may send.
    pub fn max_info_len(&self) -> u16 {
        self.params.max_info_len
    }

    /// Whether both sides agreed to compress.
    pub fn compression(&self) -> bool {
        self.params.compression
    }

    /// A link on a port that is a DAMA slave: standard AX.25 until a
    /// master speaks on it (ukza-aqi.23).
    pub fn with_dama_slave(mut self) -> Self {
        self.dama = Dama::Slave;
        self
    }

    /// Whether the link answers to a DAMA master.
    pub fn dama(&self) -> Dama {
        self.dama
    }

    pub fn with_version(mut self, version: Version) -> Self {
        self.version = version;
        self
    }
}

/// Whether a link answers to a DAMA master, which says when it may
/// transmit (ukza-aqi.23).
///
/// In DAMA the master coordinates the channel: a slave sends nothing
/// until it is polled, and then sends its answer, its data and what
/// the master has not acknowledged in that turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Dama {
    /// Standard AX.25: the port is no DAMA slave.
    #[default]
    None,
    /// The port is a DAMA slave, and no master has spoken on this
    /// link: standard AX.25 until one does.
    Slave,
    /// A master speaks on this link: it sends only when polled, and
    /// `unanswered` counts the polls since one acknowledged everything
    /// the link had sent.
    UnderMaster { unanswered: u8 },
}

/// What version of AX.25 a peer is taken to speak, and so how a call
/// to it opens.
///
/// The operator names this per station where they know the answer, and
/// each variant has a real station behind it.  Negotiating costs an
/// exchange and asking the wrong station costs a capability, so the
/// setting is worth having.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Version {
    /// Unknown: negotiate first, and let the answer decide (default).
    #[default]
    Auto,
    /// v2.0 only: SABM at modulo 8, and no XID.  For a TNC that
    /// ignores a SABME or chokes on one.
    V20,
    /// A station that takes a SABME but answers no XID: open with
    /// SABME and ask nothing.  Linux `net/ax25` is the case -- it sets
    /// modulo 128 on any SABME it receives (`ax25_in.c`) and has no
    /// XID code at all, so it answers an XID command with DM.  Asking
    /// it to negotiate would cost the modulus it would have given.
    V20Plus,
    /// A station known to negotiate: XID first, then SABME.
    V22,
}

impl Version {
    /// Whether a link under this version speaks v2.2, and so may take
    /// a SABME.  The one rule for the state machine and for the switch
    /// that decides whether to offer a call at all.
    pub fn speaks_v22(self) -> bool {
        !matches!(self, Self::V20)
    }

    /// Whether a call to this station opens with an XID command, which
    /// is what the 2017 revision of section 6.3.2 has a station do:
    /// parameter negotiation before the connection is made.
    pub fn negotiates_first(self) -> bool {
        matches!(self, Self::Auto | Self::V22)
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Build a command U-frame with P=1 addressed via a `LinkContext`.
///
/// All state machine commands set P=1 (requesting a response with F=1).
/// Build a supervisory response with F=0.
fn response_s(ctx: &LinkContext, kind: SupervisoryKind, nr: Seq) -> Frame {
    Frame::response_s(ctx.remote_id, ctx.local_id, kind, nr, Final::NotFinal)
}

fn command_u(ctx: &LinkContext, kind: UnnumberedKind) -> Frame {
    Frame::command_u(ctx.remote_id, ctx.local_id, kind, Poll::Poll)
}

/// Build a response U-frame with F copied from incoming frame's P bit.
/// A command with P set: an enquiry, to be answered with F set.
fn is_poll(frame: &Frame) -> bool {
    frame.command_response() == CommandResponse::Command && frame.poll_final()
}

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
    /// Upper layer requests connection.  Respects `version`:
    /// - `Auto`: send SABME P=1 (try v2.2 first).
    /// - `V20`: send SABM P=1 directly (skip SABME).
    /// - `V20Plus`: send SABME P=1 (XID skipped later in on_ua).
    pub(crate) fn on_connect_request(self, ctx: &mut LinkContext) -> ConnectRequestResult {
        match ctx.version {
            // Negotiate before the connection is made, which is what
            // the 2017 revision of 6.3.2 has a station do.  What comes
            // back decides which request follows.
            Version::Auto | Version::V22 => {
                ConnectRequestResult::Xid(XidSent { retry_count: 0 }, ask_xid(ctx))
            }
            // The operator has already said what this station speaks,
            // so there is nothing to ask it.
            Version::V20 => ConnectRequestResult::Sabm(
                SabmSent {
                    retry_count: 0,
                    asked: PhantomData,
                },
                ask(ctx, UnnumberedKind::Sabm),
            ),
            Version::V20Plus => ConnectRequestResult::Sabme(
                SabmeSent {
                    retry_count: 0,
                    asked: PhantomData,
                },
                ask(ctx, UnnumberedKind::Sabme),
            ),
        }
    }

    /// Peer sends SABM — accept v2.0 connection.
    pub(crate) fn on_sabm(self, ctx: &mut LinkContext, frame: &Frame) -> (Connected, Effects) {
        accept_connection(ctx, frame, Modulus::Mod8, RejectMode::Rej)
    }

    /// Peer sends SABME — accept v2.2 connection.
    pub(crate) fn on_sabme(self, ctx: &mut LinkContext, frame: &Frame) -> (Connected, Effects) {
        accept_connection(ctx, frame, Modulus::Mod128, RejectMode::Rej)
    }

    /// Peer sends SABME but this link does not do v2.2 — respond DM.
    ///
    /// DM is how a station says it cannot take the connection as
    /// offered, and the caller's [`SabmeSent::on_dm`] falls
    /// back to SABM for it.  Accepting a SABME and then failing to
    /// speak mod-128 would be worse than refusing it: the peer would
    /// believe it had a v2.2 link.
    pub(crate) fn refuse_connection(
        self,
        ctx: &LinkContext,
        frame: &Frame,
    ) -> (Disconnected, Effects) {
        let dm = response_u_echoing(ctx, UnnumberedKind::Dm, frame);
        (
            Disconnected,
            Effects {
                transmit: vec![dm],
                indications: vec![Indication::ConnectRefused],
                ..Effects::EMPTY
            },
        )
    }

    /// A command with no link to act on — DISC, or an I, RR, RNR or
    /// REJ command — is answered with DM, F copied from P: the SDL's
    /// state 0 for "all other commands".
    pub fn answer_command(self, ctx: &LinkContext, frame: &Frame) -> (Disconnected, Effects) {
        let dm = response_u_echoing(ctx, UnnumberedKind::Dm, frame);
        (
            Disconnected,
            Effects {
                transmit: vec![dm],
                ..Effects::EMPTY
            },
        )
    }

    /// An XID command with no link: the peer is asking what this
    /// station can do before it opens one, which is what AX.25 2.2
    /// has XID for and how LinBPQ opens a link to a node it has
    /// heard.  The answer says what we would bring to a link and
    /// settles nothing, there being no link to apply it to; the
    /// SABM(E) that follows is what makes one, and what that asks for
    /// is what the link runs.  Ignoring it, as this did, leaves such
    /// a station sending XID to its retry limit and never connecting.
    pub(crate) fn on_xid_command(
        self,
        ctx: &LinkContext,
        frame: &Frame,
    ) -> (Disconnected, Effects) {
        let ours = super::xid::XidParams::capabilities(&ctx.params, ctx.version.speaks_v22());
        let mut answer = response_u_echoing(ctx, UnnumberedKind::Xid, frame);
        answer.info = Bytes::from(ours.encode());
        (
            Disconnected,
            Effects {
                transmit: vec![answer],
                ..Effects::EMPTY
            },
        )
    }

    /// Peer sends UI while disconnected — deliver payload.
    pub(crate) fn on_ui(self, ctx: &LinkContext, frame: &Frame) -> (Disconnected, Effects) {
        let transmit = if frame.poll_final() {
            vec![Frame::response_u(
                ctx.remote_id,
                ctx.local_id,
                UnnumberedKind::Dm,
                Final::Final,
            )]
        } else {
            Vec::new()
        };
        let effects = Effects {
            transmit,
            indications: vec![Indication::UnitData {
                data: frame.info.clone(),
            }],
            ..Effects::EMPTY
        };
        (Disconnected, effects)
    }
}

/// What a connect request put on the air.
///
/// Which of the two it is decides what a UA back from the peer means,
/// so the caller holds one or the other and never a modulus it could
/// mistake.
pub(crate) enum ConnectRequestResult {
    /// XID sent: what the peer answers decides which of the other two
    /// follows, and nothing is committed to until it does.
    Xid(XidSent, Effects),
    /// SABM sent: a v2.0 link, at modulo 8.
    Sabm(SabmSent, Effects),
    /// SABME sent: a v2.2 link, at modulo 128 if the peer takes it.
    Sabme(SabmeSent, Effects),
}

/// Accept an incoming connection (shared by on_sabm and on_sabme).
fn accept_connection(
    ctx: &mut LinkContext,
    frame: &Frame,
    modulus: Modulus,
    reject_mode: RejectMode,
) -> (Connected, Effects) {
    ctx.params.modulus = modulus;
    ctx.params.reject_mode = reject_mode;
    let ua = response_u_echoing(ctx, UnnumberedKind::Ua, frame);
    let mut connected = Connected::initial(modulus, reject_mode, ctx.params.window_size);
    connected.windows.guard_lifetime(ctx);
    connected.windows.tx.push(ua);
    let effects = Effects {
        transmit: Vec::new(),
        timers: Timers::One(TimerControl::Start(TimerId::T3, ctx.params.idle_timeout)),
        indications: vec![Indication::Connect {
            remote: ctx.remote_id,
        }],
        round_trip: RoundTrip::None,
    };
    (connected, effects)
}

// ---------------------------------------------------------------------------
// SabmSent and SabmeSent transitions (spec Appendix C4, states 1 and 5)
// ---------------------------------------------------------------------------

/// The link is up at `modulus`.  Nothing is negotiated here: whatever
/// was to be settled was settled before the request went out, which is
/// what section 6.3.2 has a station do.  `answer` is the UA, for a
/// link that came up by the peer's request rather than its own.
fn came_up(ctx: &mut LinkContext, modulus: Modulus, answer: Option<Frame>) -> (Connected, Effects) {
    let reject_mode = match modulus {
        Modulus::Mod128 => ctx.params.reject_mode,
        Modulus::Mod8 => RejectMode::Rej,
    };
    ctx.params.modulus = modulus;
    let mut connected = Connected::initial(modulus, reject_mode, ctx.params.window_size);
    connected.windows.guard_lifetime(ctx);
    if let Some(answer) = answer {
        connected.windows.tx.push(answer);
    }
    let effects = Effects {
        timers: Timers::One(TimerControl::Stop(TimerId::T1)),
        indications: vec![Indication::ConnectConfirm],
        ..Effects::EMPTY
    };
    (connected, effects)
}

/// Both ends called at once and asked each other for different things.
///
/// Section 6.3.6.2: "If sent and received SABM(E) or DISC commands are
/// different, both TNCs enter the disconnected state and transmit a DM
/// frame at the earliest opportunity."  Our own request goes with it:
/// two stations that asked each other for different things have
/// nothing to agree on yet, and starting over is what the
/// specification has them do.  Checked in
/// [ax25_collision.tla](/docs/formal/ax25_collision.tla).
fn collided_differently(ctx: &LinkContext, frame: &Frame) -> (Disconnected, Effects) {
    let effects = Effects {
        transmit: vec![response_u_echoing(ctx, UnnumberedKind::Dm, frame)],
        timers: Timers::One(TimerControl::Stop(TimerId::T1)),
        indications: vec![Indication::Disconnect {
            remote: ctx.remote_id,
        }],
        round_trip: RoundTrip::None,
    };
    (Disconnected, effects)
}

/// Both ends called at once and asked each other for the same thing.
///
/// Section 6.3.6.2: "both TNCs send a UA response at the earliest
/// opportunity, and both devices enter the indicated state."  So the
/// request we answer is the link and our own is abandoned rather than
/// retransmitted, which also brings the pair up after a lost SABM(E)
/// without waiting out a T1 (ukza-7fy.9.31).
fn collided_alike(ctx: &mut LinkContext, frame: &Frame, modulus: Modulus) -> (Connected, Effects) {
    let ua = response_u_echoing(ctx, UnnumberedKind::Ua, frame);
    came_up(ctx, modulus, Some(ua))
}

/// What an unnumbered frame costs on the air beside its information:
/// two addresses, the control octet and the frame check sequence.
const U_FRAME_OCTETS: u32 = 7 + 7 + 1 + 2;

/// Send `kind` as a command with P=1, and start T1 on it.
fn ask(ctx: &LinkContext, kind: UnnumberedKind) -> Effects {
    Effects {
        transmit: vec![command_u(ctx, kind)],
        timers: Timers::One(TimerControl::Start(TimerId::T1, ctx.timing.t1())),
        ..Effects::EMPTY
    }
}

/// The XID command that opens a negotiated call: what this station can
/// do, rather than what any link is running.
fn ask_xid(ctx: &LinkContext) -> Effects {
    let ours = super::xid::XidParams::capabilities(&ctx.params, ctx.version.speaks_v22());
    let mut frame = command_u(ctx, UnnumberedKind::Xid);
    frame.info = Bytes::from(ours.encode());
    // Timed by its own size rather than by a longest frame's: the
    // answer is an XID too, and what the link allows a peer for
    // answering is its response delay.
    let octets = U_FRAME_OCTETS + frame.info.len() as u32;
    let wait = ctx.timing.t1_for(octets, ctx.params.resp_delay);
    Effects {
        transmit: vec![frame],
        timers: Timers::One(TimerControl::Start(TimerId::T1, wait)),
        ..Effects::EMPTY
    }
}

/// What an unanswered, refused or unreadable negotiation leaves: the
/// v2.0 defaults of section 6.3.2, and the connection made with SABM.
fn no_negotiation(ctx: &mut LinkContext) -> ConnectRequestResult {
    ctx.params = ctx.params.settled(NegotiatedParams {
        modulus: Modulus::Mod8,
        ..NegotiatedParams::v2_0_defaults()
    });
    ConnectRequestResult::Sabm(
        SabmSent {
            retry_count: 0,
            asked: PhantomData,
        },
        ask(ctx, UnnumberedKind::Sabm),
    )
}

impl XidSent {
    /// The XID response: both stations are v2.2 (6.3.2), and what they
    /// agree to is what the link is made with.  A response that asks
    /// for modulo 8 gets a SABM; one that agrees to 128 gets a SABME.
    pub(crate) fn on_xid_response(
        self,
        ctx: &mut LinkContext,
        frame: &Frame,
    ) -> ConnectRequestResult {
        let ours = super::xid::XidParams::capabilities(&ctx.params, ctx.version.speaks_v22());
        let Ok(peer) = super::xid::XidParams::parse(&frame.info) else {
            // An answer we cannot read settles nothing, and 6.3.2's
            // default set is what a station uses when it does not.
            return no_negotiation(ctx);
        };
        ctx.params = ctx.params.settled(ours.negotiate(&peer));
        match ctx.params.modulus {
            Modulus::Mod128 => ConnectRequestResult::Sabme(
                SabmeSent {
                    retry_count: 0,
                    asked: PhantomData,
                },
                ask(ctx, UnnumberedKind::Sabme),
            ),
            Modulus::Mod8 => ConnectRequestResult::Sabm(
                SabmSent {
                    retry_count: 0,
                    asked: PhantomData,
                },
                ask(ctx, UnnumberedKind::Sabm),
            ),
        }
    }

    /// FRMR to our XID: the station is older than v2.2 (4.3.3.2), so
    /// 6.3.2's default set stands and the connection is made with
    /// SABM.  LinBPQ answers this way.
    pub(crate) fn on_frmr(self, ctx: &mut LinkContext, _frame: &Frame) -> ConnectRequestResult {
        no_negotiation(ctx)
    }

    /// DM to our XID: a station with no XID in it, answering a command
    /// it has no state for.  Linux `net/ax25` answers this way, having
    /// no XID code at all.  The same conclusion as a FRMR.
    pub(crate) fn on_dm(self, ctx: &mut LinkContext, _frame: &Frame) -> ConnectRequestResult {
        no_negotiation(ctx)
    }

    /// The peer's own XID command, both having asked at once.  The
    /// answer says what we would bring to a link; ours is still out,
    /// and its response is what settles this.
    pub(crate) fn on_xid_command(&self, ctx: &LinkContext, frame: &Frame) -> Effects {
        let ours = super::xid::XidParams::capabilities(&ctx.params, ctx.version.speaks_v22());
        let mut answer = response_u_echoing(ctx, UnnumberedKind::Xid, frame);
        answer.info = Bytes::from(ours.encode());
        Effects {
            transmit: vec![answer],
            ..Effects::EMPTY
        }
    }

    /// The peer opened a link while we were still asking.  Nothing of
    /// ours is out to collide with it, so it is taken as it stands and
    /// at the modulus it asks for.
    pub(crate) fn on_peer_sabm(self, ctx: &mut LinkContext, frame: &Frame) -> (Connected, Effects) {
        collided_alike(ctx, frame, Modulus::Mod8)
    }

    /// The peer opened a v2.2 link while we were still asking.
    pub(crate) fn on_peer_sabme(
        self,
        ctx: &mut LinkContext,
        frame: &Frame,
    ) -> (Connected, Effects) {
        collided_alike(ctx, frame, Modulus::Mod128)
    }

    /// T1 expired — ask again, or take silence for v2.0.
    ///
    /// A station that answers nothing is not a station that refuses:
    /// under `auto` the connection is made with SABM, which is the
    /// least it could be asked for, and under `v22` the operator said
    /// it negotiates, so failing to is a failure to connect.
    pub(crate) fn on_t1_expired(self, ctx: &mut LinkContext) -> XidSentT1Result {
        if self.retry_count < ctx.params.xid_max_retries {
            let next = XidSent {
                retry_count: self.retry_count + 1,
            };
            return XidSentT1Result::Retry(next, ask_xid(ctx));
        }
        match ctx.version {
            Version::V22 => {
                let (next, effects) = gave_up();
                XidSentT1Result::GiveUp(next, effects)
            }
            _ => XidSentT1Result::Asked(no_negotiation(ctx)),
        }
    }
}

/// Result of T1 expiry with an XID out.
pub(crate) enum XidSentT1Result {
    /// Retry: the same XID again.
    Retry(XidSent, Effects),
    /// Enough asking: the connection is made with what is left.
    Asked(ConnectRequestResult),
    /// Give up: the operator said this station negotiates, and it did
    /// not.
    GiveUp(Disconnected, Effects),
}

/// N2 attempts and no answer: the SDL's error G.
fn gave_up() -> (Disconnected, Effects) {
    (
        Disconnected,
        Effects {
            indications: vec![Indication::Error { code: ErrorCode::G }],
            ..Effects::EMPTY
        },
    )
}

impl<M: Asked> Asking<M> {
    /// The peer's same command while ours is out: both come up at the
    /// modulus it asks for, the UA answering its frame.
    pub(crate) fn on_peer_same(self, ctx: &mut LinkContext, frame: &Frame) -> (Connected, Effects) {
        collided_alike(ctx, frame, M::MODULUS)
    }

    /// The peer's other command while ours is out: different commands.
    pub(crate) fn on_peer_other(self, ctx: &LinkContext, frame: &Frame) -> (Disconnected, Effects) {
        collided_differently(ctx, frame)
    }

    /// UA received -- the link is up at the modulus asked for, 4.3.3.2
    /// making the UA to a SABME acceptance of it.
    pub(crate) fn on_ua(self, ctx: &mut LinkContext, _frame: &Frame) -> (Connected, Effects) {
        came_up(ctx, M::MODULUS, None)
    }

    /// DM received -- the peer refuses the connection.
    ///
    /// There is nothing to fall back to.  A SABM is the least a station
    /// can be asked for.  A SABME went out because the XID response
    /// said this station takes one, in which case a DM to it is the
    /// station refusing the call rather than the version, or because
    /// the operator said so with `v20+` and was wrong; asking again
    /// with SABM would put a second modulus into a session that has
    /// already settled one, which is what the fallback used to do
    /// ([ax25_collision.tla](/docs/formal/ax25_collision.tla)).
    pub(crate) fn on_dm(self, ctx: &LinkContext, _frame: &Frame) -> (Disconnected, Effects) {
        let effects = Effects {
            timers: Timers::One(TimerControl::Stop(TimerId::T1)),
            indications: vec![Indication::Disconnect {
                remote: ctx.remote_id,
            }],
            ..Effects::EMPTY
        };
        (Disconnected, effects)
    }

    /// FRMR received -- an older implementation's way of refusing what
    /// it cannot read, and the same answer as a DM.
    pub(crate) fn on_frmr(self, ctx: &LinkContext, frame: &Frame) -> (Disconnected, Effects) {
        self.on_dm(ctx, frame)
    }

    /// T1 expired -- ask again, or give up at N2.
    pub(crate) fn on_t1_expired(self, ctx: &LinkContext) -> Retry<Self> {
        if self.retry_count >= ctx.params.max_retries {
            let (next, effects) = gave_up();
            return Retry::GiveUp(next, effects);
        }
        let next = Self {
            retry_count: self.retry_count + 1,
            asked: PhantomData,
        };
        Retry::Again(next, ask(ctx, M::KIND))
    }
}

// ---------------------------------------------------------------------------
// AwaitingRelease transitions (spec Appendix C4, state 2)
// ---------------------------------------------------------------------------

impl AwaitingRelease {
    /// UA received — disconnect confirmed.
    pub(crate) fn on_ua(self, _ctx: &LinkContext, _frame: &Frame) -> (Disconnected, Effects) {
        self.release_confirmed()
    }

    /// DM received — peer already disconnected, same effect as UA.
    pub(crate) fn on_dm(self, _ctx: &LinkContext, _frame: &Frame) -> (Disconnected, Effects) {
        self.release_confirmed()
    }

    fn release_confirmed(self) -> (Disconnected, Effects) {
        let effects = Effects {
            timers: Timers::One(TimerControl::Stop(TimerId::T1)),
            indications: vec![Indication::DisconnectConfirm],
            ..Effects::EMPTY
        };
        (Disconnected, effects)
    }

    /// T1 expired — retry DISC or give up.
    pub(crate) fn on_t1_expired(self, ctx: &LinkContext) -> Retry<Self> {
        if self.retry_count >= ctx.params.max_retries {
            let effects = Effects {
                indications: vec![Indication::Error { code: ErrorCode::H }],
                ..Effects::EMPTY
            };
            return Retry::GiveUp(Disconnected, effects);
        }
        let disc = command_u(ctx, UnnumberedKind::Disc);
        let effects = Effects {
            transmit: vec![disc],
            timers: Timers::One(TimerControl::Start(TimerId::T1, ctx.timing.t1())),
            ..Effects::EMPTY
        };
        let next = AwaitingRelease {
            retry_count: self.retry_count + 1,
        };
        Retry::Again(next, effects)
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::super::{ControlField, Path, PollFinal, SupervisoryKind, UnnumberedKind};
    use super::*;
    use bytes::Bytes;

    fn default_connected() -> Connected {
        Connected::initial(
            Modulus::Mod8,
            RejectMode::Rej,
            WindowSize::new(4, Modulus::Mod8).unwrap(),
        )
    }

    // --- T2, the acknowledgment the session's reading owes the peer ---

    fn rr_response(ctx: &LinkContext, nr: u8) -> Frame {
        Frame::response_s(
            ctx.remote_id,
            ctx.local_id,
            SupervisoryKind::Rr,
            Seq::new(nr, Modulus::Mod8).unwrap(),
            Final::NotFinal,
        )
    }

    fn t2_restart(ctx: &LinkContext) -> Timers {
        Timers::One(TimerControl::Restart(TimerId::T2, ctx.params.resp_delay))
    }

    // --- The peer's enquiry ---

    fn poll(ctx: &LinkContext, nr: u8) -> Frame {
        Frame::command_s(
            ctx.local_id,
            ctx.remote_id,
            SupervisoryKind::Rr,
            Seq::new(nr, Modulus::Mod8).unwrap(),
            Poll::Poll,
        )
    }

    fn final_response(ctx: &LinkContext, kind: SupervisoryKind, nr: u8) -> Frame {
        Frame::response_s(
            ctx.remote_id,
            ctx.local_id,
            kind,
            Seq::new(nr, Modulus::Mod8).unwrap(),
            Final::Final,
        )
    }

    #[test]
    fn a_poll_is_answered_at_once_with_rr_final_at_vr() {
        let ctx = test_ctx();
        let mut conn = default_connected();
        let _ = conn.on_i_frame(&ctx, &inbound_i_frame(0, 0, b"a"));
        let _ = conn.take_rx_data(&ctx).expect("a");
        assert!(conn.ack_pending);

        let _effects = conn.on_s_frame(&ctx, &poll(&ctx, 0));
        assert_eq!(
            conn.take_frames(),
            vec![final_response(&ctx, SupervisoryKind::Rr, 1)]
        );
        assert!(
            !conn.ack_pending,
            "the answer is the acknowledgment T2 owed"
        );
        assert_eq!(conn.on_t2_expired(&ctx), Effects::EMPTY);
    }

    #[test]
    fn a_poll_while_our_receiver_is_busy_is_answered_with_rnr_final() {
        let ctx = test_ctx();
        let mut conn = default_connected();
        conn.flow = conn.flow.set_rx_busy();

        let _effects = conn.on_s_frame(&ctx, &poll(&ctx, 0));
        assert_eq!(
            conn.take_frames(),
            vec![final_response(&ctx, SupervisoryKind::Rnr, 0)]
        );
    }

    #[test]
    fn an_i_frame_with_p_set_is_answered_at_once() {
        let ctx = test_ctx();
        let mut conn = default_connected();
        let mut frame = inbound_i_frame(0, 0, b"a");
        frame.control = ControlField::I {
            ns: Seq::new(0, Modulus::Mod8).unwrap(),
            nr: Seq::new(0, Modulus::Mod8).unwrap(),
            poll: Poll::Poll,
        };

        let effects = conn.on_s_frame(&ctx, &frame);
        assert_eq!(effects, Effects::EMPTY, "an I-frame is not an S-frame");
        let _effects = conn.on_i_frame(&ctx, &frame);
        // The frame is ours, whether or not the session has taken it,
        // so V(R) is 1 and the answer says so.
        assert_eq!(
            conn.take_frames(),
            vec![final_response(&ctx, SupervisoryKind::Rr, 1)]
        );
    }

    #[test]
    fn a_frame_that_arrives_starts_t2_and_taking_it_says_nothing() {
        let ctx = test_ctx();
        let mut conn = default_connected();

        // Received is acknowledged: the peer is owed N(R) 1, and T2
        // says when that word goes if no frame takes it first.
        let effects = conn.on_i_frame(&ctx, &inbound_i_frame(0, 0, b"a"));
        assert_eq!(effects.timers, t2_restart(&ctx));
        assert!(conn.ack_pending);

        // Taking it tells the peer nothing it does not know.
        let (_pid, _data, effects) = conn.take_rx_data(&ctx).expect("the frame");
        assert_eq!(effects, Effects::EMPTY);
    }

    #[test]
    fn t2_acknowledges_what_the_window_holds() {
        let ctx = test_ctx();
        let mut conn = default_connected();
        let _ = conn.on_i_frame(&ctx, &inbound_i_frame(0, 0, b"a"));
        let _ = conn.on_i_frame(&ctx, &inbound_i_frame(1, 0, b"b"));

        let _effects = conn.on_t2_expired(&ctx);
        assert_eq!(conn.take_frames(), vec![rr_response(&ctx, 2)]);
        assert!(!conn.ack_pending);

        // Nothing more is owed, so T2 again says nothing.
        let effects = conn.on_t2_expired(&ctx);
        assert_eq!(effects, Effects::EMPTY);
        assert_eq!(conn.take_frames(), vec![]);
    }

    #[test]
    fn an_i_frame_out_satisfies_the_acknowledgment_t2_was_waiting_to_send() {
        let ctx = test_ctx();
        let mut conn = default_connected();
        let _ = conn.on_i_frame(&ctx, &inbound_i_frame(0, 0, b"a"));
        let _ = conn.take_rx_data(&ctx).expect("a");
        assert!(conn.ack_pending);

        let _ = conn
            .on_data_request(&ctx, super::super::Pid::NoLayer3, Bytes::from_static(b"x"))
            .expect("room to send");
        assert!(
            !conn.ack_pending,
            "the I-frame's N(R) is the acknowledgment"
        );
        let frames = conn.take_frames();
        assert_eq!(frames.len(), 1);
        assert!(matches!(frames[0].control, ControlField::I { nr, .. } if nr.value() == 1));
        assert_eq!(conn.on_t2_expired(&ctx), Effects::EMPTY);
    }

    #[test]
    fn the_rr_that_clears_busy_acknowledges_only_what_it_names() {
        let ctx = test_ctx();
        let mut conn = default_connected();
        // The window (4) fills, and the next frame is refused.  All
        // four are acknowledged -- they arrived -- and RNR says there
        // is no room for a fifth.  RNR names N(R), so nothing is
        // pending after it.
        for n in 0..4u8 {
            let _ = conn.on_i_frame(&ctx, &inbound_i_frame(n, 0, b"x"));
        }
        let _ = conn.on_i_frame(&ctx, &inbound_i_frame(4, 0, b"x"));
        let rnr = Frame::response_s(
            ctx.remote_id,
            ctx.local_id,
            SupervisoryKind::Rnr,
            Seq::new(4, Modulus::Mod8).unwrap(),
            Final::NotFinal,
        );
        assert_eq!(conn.take_frames(), vec![rnr.clone(), rnr]);
        assert!(!conn.ack_pending);

        // The first take makes room and withdraws the RNR at once,
        // with the same N(R): the peer may send again.
        let (_pid, _data, effects) = conn.take_rx_data(&ctx).expect("first");
        assert_eq!(effects.transmit, vec![rr_response(&ctx, 4)]);
        assert!(!conn.ack_pending);

        // The rest are read in silence: the peer knows we have them.
        for _ in 0..3 {
            let (_pid, _data, effects) = conn.take_rx_data(&ctx).expect("more");
            assert_eq!(effects, Effects::EMPTY);
        }
        let _ = conn.on_t2_expired(&ctx);
        assert_eq!(conn.take_frames(), vec![]);
    }

    // --- WindowSize ---

    #[test]
    fn window_size_valid_mod8() {
        for k in 1..=7u8 {
            let ws = WindowSize::new(k, Modulus::Mod8).unwrap();
            assert_eq!(ws.get(), k);
        }
    }

    #[test]
    fn configured_parameters_start_a_link_at_modulo_8_with_rej_and_no_compression() {
        let configured = Configured {
            window_size: WindowSize::new(2, Modulus::Mod8).unwrap(),
            max_info_len: NonZeroU16::new(128).unwrap(),
            t1: Duration::from_secs(7),
            t2: Duration::from_millis(250),
            t3: Duration::from_secs(60),
            n2: NonZeroU8::new(3).unwrap(),
            xid_retries: 2,
        };
        assert_eq!(
            NegotiatedParams::from(configured),
            NegotiatedParams {
                modulus: Modulus::Mod8,
                window_size: WindowSize::new(2, Modulus::Mod8).unwrap(),
                max_info_len: 128,
                ack_timeout: Duration::from_secs(7),
                resp_delay: Duration::from_millis(250),
                idle_timeout: Duration::from_secs(60),
                max_retries: 3,
                xid_max_retries: 2,
                reject_mode: RejectMode::Rej,
                compression: false,
            }
        );
        assert_eq!(
            NegotiatedParams::from(Configured::default()),
            NegotiatedParams::v2_0_defaults(),
            "the defaults are the v2.0 defaults"
        );
    }

    #[test]
    fn window_size_zero_rejected() {
        assert!(WindowSize::new(0, Modulus::Mod8).is_none());
        assert!(WindowSize::new(0, Modulus::Mod128).is_none());
    }

    #[test]
    fn window_size_overflow_rejected() {
        assert!(WindowSize::new(8, Modulus::Mod8).is_none());
        assert!(WindowSize::new(128, Modulus::Mod128).is_none());
    }

    #[test]
    fn window_size_valid_mod128() {
        assert!(WindowSize::new(127, Modulus::Mod128).is_some());
        assert!(WindowSize::new(1, Modulus::Mod128).is_some());
    }

    // --- NegotiatedParams v2.0 defaults ---

    #[test]
    fn v2_0_defaults_modulus_is_mod8() {
        assert_eq!(NegotiatedParams::v2_0_defaults().modulus, Modulus::Mod8);
    }

    #[test]
    fn v2_0_defaults_window_size_is_4() {
        assert_eq!(NegotiatedParams::v2_0_defaults().window_size.get(), 4);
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
        let conn = default_connected();
        assert_eq!(conn.vs().value(), 0);
        assert_eq!(conn.windows.rx.vr().value(), 0);
        assert_eq!(conn.va().value(), 0);
        assert_eq!(conn.modulus(), Modulus::Mod8);
        assert_eq!(conn.reject_mode, RejectMode::Rej);
    }

    #[test]
    fn connected_initial_flags_are_clear() {
        let conn = default_connected();
        assert!(!conn.flow.tx_busy());
        assert!(!conn.flow.rx_busy());
        assert!(!conn.ack_pending);
        assert!(!conn.reject_exception);
        assert!(!conn.srej_enabled());
        assert_eq!(conn.retry_count, 0);
    }

    #[test]
    fn connected_initial_pending_empty() {
        let conn = default_connected();
        assert!(conn.windows.tx.outstanding() == 0);
    }

    #[test]
    fn connected_initial_mod128_srej() {
        let conn = Connected::initial(
            Modulus::Mod128,
            RejectMode::Srej,
            WindowSize::new(32, Modulus::Mod128).unwrap(),
        );
        assert_eq!(conn.modulus(), Modulus::Mod128);
        assert_eq!(conn.reject_mode, RejectMode::Srej);
        assert!(conn.srej_enabled());
    }

    // --- TimerId ---

    #[test]
    fn timer_id_display() {
        assert_eq!(TimerId::T1.to_string(), "T1");
        assert_eq!(TimerId::T2.to_string(), "T2");
        assert_eq!(TimerId::T3.to_string(), "T3");
    }

    // --- ErrorCode ---

    #[test]
    fn error_code_display_includes_letter() {
        // Verify every variant has a display string starting with its letter.
        let codes = [
            (ErrorCode::A, "A:"),
            (ErrorCode::B, "B:"),
            (ErrorCode::C, "C:"),
            (ErrorCode::D, "D:"),
            (ErrorCode::E, "E:"),
            (ErrorCode::F, "F:"),
            (ErrorCode::G, "G:"),
            (ErrorCode::H, "H:"),
            (ErrorCode::I, "I:"),
            (ErrorCode::J, "J:"),
            (ErrorCode::K, "K:"),
            (ErrorCode::L, "L:"),
            (ErrorCode::M, "M:"),
            (ErrorCode::N, "N:"),
            (ErrorCode::O, "O:"),
            (ErrorCode::P, "P:"),
            (ErrorCode::Q, "Q:"),
            (ErrorCode::R, "R:"),
            (ErrorCode::S, "S:"),
            (ErrorCode::T, "T:"),
            (ErrorCode::U, "U:"),
            (ErrorCode::V, "V:"),
        ];
        for (code, prefix) in &codes {
            assert!(
                code.to_string().starts_with(prefix),
                "{code:?} display should start with {prefix}"
            );
        }
    }

    #[test]
    fn terminal_error_codes() {
        // G, H, I, T, U, V are terminal — they accompany transitions
        // to Disconnected.
        for code in [
            ErrorCode::G,
            ErrorCode::H,
            ErrorCode::I,
            ErrorCode::T,
            ErrorCode::U,
            ErrorCode::V,
        ] {
            assert!(code.is_terminal(), "{code:?} should be terminal");
        }

        // And each says how it ended the link, so nobody has to guess.
        for code in [
            ErrorCode::G,
            ErrorCode::H,
            ErrorCode::I,
            ErrorCode::T,
            ErrorCode::U,
        ] {
            assert_eq!(code.fatal(), Some(Fatal::RetriesExhausted), "{code:?}");
        }
        assert_eq!(ErrorCode::V.fatal(), Some(Fatal::NoMachine));
    }

    #[test]
    fn recoverable_error_codes() {
        // All other codes are recoverable — the link stays connected.
        for code in [
            ErrorCode::A,
            ErrorCode::B,
            ErrorCode::C,
            ErrorCode::D,
            ErrorCode::E,
            ErrorCode::F,
            ErrorCode::J,
            ErrorCode::K,
            ErrorCode::L,
            ErrorCode::M,
            ErrorCode::N,
            ErrorCode::O,
            ErrorCode::P,
            ErrorCode::Q,
            ErrorCode::R,
            ErrorCode::S,
        ] {
            assert!(!code.is_terminal(), "{code:?} should be recoverable");
            assert_eq!(code.fatal(), None, "{code:?}");
        }
    }

    #[test]
    fn indication_terminal_variants() {
        let id = station::Id::try_from("NJ7P").unwrap();
        assert!(Indication::Disconnect { remote: id }.is_terminal());
        assert!(Indication::DisconnectConfirm.is_terminal());
        assert!(Indication::ConnectRefused.is_terminal());
        for code in [
            ErrorCode::G,
            ErrorCode::H,
            ErrorCode::I,
            ErrorCode::T,
            ErrorCode::U,
            ErrorCode::V,
        ] {
            assert!(Indication::Error { code }.is_terminal(), "{code:?}");
        }
    }

    #[test]
    fn indication_non_terminal_variants() {
        assert!(!Indication::ConnectConfirm.is_terminal());
        assert!(!Indication::Error { code: ErrorCode::F }.is_terminal());
        assert!(!Indication::Error { code: ErrorCode::J }.is_terminal());
        assert!(
            !Indication::UnitData {
                data: Bytes::from_static(b"x")
            }
            .is_terminal()
        );
    }

    // --- Disconnected transitions ---

    fn test_ctx() -> LinkContext {
        LinkContext::new(
            station::Id::try_from("NJ7P").unwrap(),
            station::Id::try_from("N7LEM").unwrap(),
            NegotiatedParams::v2_0_defaults(),
            NonZeroU32::new(1200).unwrap(),
        )
    }

    /// Build a command U-frame from peer (NJ7P←N7LEM) for testing.
    fn inbound_u_frame(kind: UnnumberedKind, poll: bool) -> Frame {
        Frame {
            path: Path::command(
                station::Id::try_from("NJ7P").unwrap(),
                station::Id::try_from("N7LEM").unwrap(),
            ),
            control: ControlField::U {
                kind,
                poll_final: PollFinal::Poll(if poll { Poll::Poll } else { Poll::NoPoll }),
            },
            pid: None,
            info: Bytes::new(),
        }
    }

    fn ui_frame(poll: bool, data: &[u8]) -> Frame {
        Frame {
            path: Path::command(
                station::Id::try_from("NJ7P").unwrap(),
                station::Id::try_from("N7LEM").unwrap(),
            ),
            control: ControlField::U {
                kind: UnnumberedKind::Ui,
                poll_final: PollFinal::Poll(if poll { Poll::Poll } else { Poll::NoPoll }),
            },
            pid: Some(super::super::Pid::NoLayer3),
            info: Bytes::copy_from_slice(data),
        }
    }

    #[test]
    fn a_call_to_an_unknown_station_asks_before_it_connects() {
        // The 2017 revision of 6.3.2: parameter negotiation happens
        // before the connection is made.  So a call under auto opens
        // with the XID, not with a SABM(E), and nothing is committed to
        // until the answer comes back.
        let mut ctx = test_ctx();
        let t1 = ctx.timing.t1();
        let ConnectRequestResult::Xid(state, effects) = Disconnected.on_connect_request(&mut ctx)
        else {
            panic!("auto negotiates first");
        };
        assert_eq!(state, XidSent { retry_count: 0 });

        // XID P=1, command (dst C=1, src C=0), holding what we can do.
        let [ref frame] = effects.transmit[..] else {
            panic!("expected Send");
        };
        assert_eq!(frame.path.dst.id, ctx.remote_id);
        assert!(frame.path.dst.c_or_h);
        assert_eq!(frame.path.src.id, ctx.local_id);
        assert!(!frame.path.src.c_or_h);
        assert_eq!(
            frame.control,
            ControlField::U {
                kind: UnnumberedKind::Xid,
                poll_final: PollFinal::Poll(Poll::Poll),
            }
        );
        let said = super::super::xid::XidParams::parse(&frame.info).unwrap();
        assert!(said.supports_mod128(), "we say we can do modulo 128");

        // Waited for as long as an XID and its answer take on this
        // channel, not as long as a longest frame: T1 is what data
        // costs, and this is a question whose failure costs a
        // capability (ukza-7fy.28).
        let Timers::One(TimerControl::Start(TimerId::T1, waited)) = effects.timers else {
            panic!("T1 runs on the XID");
        };
        assert_eq!(
            waited,
            ctx.timing.t1_for(
                U_FRAME_OCTETS + frame.info.len() as u32,
                ctx.params.resp_delay
            )
        );
        assert!(waited < t1 / 2, "and it is a fraction of T1: {waited:?}");
    }

    #[test]
    fn connect_request_v20_sends_sabm() {
        let mut ctx = test_ctx();
        ctx.version = Version::V20;
        let ConnectRequestResult::Sabm(state, effects) = Disconnected.on_connect_request(&mut ctx)
        else {
            panic!("v20 opens with SABM");
        };

        assert_eq!(
            state,
            SabmSent {
                retry_count: 0,
                asked: PhantomData,
            }
        );
        let [ref frame] = effects.transmit[..] else {
            panic!("expected Send");
        };
        assert_eq!(
            frame.control,
            ControlField::U {
                kind: UnnumberedKind::Sabm,
                poll_final: PollFinal::Poll(Poll::Poll),
            }
        );
    }

    #[test]
    fn connect_request_v20_plus_sends_sabme() {
        let mut ctx = test_ctx();
        ctx.version = Version::V20Plus;
        let ConnectRequestResult::Sabme(state, effects) = Disconnected.on_connect_request(&mut ctx)
        else {
            panic!("v20+ opens with SABME");
        };

        assert_eq!(
            state,
            SabmeSent {
                retry_count: 0,
                asked: PhantomData,
            }
        );
        let [ref frame] = effects.transmit[..] else {
            panic!("expected Send");
        };
        assert_eq!(
            frame.control,
            ControlField::U {
                kind: UnnumberedKind::Sabme,
                poll_final: PollFinal::Poll(Poll::Poll),
            }
        );
    }

    #[test]
    fn v20_plus_asks_a_station_that_answers_no_xid_nothing() {
        // Linux net/ax25 takes a SABME and would answer an XID with DM,
        // so v20+ sends none: the SABME, its UA, and the link is up.
        let mut ctx = test_ctx();
        ctx.version = Version::V20Plus;
        let ConnectRequestResult::Sabme(state, effects) = Disconnected.on_connect_request(&mut ctx)
        else {
            panic!("v20+ opens with SABME");
        };
        let [ref frame] = effects.transmit[..] else {
            panic!("expected Send");
        };
        assert_eq!(
            frame.control,
            ControlField::U {
                kind: UnnumberedKind::Sabme,
                poll_final: PollFinal::Poll(Poll::Poll),
            }
        );

        let ua = Frame::response_u(
            ctx.local_id,
            ctx.remote_id,
            UnnumberedKind::Ua,
            Final::Final,
        );
        let (connected, effects) = state.on_ua(&mut ctx, &ua);
        assert_eq!(connected.modulus(), Modulus::Mod128);
        assert!(effects.transmit.is_empty(), "no XID follows the UA");
        assert_eq!(effects.indications, vec![Indication::ConnectConfirm]);
    }

    #[test]
    fn disconnected_on_sabm() {
        let mut ctx = test_ctx();
        let t3 = ctx.params.idle_timeout;
        let remote = ctx.remote_id;
        let (mut state, effects) =
            Disconnected.on_sabm(&mut ctx, &inbound_u_frame(UnnumberedKind::Sabm, true));

        // Connected in mod-8 mode
        assert_eq!(state.vs().value(), 0);
        assert_eq!(state.windows.rx.vr().value(), 0);
        assert_eq!(state.va().value(), 0);
        assert_eq!(state.modulus(), Modulus::Mod8);
        assert_eq!(state.reject_mode, RejectMode::Rej);

        // Context updated to mod-8
        assert_eq!(ctx.params.modulus, Modulus::Mod8);

        // UA F=1 (copies P=1), response (dst C=0, src C=1)
        let frames = state.windows.tx.take_frames();
        assert_eq!(frames.len(), 1);
        let ua = &frames[0];
        assert!(!ua.path.dst.c_or_h);
        assert!(ua.path.src.c_or_h);
        assert_eq!(
            ua.control,
            ControlField::U {
                kind: UnnumberedKind::Ua,
                poll_final: PollFinal::Final(Final::Final),
            }
        );

        assert_eq!(
            effects.timers,
            Timers::One(TimerControl::Start(TimerId::T3, t3))
        );
        assert_eq!(effects.indications, vec![Indication::Connect { remote }]);
    }

    #[test]
    fn disconnected_on_sabme() {
        let mut ctx = test_ctx();
        let (mut state, effects) =
            Disconnected.on_sabme(&mut ctx, &inbound_u_frame(UnnumberedKind::Sabme, true));

        assert_eq!(state.modulus(), Modulus::Mod128);
        assert_eq!(state.vs().value(), 0);
        assert_eq!(ctx.params.modulus, Modulus::Mod128);

        let frames = state.windows.tx.take_frames();
        assert_eq!(frames.len(), 1);
        assert_eq!(
            frames[0].control,
            ControlField::U {
                kind: UnnumberedKind::Ua,
                poll_final: PollFinal::Final(Final::Final),
            }
        );
        assert_eq!(
            effects.indications,
            vec![Indication::Connect {
                remote: ctx.remote_id
            }]
        );
    }

    #[test]
    fn disconnected_on_disc() {
        let ctx = test_ctx();
        let (state, effects) =
            Disconnected.answer_command(&ctx, &inbound_u_frame(UnnumberedKind::Disc, true));

        assert_eq!(state, Disconnected);

        // DM F=1 (copies P=1), response
        let [ref dm] = effects.transmit[..] else {
            panic!("expected Send");
        };
        assert!(!dm.path.dst.c_or_h);
        assert!(dm.path.src.c_or_h);
        assert_eq!(
            dm.control,
            ControlField::U {
                kind: UnnumberedKind::Dm,
                poll_final: PollFinal::Final(Final::Final),
            }
        );
    }

    #[test]
    fn disconnected_on_disc_p0() {
        let ctx = test_ctx();
        let (_, effects) =
            Disconnected.answer_command(&ctx, &inbound_u_frame(UnnumberedKind::Disc, false));

        let [ref dm] = effects.transmit[..] else {
            panic!("expected Send");
        };
        assert_eq!(
            dm.control,
            ControlField::U {
                kind: UnnumberedKind::Dm,
                poll_final: PollFinal::Final(Final::NotFinal),
            }
        );
    }

    #[test]
    fn disconnected_on_ui_delivers_payload() {
        let ctx = test_ctx();
        let (state, effects) = Disconnected.on_ui(&ctx, &ui_frame(false, b"hello"));

        assert_eq!(state, Disconnected);
        assert!(effects.transmit.is_empty());
        assert_eq!(
            effects.indications,
            vec![Indication::UnitData {
                data: Bytes::from_static(b"hello"),
            }]
        );
    }

    #[test]
    fn disconnected_on_ui_p1_also_sends_dm() {
        let ctx = test_ctx();
        let (_, effects) = Disconnected.on_ui(&ctx, &ui_frame(true, b"poll"));

        assert_eq!(
            effects.indications,
            vec![Indication::UnitData {
                data: Bytes::from_static(b"poll"),
            }]
        );

        let [ref dm] = effects.transmit[..] else {
            panic!("expected Send");
        };
        assert_eq!(
            dm.control,
            ControlField::U {
                kind: UnnumberedKind::Dm,
                poll_final: PollFinal::Final(Final::Final),
            }
        );
    }

    // --- SabmSent and SabmeSent transitions ---

    fn ua_frame() -> Frame {
        inbound_u_frame(UnnumberedKind::Ua, true)
    }

    fn dm_frame() -> Frame {
        inbound_u_frame(UnnumberedKind::Dm, true)
    }

    #[test]
    fn awaiting_mod128_on_ua_connects() {
        let mut ctx = test_ctx();
        let state = SabmeSent {
            retry_count: 0,
            asked: PhantomData,
        };
        let (connected, effects) = state.on_ua(&mut ctx, &ua_frame());

        assert_eq!(connected.modulus(), Modulus::Mod128);
        assert_eq!(connected.vs().value(), 0);
        assert_eq!(connected.windows.rx.vr().value(), 0);
        assert_eq!(ctx.params.modulus, Modulus::Mod128);

        // The UA is the whole of it.  Whatever was to be negotiated
        // was negotiated before the SABME went out, so nothing is
        // asked here and the link is up at once.
        assert!(effects.transmit.is_empty());
        assert_eq!(effects.timers, Timers::One(TimerControl::Stop(TimerId::T1)));
        assert_eq!(effects.indications, vec![Indication::ConnectConfirm]);
    }

    #[test]
    fn awaiting_mod8_on_ua_connects() {
        let mut ctx = test_ctx();
        let state = SabmSent {
            retry_count: 2,
            asked: PhantomData,
        };
        let (connected, effects) = state.on_ua(&mut ctx, &ua_frame());

        assert_eq!(connected.modulus(), Modulus::Mod8);
        assert_eq!(connected.reject_mode, RejectMode::Rej);
        assert_eq!(effects.timers, Timers::One(TimerControl::Stop(TimerId::T1)));
        assert_eq!(effects.indications, vec![Indication::ConnectConfirm]);
    }

    #[test]
    fn a_dm_or_frmr_to_our_sabme_is_the_peer_refusing_the_call() {
        let ctx = test_ctx();

        // Nothing falls back here.  Either the XID response said this
        // station takes a SABME, so a DM to one refuses the call rather
        // than the version, or the operator said v20+ and was wrong.
        let (next, effects) = SabmeSent {
            retry_count: 0,
            asked: PhantomData,
        }
        .on_dm(&ctx, &dm_frame());
        assert_eq!(next, Disconnected);
        assert_eq!(
            effects,
            Effects {
                transmit: Vec::new(),
                timers: Timers::One(TimerControl::Stop(TimerId::T1)),
                indications: vec![Indication::Disconnect {
                    remote: ctx.remote_id
                }],
                round_trip: RoundTrip::None,
            }
        );

        // LinBPQ says it with FRMR where the specification has DM, and
        // it refuses the same thing.
        let frmr = Frame::response_u(
            station::Id::try_from("NJ7P").unwrap(),
            station::Id::try_from("N7LEM").unwrap(),
            UnnumberedKind::Frmr,
            Final::Final,
        );
        let (next, from_frmr) = SabmeSent {
            retry_count: 0,
            asked: PhantomData,
        }
        .on_frmr(&ctx, &frmr);
        assert_eq!(next, Disconnected);
        assert_eq!(from_frmr, effects, "the same answer, said another way");

        // And a peer that will not take a SABM has refused it too.
        let (next, _) = SabmSent {
            retry_count: 0,
            asked: PhantomData,
        }
        .on_frmr(&ctx, &frmr);
        assert_eq!(next, Disconnected);
    }

    #[test]
    fn a_dm_to_our_sabm_is_the_peer_refusing() {
        let ctx = test_ctx();
        let state = SabmSent {
            retry_count: 0,
            asked: PhantomData,
        };
        let result = state.on_dm(&ctx, &dm_frame());

        // The peer said no.  That is a disconnect the peer began, not
        // a timeout: nothing more is sent and T1 stops.
        let (next, effects) = result;
        assert_eq!(next, Disconnected);
        assert_eq!(
            effects,
            Effects {
                transmit: Vec::new(),
                timers: Timers::One(TimerControl::Stop(TimerId::T1)),
                indications: vec![Indication::Disconnect {
                    remote: ctx.remote_id
                }],
                round_trip: RoundTrip::None,
            }
        );
    }

    #[test]
    fn awaiting_t1_retries_when_under_n2() {
        let ctx = test_ctx();
        let t1 = ctx.timing.t1();
        let state = SabmeSent {
            retry_count: 0,
            asked: PhantomData,
        };
        let result = state.on_t1_expired(&ctx);

        let Retry::Again(next, effects) = result else {
            panic!("expected Retry");
        };
        assert_eq!(next.retry_count, 1);

        let [ref frame] = effects.transmit[..] else {
            panic!("expected Send");
        };
        assert_eq!(
            frame.control,
            ControlField::U {
                kind: UnnumberedKind::Sabme,
                poll_final: PollFinal::Poll(Poll::Poll),
            }
        );
        assert_eq!(
            effects.timers,
            Timers::One(TimerControl::Start(TimerId::T1, t1))
        );
    }

    #[test]
    fn a_silent_peer_costs_xid_commands_and_then_a_sabm() {
        // A station that answers nothing is not a station that refuses,
        // so under auto the connection is made with SABM, which is the
        // least it could be asked for.  The XIDs are what asking cost.
        let mut ctx = test_ctx();
        let mut state = XidSent { retry_count: 0 };
        for _ in 0..ctx.params.xid_max_retries {
            let XidSentT1Result::Retry(next, effects) = state.on_t1_expired(&mut ctx) else {
                panic!("expected another XID");
            };
            let [ref frame] = effects.transmit[..] else {
                panic!("expected Send");
            };
            assert_eq!(
                frame.control,
                ControlField::U {
                    kind: UnnumberedKind::Xid,
                    poll_final: PollFinal::Poll(Poll::Poll),
                }
            );
            state = next;
        }

        let XidSentT1Result::Asked(ConnectRequestResult::Sabm(next, effects)) =
            state.on_t1_expired(&mut ctx)
        else {
            panic!("expected the SABM");
        };
        assert_eq!(
            next,
            SabmSent {
                retry_count: 0,
                asked: PhantomData,
            }
        );
        assert_eq!(
            ctx.params.modulus,
            Modulus::Mod8,
            "6.3.2's default set, modulo 8 among it"
        );
        let [ref frame] = effects.transmit[..] else {
            panic!("expected Send");
        };
        assert_eq!(
            frame.control,
            ControlField::U {
                kind: UnnumberedKind::Sabm,
                poll_final: PollFinal::Poll(Poll::Poll),
            }
        );
    }

    #[test]
    fn a_silent_peer_the_operator_called_v22_is_a_failed_call() {
        let mut ctx = test_ctx();
        ctx.version = Version::V22;
        let state = XidSent {
            retry_count: ctx.params.xid_max_retries,
        };
        let XidSentT1Result::GiveUp(next, effects) = state.on_t1_expired(&mut ctx) else {
            panic!("v22 does not settle for less");
        };
        assert_eq!(next, Disconnected);
        assert_eq!(
            effects.indications,
            vec![Indication::Error { code: ErrorCode::G }]
        );
    }

    #[test]
    fn a_frmr_or_dm_to_our_xid_makes_the_v2_0_connection() {
        // LinBPQ answers an XID with FRMR; Linux net/ax25 has no XID
        // code at all and answers DM.  Both mean the same thing, and
        // 6.3.2 says what to do with it: the default set, modulo 8
        // among it, and the connection made with SABM.
        for kind in [UnnumberedKind::Frmr, UnnumberedKind::Dm] {
            let mut ctx = test_ctx();
            ctx.params.modulus = Modulus::Mod128;
            let answer = Frame::response_u(
                station::Id::try_from("NJ7P").unwrap(),
                station::Id::try_from("N7LEM").unwrap(),
                kind,
                Final::Final,
            );
            let state = XidSent { retry_count: 0 };
            let result = match kind {
                UnnumberedKind::Frmr => state.on_frmr(&mut ctx, &answer),
                _ => state.on_dm(&mut ctx, &answer),
            };
            let ConnectRequestResult::Sabm(next, effects) = result else {
                panic!("expected the SABM for {kind:?}");
            };
            assert_eq!(
                next,
                SabmSent {
                    retry_count: 0,
                    asked: PhantomData,
                }
            );
            assert_eq!(ctx.params.modulus, Modulus::Mod8);
            let [ref frame] = effects.transmit[..] else {
                panic!("expected Send");
            };
            assert_eq!(
                frame.control,
                ControlField::U {
                    kind: UnnumberedKind::Sabm,
                    poll_final: PollFinal::Poll(Poll::Poll),
                }
            );
        }
    }

    #[test]
    fn an_xid_response_that_agrees_to_mod_128_makes_the_v2_2_connection() {
        let mut ctx = test_ctx();
        let peer = super::super::xid::XidParams::capabilities(&ctx.params, true);
        let mut answer = Frame::response_u(
            station::Id::try_from("NJ7P").unwrap(),
            station::Id::try_from("N7LEM").unwrap(),
            UnnumberedKind::Xid,
            Final::Final,
        );
        answer.info = Bytes::from(peer.encode());

        let ConnectRequestResult::Sabme(next, effects) =
            XidSent { retry_count: 0 }.on_xid_response(&mut ctx, &answer)
        else {
            panic!("both said modulo 128, so the connection is made with SABME");
        };
        assert_eq!(
            next,
            SabmeSent {
                retry_count: 0,
                asked: PhantomData,
            }
        );
        assert_eq!(ctx.params.modulus, Modulus::Mod128);
        let [ref frame] = effects.transmit[..] else {
            panic!("expected Send");
        };
        assert_eq!(
            frame.control,
            ControlField::U {
                kind: UnnumberedKind::Sabme,
                poll_final: PollFinal::Poll(Poll::Poll),
            }
        );
    }

    #[test]
    fn an_xid_response_that_asks_for_mod_8_makes_the_v2_0_connection() {
        // A v2.2 station may still want modulo 8, and what both agree
        // to is what the link is made with.
        let mut ctx = test_ctx();
        let peer = super::super::xid::XidParams::capabilities(&ctx.params, false);
        let mut answer = Frame::response_u(
            station::Id::try_from("NJ7P").unwrap(),
            station::Id::try_from("N7LEM").unwrap(),
            UnnumberedKind::Xid,
            Final::Final,
        );
        answer.info = Bytes::from(peer.encode());

        let ConnectRequestResult::Sabm(next, _) =
            XidSent { retry_count: 0 }.on_xid_response(&mut ctx, &answer)
        else {
            panic!("modulo 8 is what they agreed to");
        };
        assert_eq!(
            next,
            SabmSent {
                retry_count: 0,
                asked: PhantomData,
            }
        );
        assert_eq!(ctx.params.modulus, Modulus::Mod8);
    }

    #[test]
    fn awaiting_t1_gives_up_at_n2() {
        let ctx = test_ctx();
        let state = SabmeSent {
            retry_count: ctx.params.max_retries,
            asked: PhantomData,
        };
        let result = state.on_t1_expired(&ctx);

        let Retry::GiveUp(next, effects) = result else {
            panic!("expected GiveUp");
        };
        assert_eq!(next, Disconnected);
        assert_eq!(
            effects.indications,
            vec![Indication::Error { code: ErrorCode::G }]
        );
    }

    // --- AwaitingRelease transitions ---

    #[test]
    fn awaiting_release_on_ua() {
        let ctx = test_ctx();
        let state = AwaitingRelease { retry_count: 0 };
        let (next, effects) = state.on_ua(&ctx, &ua_frame());

        assert_eq!(next, Disconnected);
        assert_eq!(effects.timers, Timers::One(TimerControl::Stop(TimerId::T1)));
        assert_eq!(effects.indications, vec![Indication::DisconnectConfirm]);
    }

    #[test]
    fn awaiting_release_on_dm() {
        let ctx = test_ctx();
        let state = AwaitingRelease { retry_count: 0 };
        let (next, effects) = state.on_dm(&ctx, &dm_frame());

        assert_eq!(next, Disconnected);
        assert_eq!(effects.timers, Timers::One(TimerControl::Stop(TimerId::T1)));
        assert_eq!(effects.indications, vec![Indication::DisconnectConfirm]);
    }

    #[test]
    fn awaiting_release_t1_retries() {
        let ctx = test_ctx();
        let t1 = ctx.timing.t1();
        let state = AwaitingRelease { retry_count: 0 };
        let result = state.on_t1_expired(&ctx);

        let Retry::Again(next, effects) = result else {
            panic!("expected Retry");
        };
        assert_eq!(next.retry_count, 1);

        let [ref disc] = effects.transmit[..] else {
            panic!("expected Send");
        };
        assert_eq!(
            disc.control,
            ControlField::U {
                kind: UnnumberedKind::Disc,
                poll_final: PollFinal::Poll(Poll::Poll),
            }
        );
        assert_eq!(
            effects.timers,
            Timers::One(TimerControl::Start(TimerId::T1, t1))
        );
    }

    #[test]
    fn awaiting_release_t1_gives_up() {
        let ctx = test_ctx();
        let state = AwaitingRelease {
            retry_count: ctx.params.max_retries,
        };
        let result = state.on_t1_expired(&ctx);

        let Retry::GiveUp(next, effects) = result else {
            panic!("expected GiveUp");
        };
        assert_eq!(next, Disconnected);
        assert_eq!(
            effects.indications,
            vec![Indication::Error { code: ErrorCode::H }]
        );
    }

    // --- Connected I-frame send/receive ---

    /// An I-frame from the peer that polls: it wants an answer now.
    fn poll_i_frame(ns: u8, nr: u8, data: &[u8]) -> Frame {
        let mut frame = inbound_i_frame(ns, nr, data);
        if let ControlField::I { ref mut poll, .. } = frame.control {
            *poll = Poll::Poll;
        }
        frame
    }

    fn inbound_i_frame(ns: u8, nr: u8, data: &[u8]) -> Frame {
        Frame {
            path: Path::command(
                station::Id::try_from("NJ7P").unwrap(),
                station::Id::try_from("N7LEM").unwrap(),
            ),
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
        let mut conn = default_connected();
        let _effects = conn
            .on_data_request(
                &ctx,
                super::super::Pid::NoLayer3,
                Bytes::from_static(b"hello"),
            )
            .unwrap();

        // I-frame: N(S)=0, N(R)=0, command, P=0
        let frames = conn.take_frames();
        assert_eq!(frames.len(), 1);
        let frame = &frames[0];
        assert!(frame.path.dst.c_or_h); // command
        assert!(!frame.path.src.c_or_h);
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
        let mut conn = default_connected();
        let _ = conn.on_data_request(
            &ctx,
            super::super::Pid::NoLayer3,
            Bytes::from_static(b"first"),
        );
        assert_eq!(conn.vs().value(), 1);

        let _ = conn.on_data_request(
            &ctx,
            super::super::Pid::NoLayer3,
            Bytes::from_static(b"second"),
        );
        assert_eq!(conn.vs().value(), 2);
    }

    #[test]
    fn connected_send_starts_t1() {
        let ctx = test_ctx();
        let mut conn = default_connected();
        let effects = conn
            .on_data_request(
                &ctx,
                super::super::Pid::NoLayer3,
                Bytes::from_static(b"data"),
            )
            .unwrap();

        assert!(matches!(
            effects.timers,
            Timers::One(TimerControl::Start(TimerId::T1, _))
        ));
    }

    #[test]
    fn connected_send_window_full() {
        // Send window capacity = tx_window ring buffer size.
        let mut ctx = test_ctx();
        ctx.params.window_size = WindowSize::new(2, Modulus::Mod8).unwrap();
        let mut conn = Connected::initial(
            Modulus::Mod8,
            RejectMode::Rej,
            WindowSize::new(2, Modulus::Mod8).unwrap(),
        );

        // Fill the send window (2 frames per ctx.params.window_size).
        assert!(
            conn.on_data_request(
                &ctx,
                super::super::Pid::NoLayer3,
                Bytes::from_static(b"one")
            )
            .is_ok()
        );
        assert!(
            conn.on_data_request(
                &ctx,
                super::super::Pid::NoLayer3,
                Bytes::from_static(b"two")
            )
            .is_ok()
        );

        // Window full — third send returns None.
        assert!(
            conn.on_data_request(
                &ctx,
                super::super::Pid::NoLayer3,
                Bytes::from_static(b"three")
            )
            .is_err()
        );
    }

    #[test]
    fn connected_receive_i_frame() {
        let ctx = test_ctx();
        let mut conn = default_connected();
        let _ = conn.on_i_frame(&ctx, &inbound_i_frame(0, 0, b"payload"));

        // Data leaves through the window, which is where it is now.
        let (_pid, data) = conn
            .windows
            .rx
            .take_next()
            .expect("frame should be in window");
        assert_eq!(data, Bytes::from_static(b"payload"));
        assert!(
            conn.ack_pending,
            "the peer is owed word of a frame we have, read or not"
        );
    }

    #[test]
    fn connected_receive_out_of_sequence() {
        let ctx = test_ctx();
        let mut conn = default_connected();

        // Expect N(S)=0, receive N(S)=2 — out of sequence.
        let effects = conn.on_i_frame(&ctx, &inbound_i_frame(2, 0, b"skipped"));

        // REJ sent with N(R)=V(R)=0.
        let frames = conn.take_frames();
        assert_eq!(frames.len(), 1);
        let frame = &frames[0];
        assert_eq!(
            frame.control,
            ControlField::S {
                kind: SupervisoryKind::Rej,
                nr: Seq::new(0, Modulus::Mod8).unwrap(),
                poll_final: PollFinal::Final(Final::NotFinal),
            }
        );

        // V(R) unchanged.
        assert_eq!(conn.windows.rx.vr().value(), 0);

        // No data delivered.
        assert!(effects.indications.is_empty());
    }

    #[test]
    fn a_window_past_half_the_modulus_files_nothing_ahead_and_a_stale_copy_never_takes_a_later_frames_place()
     {
        let ctx = test_ctx();
        let mut conn = Connected::initial(
            Modulus::Mod8,
            RejectMode::Rej,
            WindowSize::new(7, Modulus::Mod8).unwrap(),
        );
        for (ns, text) in [(0u8, &b"0"[..]), (1, b"1")] {
            let _ = conn.on_i_frame(&ctx, &inbound_i_frame(ns, 0, text));
            assert_eq!(
                conn.windows.rx.take_next().map(|(_, d)| d),
                Some(Bytes::from_static(text))
            );
        }
        assert_eq!(conn.windows.rx.vr().value(), 2);

        // A copy of N(S)=0 again, two behind: at k = 7 it looks six
        // ahead as well, so it is not filed; REJ says where we are.
        let _ = conn.on_i_frame(&ctx, &inbound_i_frame(0, 0, b"0 again"));
        assert_eq!(
            conn.windows.rx.occupancy(),
            0,
            "a stale copy is not filed ahead"
        );
        let frames = conn.take_frames();
        assert_eq!(frames.len(), 1);
        assert_eq!(
            frames[0].control,
            ControlField::S {
                kind: SupervisoryKind::Rej,
                nr: Seq::new(2, Modulus::Mod8).unwrap(),
                poll_final: PollFinal::Final(Final::NotFinal),
            }
        );

        // A frame one ahead is just as ambiguous at this window: not
        // filed either, and the reject exception stands until V(R)
        // moves on.
        let _ = conn.on_i_frame(&ctx, &inbound_i_frame(3, 0, b"3"));
        assert_eq!(conn.windows.rx.occupancy(), 0);
        assert!(conn.take_frames().is_empty());

        // The frame we wanted arrives and is delivered; the stale
        // copy's data is nowhere in what the session reads.
        let _ = conn.on_i_frame(&ctx, &inbound_i_frame(2, 0, b"2"));
        assert_eq!(
            conn.windows.rx.take_next().map(|(_, d)| d),
            Some(Bytes::from_static(b"2"))
        );
        assert_eq!(conn.windows.rx.take_next(), None);
        assert_eq!(conn.windows.rx.vr().value(), 3);
    }

    #[test]
    fn a_window_within_half_the_modulus_still_files_a_frame_ahead() {
        let ctx = test_ctx();
        let mut conn = default_connected();
        let _ = conn.on_i_frame(&ctx, &inbound_i_frame(3, 0, b"3"));
        assert_eq!(
            conn.windows.rx.occupancy(),
            1,
            "three ahead at k = 4 is unambiguous"
        );
        assert_eq!(conn.windows.rx.vr().value(), 0);
    }

    #[test]
    fn connected_receive_updates_va() {
        let ctx = test_ctx();
        let mut conn = default_connected();

        // Send two frames so V(S)=2.
        let _ = conn.on_data_request(&ctx, super::super::Pid::NoLayer3, Bytes::from_static(b"a"));
        let _ = conn.on_data_request(&ctx, super::super::Pid::NoLayer3, Bytes::from_static(b"b"));
        assert_eq!(conn.vs().value(), 2);
        assert_eq!(conn.va().value(), 0);

        assert_eq!(conn.windows.tx.outstanding() as usize, 2);

        // Receive I-frame with N(R)=2 — peer acks both our frames.
        let _ = conn.on_i_frame(&ctx, &inbound_i_frame(0, 2, b"reply"));
        assert_eq!(conn.va().value(), 2);
        // Acknowledged frames drained from pending queue.
        assert!(conn.windows.tx.outstanding() == 0);
    }

    #[test]
    fn connected_rr_drains_pending() {
        let ctx = test_ctx();
        let mut conn = default_connected();
        let _ = conn.on_data_request(&ctx, super::super::Pid::NoLayer3, Bytes::from_static(b"a"));
        let _ = conn.on_data_request(&ctx, super::super::Pid::NoLayer3, Bytes::from_static(b"b"));
        let _ = conn.on_data_request(&ctx, super::super::Pid::NoLayer3, Bytes::from_static(b"c"));
        assert_eq!(conn.windows.tx.outstanding() as usize, 3);

        // RR N(R)=2 — acks frames 0 and 1, frame 2 still pending.
        let _ = conn.on_s_frame(&ctx, &inbound_s_frame(SupervisoryKind::Rr, 2, false));
        assert_eq!(conn.va().value(), 2);
        assert_eq!(conn.windows.tx.outstanding() as usize, 1);
        assert_eq!(&conn.windows.tx.pending_data(0).unwrap()[..], b"c");
    }

    #[test]
    fn pending_ns_derived_from_position() {
        // After removing ns from PendingIframe, the sequence number
        // is derived from va + index.  Verify this after partial ack.
        let ctx = test_ctx();
        let mut conn = default_connected();

        // Send 4 frames: N(S) = 0, 1, 2, 3.
        for msg in [b"a", b"b", b"c", b"d"] {
            let _ = conn
                .on_data_request(&ctx, super::super::Pid::NoLayer3, Bytes::from_static(msg))
                .unwrap();
        }
        assert_eq!(conn.windows.tx.outstanding() as usize, 4);

        // Ack first 2: V(A) advances to 2.
        let _ = conn.on_s_frame(&ctx, &inbound_s_frame(SupervisoryKind::Rr, 2, false));
        assert_eq!(conn.va().value(), 2);
        assert_eq!(conn.windows.tx.outstanding() as usize, 2);

        // Remaining frames have N(S) = 2 and 3 (derived from va + index).
        assert_eq!(conn.windows.tx.pending_ns(0).value(), 2);
        assert_eq!(conn.windows.tx.pending_ns(1).value(), 3);
        assert_eq!(&conn.windows.tx.pending_data(0).unwrap()[..], b"c");
        assert_eq!(&conn.windows.tx.pending_data(1).unwrap()[..], b"d");
    }

    #[test]
    fn i_frame_exceeding_max_info_len_error_o() {
        let ctx = test_ctx();
        let mut conn = default_connected();

        // max_info_len is 256 (v2.0 default). Send I-frame with 257 bytes.
        let oversized = vec![0xAA; 257];
        let effects = conn.on_i_frame(
            &ctx,
            &inbound_i_frame_with_pid(0, 0, super::super::Pid::NoLayer3, &oversized),
        );

        // Error O: exceeds max length. Frame not inserted.
        assert_eq!(
            effects.indications,
            vec![Indication::Error { code: ErrorCode::O }],
        );
        assert!(
            conn.windows.rx.take_next().is_none(),
            "oversized frame should not be buffered"
        );
    }

    #[test]
    fn connected_receive_invalid_nr_is_error_j() {
        let ctx = test_ctx();
        let mut conn = default_connected();

        let effects = conn.on_i_frame(&ctx, &inbound_i_frame(0, 5, b"bad_nr"));

        assert_eq!(
            effects.indications,
            vec![Indication::Error { code: ErrorCode::J }]
        );
        assert_eq!(conn.va().value(), 0);
    }

    // --- Receive window integration ---

    #[test]
    fn recv_window_in_order_frame_inserts_no_data_indication() {
        // In-order I-frame goes into the receive window, NOT into
        // effects.indication.  Session pulls via take_next().
        let ctx = test_ctx();
        let mut conn = default_connected();

        let _effects = conn.on_i_frame(&ctx, &inbound_i_frame(0, 0, b"hello"));

        // Frame is in the window, which is how it is delivered.
        let (_pid, data) = conn
            .windows
            .rx
            .take_next()
            .expect("frame should be in window");
        assert_eq!(data, Bytes::from_static(b"hello"));
        assert!(
            conn.ack_pending,
            "the peer is owed word of a frame we have, read or not"
        );
    }

    #[test]
    fn recv_window_out_of_order_buffered_rej() {
        // Out-of-order frame is buffered.  REJ sent for the gap.
        let ctx = test_ctx();
        let mut conn = default_connected();

        let _effects = conn.on_i_frame(&ctx, &inbound_i_frame(1, 0, b"second"));

        // Frame buffered, not delivered (gap at 0).
        assert!(conn.windows.rx.take_next().is_none());
        // REJ sent.
        let frames = conn.take_frames();
        assert_eq!(frames.len(), 1);
        let frame = &frames[0];
        assert_eq!(
            frame.control,
            ControlField::S {
                kind: SupervisoryKind::Rej,
                nr: Seq::zero(Modulus::Mod8),
                poll_final: PollFinal::Final(Final::NotFinal),
            }
        );
        assert!(conn.reject_exception);
    }

    #[test]
    fn recv_window_below_low_sends_rr() {
        // N(S) below low (already consumed) → RR(low).
        let ctx = test_ctx();
        let mut conn = default_connected();

        // Insert and consume frame 0 to advance low to 1.
        let _ = conn.on_i_frame(&ctx, &inbound_i_frame(0, 0, b"first"));
        conn.windows.rx.take_next();

        // Now frame 0 arrives again (retransmit).
        let _effects = conn.on_i_frame(&ctx, &inbound_i_frame(0, 0, b"first"));

        // RR with our current low (== V(R) == 1).
        let frames = conn.take_frames();
        assert_eq!(frames.len(), 1);
        let frame = &frames[0];
        assert_eq!(
            frame.control,
            ControlField::S {
                kind: SupervisoryKind::Rr,
                nr: Seq::new(1, Modulus::Mod8).unwrap(),
                poll_final: PollFinal::Final(Final::NotFinal),
            }
        );
    }

    #[test]
    fn recv_window_full_sends_rnr() {
        // Window full → RNR.
        let ctx = test_ctx();
        let mut conn = Connected::initial(
            Modulus::Mod8,
            RejectMode::Rej,
            WindowSize::new(3, Modulus::Mod8).unwrap(),
        );

        // Fill 3-slot window.
        let _ = conn.on_i_frame(&ctx, &inbound_i_frame(0, 0, b"a"));
        let _ = conn.on_i_frame(&ctx, &inbound_i_frame(1, 0, b"b"));
        let _ = conn.on_i_frame(&ctx, &inbound_i_frame(2, 0, b"c"));

        // Next frame can't fit.
        let _effects = conn.on_i_frame(&ctx, &inbound_i_frame(3, 0, b"d"));

        // Two RNRs: the one the third frame's arrival prompted, since
        // it filled the window, and the one that refuses the fourth.
        // Both name three received.
        let frames = conn.take_frames();
        assert_eq!(
            frames
                .iter()
                .map(|f| f.control)
                .collect::<std::vec::Vec<_>>(),
            std::vec![
                ControlField::S {
                    kind: SupervisoryKind::Rnr,
                    nr: Seq::new(3, Modulus::Mod8).unwrap(),
                    poll_final: PollFinal::Final(Final::NotFinal),
                };
                2
            ]
        );
        assert!(conn.flow.rx_busy());
    }

    #[test]
    fn a_frame_the_window_holds_is_acknowledged_before_the_session_reads_it() {
        let ctx = test_ctx();
        let mut conn = default_connected();

        // The peer sends one, and polls with the next.  What we
        // acknowledge is what we have, not what the session has read:
        // a peer cannot tell a frame we are holding from one it lost.
        let _ = conn.on_i_frame(&ctx, &inbound_i_frame(0, 0, b"a"));
        let _ = conn.on_i_frame(&ctx, &poll_i_frame(1, 0, b"b"));
        let frames = conn.take_frames();
        assert_eq!(
            frames.last().map(|f| f.control),
            Some(ControlField::S {
                kind: SupervisoryKind::Rr,
                nr: Seq::new(2, Modulus::Mod8).unwrap(),
                poll_final: PollFinal::Final(Final::Final),
            }),
            "both are ours, and N(R) says so"
        );
        assert!(!conn.flow.rx_busy(), "two of four slots is not busy");

        // The session reads them at its own pace, and that changes
        // nothing on the wire: they were acknowledged when they came.
        assert!(conn.take_rx_data(&ctx).is_some());
        assert!(conn.take_rx_data(&ctx).is_some());
        assert!(conn.take_rx_data(&ctx).is_none());
    }

    #[test]
    fn a_window_the_session_has_not_emptied_says_so_with_rnr() {
        let ctx = test_ctx();
        let mut conn = default_connected();

        // Four frames fill the window, and all four are acknowledged.
        // The last says the receiver cannot take more: that is what
        // RNR is for, and the peer waits rather than retransmitting.
        for ns in 0u8..4 {
            let _ = conn.on_i_frame(&ctx, &inbound_i_frame(ns, 0, b"x"));
        }
        let frames = conn.take_frames();
        assert_eq!(
            frames.last().map(|f| f.control),
            Some(ControlField::S {
                kind: SupervisoryKind::Rnr,
                nr: Seq::new(4, Modulus::Mod8).unwrap(),
                poll_final: PollFinal::Final(Final::NotFinal),
            }),
            "four received, four acknowledged, and no room for a fifth"
        );
        assert!(conn.flow.rx_busy());

        // The session takes one: there is room again, and the peer is
        // told with an RR at the same N(R).
        let (_, _, effects) = conn.take_rx_data(&ctx).expect("a frame to take");
        assert_eq!(
            effects.transmit.last().map(|f| f.control),
            Some(ControlField::S {
                kind: SupervisoryKind::Rr,
                nr: Seq::new(4, Modulus::Mod8).unwrap(),
                poll_final: PollFinal::Final(Final::NotFinal),
            })
        );
        assert!(!conn.flow.rx_busy());
    }

    /// Window=4 (Mod8 default, = modulus/2): the is_full() guard must
    /// fire before the distance heuristic.  Without it, ns=4 has
    /// distance=4 >= modulus/2=4 and would be misclassified as "below low."
    #[test]
    fn recv_window_full_at_modulus_half_sends_rnr() {
        let ctx = test_ctx();
        let mut conn = default_connected(); // window=4, Mod8

        // Fill all 4 slots.
        for ns in 0u8..4 {
            let _ = conn.on_i_frame(&ctx, &inbound_i_frame(ns, 0, b"x"));
        }
        assert!(conn.windows.rx.is_full());

        // ns=4: distance=4=modulus/2.  Without is_full() guard, this
        // would hit "below low" and produce RR instead of RNR.
        let _effects = conn.on_i_frame(&ctx, &inbound_i_frame(4, 0, b"y"));

        let frames = conn.take_frames();
        assert!(
            frames.iter().all(|f| matches!(
                f.control,
                ControlField::S {
                    kind: SupervisoryKind::Rnr,
                    ..
                }
            )),
            "expected RNRs, got {:?}",
            frames
                .iter()
                .map(|f| f.control)
                .collect::<std::vec::Vec<_>>()
        );
        assert!(conn.flow.rx_busy());
    }

    /// Above-window frame when window is NOT full: distance >= window_size
    /// but < modulus/2.  Peer skipped sequence numbers — sequencing error,
    /// not flow control.  Sends REJ per AX.25 §4.3.2.4.
    #[test]
    fn recv_window_above_window_not_full_sends_rej() {
        let ctx = test_ctx();
        let mut conn = Connected::initial(
            Modulus::Mod8,
            RejectMode::Rej,
            WindowSize::new(3, Modulus::Mod8).unwrap(),
        );

        // Insert frames 0 and 1 — window has 2 of 3 slots occupied.
        let _ = conn.on_i_frame(&ctx, &inbound_i_frame(0, 0, b"a"));
        let _ = conn.on_i_frame(&ctx, &inbound_i_frame(1, 0, b"b"));
        assert!(!conn.windows.rx.is_full());

        // ns=3: distance=3=window_size.  Outside window but < modulus/2=4.
        // Peer jumped ahead — trigger REJ, not RxBusy.
        let effects = conn.on_i_frame(&ctx, &inbound_i_frame(3, 0, b"c"));

        let frames = conn.take_frames();
        assert_eq!(frames.len(), 1);
        let frame = &frames[0];
        assert!(
            matches!(
                frame.control,
                ControlField::S {
                    kind: SupervisoryKind::Rej,
                    ..
                }
            ),
            "expected REJ for above-window frame, got {:?}",
            frame.control
        );
        assert!(!conn.flow.rx_busy(), "above-window should not enter RxBusy");
        assert!(conn.reject_exception, "reject_exception should be set");
        // Error P: N(S) out of window.
        assert_eq!(
            effects.indications,
            vec![Indication::Error { code: ErrorCode::P }],
        );

        // ns=4: distance=4=modulus/2 → "below low" (stale), sends RR.
        // No duplicate REJ because this frame takes a different code path.
        let _effects2 = conn.on_i_frame(&ctx, &inbound_i_frame(4, 0, b"d"));
        let frames2 = conn.take_frames();
        assert_eq!(frames2.len(), 1);
        let frame2 = &frames2[0];
        assert!(
            matches!(
                frame2.control,
                ControlField::S {
                    kind: SupervisoryKind::Rr,
                    ..
                }
            ),
            "stale frame should get RR, got {:?}",
            frame2.control
        );
    }

    #[test]
    fn take_rx_data_delivers_and_syncs_vr() {
        let ctx = test_ctx();
        let mut conn = default_connected();

        // Insert frame 0.
        let _ = conn.on_i_frame(&ctx, &inbound_i_frame(0, 0, b"hello"));

        // take_rx_data returns the frame and syncs vr.
        let (_pid, data, effects) = conn.take_rx_data(&ctx).expect("data should be available");
        assert_eq!(&data[..], b"hello");
        assert_eq!(
            conn.windows.rx.vr().value(),
            1,
            "acknowledged when it arrived"
        );
        // Not busy, and nothing is owed by the taking: the peer was
        // told what we had when we had it.
        assert_eq!(effects, Effects::EMPTY);
    }

    #[test]
    fn take_rx_data_clears_rx_busy_and_sends_rr() {
        let ctx = test_ctx();
        let mut conn = Connected::initial(
            Modulus::Mod8,
            RejectMode::Rej,
            WindowSize::new(3, Modulus::Mod8).unwrap(),
        );

        // Fill 3-slot window.
        let _ = conn.on_i_frame(&ctx, &inbound_i_frame(0, 0, b"a"));
        let _ = conn.on_i_frame(&ctx, &inbound_i_frame(1, 0, b"b"));
        let _ = conn.on_i_frame(&ctx, &inbound_i_frame(2, 0, b"c"));

        // Trigger RxBusy by receiving a 4th frame.
        let _ = conn.on_i_frame(&ctx, &inbound_i_frame(3, 0, b"d"));
        assert!(conn.flow.rx_busy());

        // Drain the RNRs the busy condition pushed.
        let _ = conn.take_frames();

        // Consume one frame — clears RxBusy, produces RR.
        let (_pid, data, effects) = conn.take_rx_data(&ctx).expect("data available");
        assert_eq!(&data[..], b"a");
        assert!(!conn.flow.rx_busy());
        assert_eq!(conn.flow, FlowState::Ready);

        // The RR names the three we have, which is what it named
        // before: what changed is that there is room again.
        let frames = effects.transmit;
        assert_eq!(frames.len(), 1);
        let frame = &frames[0];
        assert_eq!(
            frame.control,
            ControlField::S {
                kind: SupervisoryKind::Rr,
                nr: Seq::new(3, Modulus::Mod8).unwrap(),
                poll_final: PollFinal::Final(Final::NotFinal),
            }
        );
    }

    #[test]
    fn take_rx_data_returns_none_on_gap() {
        let ctx = test_ctx();
        let mut conn = default_connected();

        // Insert frame 1 (gap at 0).
        let _ = conn.on_i_frame(&ctx, &inbound_i_frame(1, 0, b"b"));

        // take_rx_data returns None — gap at head.
        assert!(conn.take_rx_data(&ctx).is_none());
    }

    #[test]
    fn recv_window_srej_for_newly_revealed_gap() {
        // SREJ mode: out-of-order frame sends SREJ for the newly
        // revealed gap (contiguous range old_high.next()..ns).
        let ctx = test_ctx();
        let mut conn = Connected::initial(
            Modulus::Mod8,
            RejectMode::Srej,
            WindowSize::new(4, Modulus::Mod8).unwrap(),
        );

        // Frame 0 first (in order, no gap).
        let _ = conn.on_i_frame(&ctx, &inbound_i_frame(0, 0, b"a"));

        // Frame 2 arrives — gap at 1.
        let _effects = conn.on_i_frame(&ctx, &inbound_i_frame(2, 0, b"c"));

        let frames = conn.take_frames();
        assert_eq!(frames.len(), 1);
        let frame = &frames[0];
        assert_eq!(
            frame.control,
            ControlField::S {
                kind: SupervisoryKind::Srej,
                nr: Seq::new(1, Modulus::Mod8).unwrap(),
                poll_final: PollFinal::Final(Final::NotFinal),
            }
        );
    }

    #[test]
    fn recv_window_srej_not_repeated_for_known_gap() {
        // Subsequent frames after a gap don't re-SREJ for the same gap.
        let ctx = test_ctx();
        let mut conn = Connected::initial(
            Modulus::Mod8,
            RejectMode::Srej,
            WindowSize::new(4, Modulus::Mod8).unwrap(),
        );

        // Frame 1 reveals gap at 0 → SREJ(0).
        let _effects = conn.on_i_frame(&ctx, &inbound_i_frame(1, 0, b"b"));
        assert_eq!(conn.take_frames().len(), 1);

        // Frame 2 arrives — no NEW gap (0 already SREJ'd, 1 already received).
        let effects = conn.on_i_frame(&ctx, &inbound_i_frame(2, 0, b"c"));

        // No transmit — no new gaps to report.
        assert!(effects.transmit.is_empty());
    }

    #[test]
    fn recv_window_srej_gap_fill_no_spurious_reject() {
        // SREJ mode: filling a known gap should NOT send another
        // reject.  old_high doesn't move on gap-fill, so the
        // ns.distance_from(old_high) wraps to a large value unless
        // we guard against it.
        let ctx = test_ctx();
        let mut conn = Connected::initial(
            Modulus::Mod8,
            RejectMode::Srej,
            WindowSize::new(4, Modulus::Mod8).unwrap(),
        );

        // Frame 2 arrives — SREJ(0), SREJ(1) for the gap.
        let _ = conn.on_i_frame(&ctx, &inbound_i_frame(2, 0, b"c"));

        // Frame 1 fills part of the gap — should be silent.
        let effects = conn.on_i_frame(&ctx, &inbound_i_frame(1, 0, b"b"));
        assert!(effects.transmit.is_empty());

        // Frame 0 fills the rest — should also be silent.
        let effects = conn.on_i_frame(&ctx, &inbound_i_frame(0, 0, b"a"));
        assert!(effects.transmit.is_empty());
    }

    #[test]
    fn recv_window_srej_large_gap_falls_back_to_rej() {
        // Gap larger than half the window → fall back to REJ.
        let ctx = test_ctx();
        let mut conn = Connected::initial(
            Modulus::Mod8,
            RejectMode::Srej,
            WindowSize::new(4, Modulus::Mod8).unwrap(),
        );

        // Frame 3 arrives with low=0 → gap of 3 (> half of 4) → REJ.
        let _effects = conn.on_i_frame(&ctx, &inbound_i_frame(3, 0, b"d"));

        let frames = conn.take_frames();
        assert_eq!(frames.len(), 1);
        let frame = &frames[0];
        assert_eq!(
            frame.control,
            ControlField::S {
                kind: SupervisoryKind::Rej,
                nr: Seq::zero(Modulus::Mod8),
                poll_final: PollFinal::Final(Final::NotFinal),
            }
        );
    }

    #[test]
    fn recv_window_srej_window4_gap_fill() {
        // SREJ with default window=4 (not 7).
        let ctx = test_ctx();
        let mut conn = default_connected();
        // default_connected is Mod8/Rej — override to SREJ.
        conn.reject_mode = RejectMode::Srej;

        // Frame 0 in order.
        let _ = conn.on_i_frame(&ctx, &inbound_i_frame(0, 0, b"a"));

        // Frame 2: gap at 1 → SREJ(1).
        let _effects = conn.on_i_frame(&ctx, &inbound_i_frame(2, 0, b"c"));
        let frames = conn.take_frames();
        assert_eq!(frames.len(), 1);
        let frame = &frames[0];
        assert_eq!(
            frame.control,
            ControlField::S {
                kind: SupervisoryKind::Srej,
                nr: Seq::new(1, Modulus::Mod8).unwrap(),
                poll_final: PollFinal::Final(Final::NotFinal),
            }
        );

        // Fill the gap with frame 1 — silent.
        let effects = conn.on_i_frame(&ctx, &inbound_i_frame(1, 0, b"b"));
        assert!(effects.transmit.is_empty());
    }

    #[test]
    fn recv_window_srej_window4_large_gap_falls_back() {
        // Window=4, half=2.  Gap of 3 should fall back to REJ.
        let ctx = test_ctx();
        let mut conn = default_connected();
        conn.reject_mode = RejectMode::Srej;

        // Frame 3 arrives with low=0 → gap of 3 (> half of 4) → REJ.
        let _effects = conn.on_i_frame(&ctx, &inbound_i_frame(3, 0, b"d"));
        let frames = conn.take_frames();
        assert_eq!(frames.len(), 1);
        let frame = &frames[0];
        assert_eq!(
            frame.control,
            ControlField::S {
                kind: SupervisoryKind::Rej,
                nr: Seq::zero(Modulus::Mod8),
                poll_final: PollFinal::Final(Final::NotFinal),
            }
        );
    }

    // --- Connected supervisory frame handling ---

    fn inbound_s_frame(kind: SupervisoryKind, nr: u8, poll: bool) -> Frame {
        Frame {
            path: Path::command(
                station::Id::try_from("NJ7P").unwrap(),
                station::Id::try_from("N7LEM").unwrap(),
            ),
            control: ControlField::S {
                kind,
                nr: Seq::new(nr, Modulus::Mod8).unwrap(),
                poll_final: PollFinal::Poll(if poll { Poll::Poll } else { Poll::NoPoll }),
            },
            pid: None,
            info: Bytes::new(),
        }
    }

    #[test]
    fn connected_rr_advances_va() {
        let ctx = test_ctx();
        let mut conn = default_connected();

        // Send 3 frames: V(S)=3, V(A)=0.
        for i in 0..3 {
            let _ = conn.on_data_request(&ctx, super::super::Pid::NoLayer3, Bytes::from(vec![i]));
        }
        assert_eq!(conn.vs().value(), 3);

        // RR N(R)=2 → V(A) advances to 2.
        let effects = conn.on_s_frame(&ctx, &inbound_s_frame(SupervisoryKind::Rr, 2, false));
        assert_eq!(conn.va().value(), 2);

        // Still have frame 2 outstanding, so T1 not stopped.
        assert_eq!(effects.timers, Timers::None);
    }

    #[test]
    fn connected_rr_all_acked_stops_t1() {
        let ctx = test_ctx();
        let mut conn = default_connected();

        // Send 2 frames.
        let _ = conn.on_data_request(&ctx, super::super::Pid::NoLayer3, Bytes::from_static(b"a"));
        let _ = conn.on_data_request(&ctx, super::super::Pid::NoLayer3, Bytes::from_static(b"b"));

        // RR N(R)=2 → all acked, T1 stopped.
        let effects = conn.on_s_frame(&ctx, &inbound_s_frame(SupervisoryKind::Rr, 2, false));
        assert_eq!(conn.va().value(), 2);
        assert_eq!(effects.timers, Timers::One(TimerControl::Stop(TimerId::T1)));
    }

    #[test]
    fn connected_rnr_sets_tx_busy() {
        let ctx = test_ctx();
        let mut conn = default_connected();

        let _ = conn.on_data_request(&ctx, super::super::Pid::NoLayer3, Bytes::from_static(b"a"));
        let _ = conn.on_s_frame(&ctx, &inbound_s_frame(SupervisoryKind::Rnr, 1, false));

        assert!(conn.flow.tx_busy());
        // Can't send while peer is busy.
        assert!(
            conn.on_data_request(&ctx, super::super::Pid::NoLayer3, Bytes::from_static(b"b"))
                .is_err()
        );
    }

    #[test]
    fn connected_s_frame_invalid_nr_is_error_j() {
        let ctx = test_ctx();
        let mut conn = default_connected();

        let effects = conn.on_s_frame(&ctx, &inbound_s_frame(SupervisoryKind::Rr, 5, false));

        assert_eq!(
            effects.indications,
            vec![Indication::Error { code: ErrorCode::J }]
        );
        assert_eq!(conn.va().value(), 0);
    }

    fn connected_mod128() -> (Connected, LinkContext) {
        let ctx = LinkContext::new(
            station::Id::try_from("NJ7P").unwrap(),
            station::Id::try_from("N7LEM").unwrap(),
            NegotiatedParams::defaults_at(Modulus::Mod128),
            std::num::NonZeroU32::new(1200).unwrap(),
        );
        let conn = Connected::initial(Modulus::Mod128, RejectMode::Rej, ctx.params.window_size);
        (conn, ctx)
    }

    fn inbound_i_frame_mod128(ns: u8, nr: u8) -> Frame {
        Frame {
            path: Path::command(
                station::Id::try_from("NJ7P").unwrap(),
                station::Id::try_from("N7LEM").unwrap(),
            ),
            control: ControlField::I {
                ns: Seq::new(ns, Modulus::Mod128).unwrap(),
                nr: Seq::new(nr, Modulus::Mod128).unwrap(),
                poll: Poll::NoPoll,
            },
            pid: Some(super::super::Pid::NoLayer3),
            info: Bytes::from_static(b"x"),
        }
    }

    /// What a mod-8 peer's I-frame looks like on a mod-128 link, which
    /// is the shape ukza-7fy.13 was about: its PID lands where the
    /// second control octet is read, so the N(R) comes out around 120
    /// and nothing else explains it.  Tolerance lets it by, which is
    /// what LinBPQ and Direwolf do and what ukza-gbq holds the question
    /// about; what keeps it from arising is that no such link is made,
    /// the negotiation having settled the modulus before either end
    /// asked for a connection (ax25_collision_negotiated.cfg).
    #[test]
    fn an_impossible_nr_is_reported() {
        let (mut strict, ctx) = connected_mod128();
        let effects = strict.on_i_frame(&ctx, &inbound_i_frame_mod128(0, 120));
        assert_eq!(
            effects.indications,
            vec![Indication::Error { code: ErrorCode::J }],
            "the disagreement is reported, not swallowed"
        );
    }

    #[test]
    fn connected_rej_retransmits() {
        let ctx = test_ctx();
        let mut conn = default_connected();

        // Send 3 frames: N(S) = 0, 1, 2.
        let _ = conn.on_data_request(
            &ctx,
            super::super::Pid::NoLayer3,
            Bytes::from_static(b"zero"),
        );
        let _ = conn.on_data_request(
            &ctx,
            super::super::Pid::NoLayer3,
            Bytes::from_static(b"one"),
        );
        let _ = conn.on_data_request(
            &ctx,
            super::super::Pid::NoLayer3,
            Bytes::from_static(b"two"),
        );
        assert_eq!(conn.vs().value(), 3);

        // Drain the initial I-frames so only retransmits remain.
        let _ = conn.take_frames();

        // REJ N(R)=1 → acks frame 0, retransmit from 1.
        let _effects = conn.on_s_frame(&ctx, &inbound_s_frame(SupervisoryKind::Rej, 1, false));
        assert_eq!(conn.va().value(), 1);

        // Should retransmit frames 1 and 2 (now in the tx_window).
        let frames = conn.take_frames();
        assert_eq!(frames.len(), 2);

        // V(S) stays at 3 (retransmits don't change V(S) — they reuse the
        // original N(S) values).
        assert_eq!(conn.vs().value(), 3);
    }

    #[test]
    fn a_peer_that_rejects_every_burst_is_answered_at_once_only_n2_times() {
        // A REJ has the rest sent again at once, which is its point.
        // A peer that answers every burst with another REJ would
        // otherwise have the link retransmit as fast as the channel
        // takes it and never reach N2, which every other recovery
        // path counts toward (the class of linux-netdev/mod-orphan
        // PR 8; ukza-1nl.25).
        let ctx = test_ctx();
        let mut conn = default_connected();
        for text in [&b"zero"[..], b"one", b"two"] {
            let _ = conn.on_data_request(
                &ctx,
                super::super::Pid::NoLayer3,
                Bytes::copy_from_slice(text),
            );
        }
        let _ = conn.take_frames();
        for _ in 0..ctx.params.max_retries {
            let _ = conn.on_s_frame(&ctx, &inbound_s_frame(SupervisoryKind::Rej, 0, false));
            assert_eq!(conn.take_frames().len(), 3, "sent again at once");
        }
        let _ = conn.on_s_frame(&ctx, &inbound_s_frame(SupervisoryKind::Rej, 0, false));
        assert_eq!(
            conn.take_frames().len(),
            0,
            "past N2 the burst waits for T1, whose recovery gives up"
        );
        // A frame that got through resets the count: the rest go at
        // once again.
        let _ = conn.on_s_frame(&ctx, &inbound_s_frame(SupervisoryKind::Rej, 1, false));
        assert_eq!(conn.take_frames().len(), 2);
    }

    #[test]
    fn connected_srej_retransmits_one() {
        let ctx = test_ctx();
        let mut conn = Connected::initial(
            Modulus::Mod8,
            RejectMode::Srej,
            WindowSize::new(4, Modulus::Mod8).unwrap(),
        );

        // Send 3 frames.
        let _ = conn.on_data_request(
            &ctx,
            super::super::Pid::NoLayer3,
            Bytes::from_static(b"zero"),
        );
        let _ = conn.on_data_request(
            &ctx,
            super::super::Pid::NoLayer3,
            Bytes::from_static(b"one"),
        );
        let _ = conn.on_data_request(
            &ctx,
            super::super::Pid::NoLayer3,
            Bytes::from_static(b"two"),
        );

        // Drain the initial I-frames so only retransmits remain.
        let _ = conn.take_frames();

        // SREJ N(R)=1 → retransmit only frame 1.
        let _effects = conn.on_s_frame(&ctx, &inbound_s_frame(SupervisoryKind::Srej, 1, false));

        // Verify it's the right frame.
        let frames = conn.take_frames();
        assert_eq!(frames.len(), 1);
        let frame = &frames[0];
        assert_eq!(&frame.info[..], b"one");
    }

    // --- Connected disconnect and link reset ---

    #[test]
    fn connected_disconnect_request() {
        let ctx = test_ctx();
        let conn = default_connected();
        let (state, effects) = conn.on_disconnect_request(&ctx);

        assert_eq!(state, AwaitingRelease { retry_count: 0 });

        // DISC command.
        let [ref disc] = effects.transmit[..] else {
            panic!("expected Send");
        };
        assert!(disc.path.dst.c_or_h); // command
        assert_eq!(
            disc.control,
            ControlField::U {
                kind: UnnumberedKind::Disc,
                poll_final: PollFinal::Poll(Poll::Poll),
            }
        );

        // T3 stopped, T1 started.
        assert_eq!(
            effects.timers,
            Timers::Two(
                TimerControl::Stop(TimerId::T3),
                TimerControl::Start(TimerId::T1, ctx.timing.t1()),
            )
        );
    }

    #[test]
    fn connected_on_disc() {
        let ctx = test_ctx();
        let conn = default_connected();
        let (state, effects) = conn.on_disc(&ctx, &inbound_u_frame(UnnumberedKind::Disc, true));

        assert_eq!(state, Disconnected);

        // UA response with F=1.
        let [ref ua] = effects.transmit[..] else {
            panic!("expected Send");
        };
        assert!(!ua.path.dst.c_or_h); // response
        assert_eq!(
            ua.control,
            ControlField::U {
                kind: UnnumberedKind::Ua,
                poll_final: PollFinal::Final(Final::Final),
            }
        );

        // T1 and T3 stopped.
        assert_eq!(
            effects.timers,
            Timers::Two(
                TimerControl::Stop(TimerId::T1),
                TimerControl::Stop(TimerId::T3),
            )
        );

        // Disconnect indication.
        assert_eq!(
            effects.indications,
            vec![Indication::Disconnect {
                remote: ctx.remote_id
            }]
        );
    }

    #[test]
    fn recovery_with_frames_still_unacknowledged_sends_them_again_from_va() {
        let ctx = test_ctx();
        let mut conn = default_connected();
        for text in [&b"one"[..], b"two", b"three"] {
            let _ = conn
                .on_data_request(
                    &ctx,
                    super::super::Pid::NoLayer3,
                    Bytes::copy_from_slice(text),
                )
                .expect("room");
        }
        assert_eq!(conn.vs().value(), 3);
        conn.windows.tx.take_frames();
        let tr = TimerRecovery { inner: conn };

        // The peer's RR(F) acknowledges one: two and three go again,
        // and T1 runs on them.
        let (mut back, effects) = tr.on_final_response(&ctx, &rr_response_final(&ctx, 1));
        assert_eq!(
            effects.timers,
            Timers::Two(
                TimerControl::Start(TimerId::T1, ctx.timing.t1()),
                TimerControl::Stop(TimerId::T3)
            )
        );
        let again: Vec<u8> = back
            .take_frames()
            .iter()
            .filter_map(|f| match f.control {
                ControlField::I { ns, .. } => Some(ns.value()),
                _ => None,
            })
            .collect();
        assert_eq!(again, vec![1, 2]);

        // Everything acknowledged: nothing goes, T1 stops, T3 watches.
        let mut conn = default_connected();
        let _ = conn
            .on_data_request(&ctx, super::super::Pid::NoLayer3, Bytes::from_static(b"x"))
            .expect("room");
        conn.windows.tx.take_frames();
        let tr = TimerRecovery { inner: conn };
        let (mut back, effects) = tr.on_final_response(&ctx, &rr_response_final(&ctx, 1));
        assert!(effects.transmit.is_empty());
        assert_eq!(
            effects.timers,
            Timers::Two(
                TimerControl::Stop(TimerId::T1),
                TimerControl::Start(TimerId::T3, ctx.params.idle_timeout)
            )
        );
        assert!(back.take_frames().is_empty());
    }

    fn rr_response_final(ctx: &LinkContext, nr: u8) -> Frame {
        Frame::response_s(
            ctx.remote_id,
            ctx.local_id,
            SupervisoryKind::Rr,
            Seq::new(nr, Modulus::Mod8).unwrap(),
            Final::Final,
        )
    }

    #[test]
    fn timer_recovery_t1_sends_enquiry() {
        let ctx = test_ctx();
        let conn = default_connected();
        let tr = TimerRecovery { inner: conn };
        let result = tr.on_t1_expired(&ctx);

        let Retry::Again(next, effects) = result else {
            panic!("expected Retry");
        };
        assert_eq!(next.inner.retry_count, 1);

        // RR P=1 enquiry (command).
        let [ref rr] = effects.transmit[..] else {
            panic!("expected Send");
        };
        assert!(rr.path.dst.c_or_h); // command
        assert_eq!(
            rr.control,
            ControlField::S {
                kind: SupervisoryKind::Rr,
                nr: Seq::zero(Modulus::Mod8),
                poll_final: PollFinal::Poll(Poll::Poll),
            }
        );

        // T1 restarted.
        assert_eq!(
            effects.timers,
            Timers::One(TimerControl::Start(TimerId::T1, ctx.timing.t1()))
        );
    }

    #[test]
    fn timer_recovery_t1_gives_up() {
        let ctx = test_ctx();
        let mut conn = default_connected();
        conn.retry_count = ctx.params.max_retries;
        let tr = TimerRecovery { inner: conn };
        let result = tr.on_t1_expired(&ctx);

        let Retry::GiveUp(next, effects) = result else {
            panic!("expected GiveUp");
        };
        assert_eq!(next, Disconnected);
        assert_eq!(
            effects.indications,
            vec![Indication::Error { code: ErrorCode::T }]
        );
    }

    #[test]
    fn timer_recovery_t1_expired_peer_busy_gives_error_u() {
        let ctx = test_ctx();
        let mut conn = default_connected();
        conn.retry_count = ctx.params.max_retries;
        // Set TxBusy to simulate extended peer busy.
        conn.flow = super::FlowState::TxBusy;
        let tr = TimerRecovery { inner: conn };
        let result = tr.on_t1_expired(&ctx);

        let Retry::GiveUp(next, effects) = result else {
            panic!("expected GiveUp");
        };
        assert_eq!(next, Disconnected);
        assert_eq!(
            effects.indications,
            vec![Indication::Error { code: ErrorCode::U }]
        );
    }

    #[test]
    fn timer_recovery_final_response_recovers() {
        let ctx = test_ctx();
        let mut conn = default_connected();

        // Send a frame so V(S)=1, V(A)=0.
        let _ = conn.on_data_request(
            &ctx,
            super::super::Pid::NoLayer3,
            Bytes::from_static(b"test"),
        );

        let tr = TimerRecovery { inner: conn };

        // RR F=1 with N(R)=1 — acks our frame, recovery complete.
        let rr_response = Frame {
            path: Path::response(
                station::Id::try_from("NJ7P").unwrap(),
                station::Id::try_from("N7LEM").unwrap(),
            ),
            control: ControlField::S {
                kind: SupervisoryKind::Rr,
                nr: Seq::new(1, Modulus::Mod8).unwrap(),
                poll_final: PollFinal::Final(Final::Final),
            },
            pid: None,
            info: Bytes::new(),
        };

        let (connected, effects) = tr.on_final_response(&ctx, &rr_response);
        assert_eq!(connected.va().value(), 1);
        assert_eq!(connected.retry_count, 0);
        // T1 stopped since all acked, T3 started.
        assert_eq!(
            effects.timers,
            Timers::Two(
                TimerControl::Stop(TimerId::T1),
                TimerControl::Start(TimerId::T3, ctx.params.idle_timeout),
            )
        );
    }

    #[test]
    fn timer_recovery_delegates_i_frame() {
        let ctx = test_ctx();
        let conn = default_connected();
        let mut tr = TimerRecovery { inner: conn };

        let _effects = tr.on_i_frame(&ctx, &inbound_i_frame(0, 0, b"during_recovery"));

        // Data in the receive window, where recovery leaves it too.
        let (_pid, data) = tr
            .inner
            .windows
            .rx
            .take_next()
            .expect("frame should be in window");
        assert_eq!(data, Bytes::from_static(b"during_recovery"));
        assert!(
            tr.inner.ack_pending,
            "the peer is owed word of a frame we have, read or not"
        );
    }

    #[test]
    fn timer_recovery_partial_ack_does_not_stop_t1() {
        // Partial ack: 2 frames outstanding, peer acks only the first.
        // T1 must NOT be stopped since V(A)≠V(S).
        let ctx = test_ctx();
        let mut conn = default_connected();

        let _ = conn.on_data_request(&ctx, super::super::Pid::NoLayer3, Bytes::from_static(b"a"));
        let _ = conn.on_data_request(&ctx, super::super::Pid::NoLayer3, Bytes::from_static(b"b"));
        // V(S)=2, V(A)=0.

        let tr = TimerRecovery { inner: conn };

        // RR F=1 N(R)=1 — acks frame 0, frame 1 still outstanding.
        let rr_partial = Frame {
            path: Path::response(
                station::Id::try_from("NJ7P").unwrap(),
                station::Id::try_from("N7LEM").unwrap(),
            ),
            control: ControlField::S {
                kind: SupervisoryKind::Rr,
                nr: Seq::new(1, Modulus::Mod8).unwrap(),
                poll_final: PollFinal::Final(Final::Final),
            },
            pid: None,
            info: Bytes::new(),
        };

        let (connected, effects) = tr.on_final_response(&ctx, &rr_partial);
        assert_eq!(connected.va().value(), 1);
        assert_eq!(connected.vs().value(), 2);
        // V(A)=1 ≠ V(S)=2: frame 1 goes again and T1 runs on it.
        assert_eq!(
            effects.timers,
            Timers::Two(
                TimerControl::Start(TimerId::T1, ctx.timing.t1()),
                TimerControl::Stop(TimerId::T3)
            )
        );
    }

    #[test]
    fn timer_recovery_rnr_final_sets_tx_busy() {
        // RNR F=1 as the final response: peer is busy, recover to
        // Connected with tx_busy set.
        let ctx = test_ctx();
        let mut conn = default_connected();
        let _ = conn.on_data_request(
            &ctx,
            super::super::Pid::NoLayer3,
            Bytes::from_static(b"data"),
        );
        // V(S)=1, V(A)=0.

        let tr = TimerRecovery { inner: conn };

        // RNR F=1 N(R)=1 — acks the frame, but peer says "stop sending."
        let rnr_final = Frame {
            path: Path::response(
                station::Id::try_from("NJ7P").unwrap(),
                station::Id::try_from("N7LEM").unwrap(),
            ),
            control: ControlField::S {
                kind: SupervisoryKind::Rnr,
                nr: Seq::new(1, Modulus::Mod8).unwrap(),
                poll_final: PollFinal::Final(Final::Final),
            },
            pid: None,
            info: Bytes::new(),
        };

        let (connected, effects) = tr.on_final_response(&ctx, &rnr_final);
        assert_eq!(connected.va().value(), 1);
        assert!(connected.flow.tx_busy(), "tx_busy must be set after RNR");
        // Fully acked, so T1 stopped + T3 started.
        assert_eq!(
            effects.timers,
            Timers::Two(
                TimerControl::Stop(TimerId::T1),
                TimerControl::Start(TimerId::T3, ctx.params.idle_timeout),
            )
        );
    }

    // --- XID integration ---

    #[test]
    fn connected_sabm_while_connected_resets() {
        let mut ctx = test_ctx();
        let mut conn = default_connected();

        // Advance sequence state.
        let _ = conn.on_data_request(
            &ctx,
            super::super::Pid::NoLayer3,
            Bytes::from_static(b"data"),
        );
        assert_eq!(conn.vs().value(), 1);

        // SABM received while connected → link reset.
        let (mut reset, effects) =
            conn.on_sabm_while_connected(&mut ctx, &inbound_u_frame(UnnumberedKind::Sabm, true));

        // All sequence numbers reset to zero.
        assert_eq!(reset.vs().value(), 0);
        assert_eq!(reset.windows.rx.vr().value(), 0);
        assert_eq!(reset.va().value(), 0);

        // UA sent (in the new connection's tx_window).
        let frames = reset.windows.tx.take_frames();
        assert_eq!(frames.len(), 1);
        let ua = &frames[0];
        assert_eq!(
            ua.control,
            ControlField::U {
                kind: UnnumberedKind::Ua,
                poll_final: PollFinal::Final(Final::Final),
            }
        );

        // Error F indication; nothing is outstanding, so T1 stops.
        assert_eq!(
            effects.indications,
            vec![Indication::Error { code: ErrorCode::F }]
        );
        assert_eq!(
            effects.timers,
            Timers::Two(
                TimerControl::Stop(TimerId::T1),
                TimerControl::Start(TimerId::T3, ctx.params.idle_timeout),
            )
        );
    }

    #[test]
    fn a_peers_sabm_at_our_modulus_is_the_link_and_another_modulus_is_refused() {
        let mut ctx = LinkContext::new(
            station::Id::try_from("NJ7P").unwrap(),
            station::Id::try_from("N7LEM").unwrap(),
            NegotiatedParams::defaults_at(Modulus::Mod128),
            std::num::NonZeroU32::new(1200).unwrap(),
        );
        let awaiting = SabmeSent {
            retry_count: 0,
            asked: PhantomData,
        };
        let sabme = Frame::command_u(
            station::Id::try_from("NJ7P").unwrap(),
            station::Id::try_from("N7LEM").unwrap(),
            UnnumberedKind::Sabme,
            Poll::Poll,
        );

        // Both called at once, at the same modulus: the request we
        // answer is the link, so our own is abandoned rather than
        // retransmitted into a station that is already up.
        let (mut connected, effects) = awaiting.on_peer_same(&mut ctx, &sabme);
        assert_eq!(
            effects.indications,
            vec![Indication::ConnectConfirm],
            "the call we placed is confirmed, by their request"
        );
        let frames = connected.windows.tx.take_frames();
        assert_eq!(
            frames
                .iter()
                .map(|f| f.control)
                .collect::<std::vec::Vec<_>>(),
            std::vec![ControlField::U {
                kind: UnnumberedKind::Ua,
                poll_final: PollFinal::Final(Final::Final),
            }],
            "the UA answers the caller, and nothing else is asked"
        );

        // At another modulus the two asked each other for different
        // things: section 6.3.6.2 has both ends enter the disconnected
        // state and send DM, so our own request goes with it.
        let awaiting = SabmeSent {
            retry_count: 0,
            asked: PhantomData,
        };
        let sabm = Frame::command_u(
            station::Id::try_from("NJ7P").unwrap(),
            station::Id::try_from("N7LEM").unwrap(),
            UnnumberedKind::Sabm,
            Poll::Poll,
        );
        let (Disconnected, effects) = awaiting.on_peer_other(&ctx, &sabm);
        let [answer] = &effects.transmit[..] else {
            panic!("an answer");
        };
        assert_eq!(
            answer.control,
            ControlField::U {
                kind: UnnumberedKind::Dm,
                poll_final: PollFinal::Final(Final::Final),
            }
        );
        assert_eq!(
            effects.timers,
            Timers::One(TimerControl::Stop(TimerId::T1)),
            "our own request is no longer outstanding"
        );
        assert_eq!(
            effects.indications,
            vec![Indication::Disconnect {
                remote: station::Id::try_from("N7LEM").unwrap(),
            }],
            "the call we placed did not come up"
        );
    }

    #[test]
    fn a_v20_link_that_takes_the_peers_sabm_is_up_at_once() {
        let mut ctx = LinkContext::new(
            station::Id::try_from("NJ7P").unwrap(),
            station::Id::try_from("N7LEM").unwrap(),
            NegotiatedParams::defaults_at(Modulus::Mod8),
            std::num::NonZeroU32::new(1200).unwrap(),
        );
        let awaiting = SabmSent {
            retry_count: 1,
            asked: PhantomData,
        };
        let sabm = Frame::command_u(
            station::Id::try_from("NJ7P").unwrap(),
            station::Id::try_from("N7LEM").unwrap(),
            UnnumberedKind::Sabm,
            Poll::Poll,
        );

        let (mut connected, effects) = awaiting.on_peer_same(&mut ctx, &sabm);
        assert_eq!(
            effects.indications,
            vec![Indication::ConnectConfirm],
            "the call we placed is confirmed, by their request"
        );
        assert_eq!(
            effects.timers,
            Timers::One(TimerControl::Stop(TimerId::T1)),
            "nothing of ours is outstanding any more"
        );
        let frames = connected.windows.tx.take_frames();
        assert_eq!(frames.len(), 1);
        assert_eq!(
            frames[0].control,
            ControlField::U {
                kind: UnnumberedKind::Ua,
                poll_final: PollFinal::Final(Final::Final),
            }
        );
    }

    #[test]
    fn an_xid_command_is_answered_with_what_both_agree_on() {
        // A link taken at v2.2 with our defaults; the peer proposes a
        // window of 2 and a smaller I-field.
        let mut ctx = LinkContext::new(
            station::Id::try_from("NJ7P").unwrap(),
            station::Id::try_from("N7LEM").unwrap(),
            NegotiatedParams::defaults_at(Modulus::Mod128),
            std::num::NonZeroU32::new(1200).unwrap(),
        );
        let mut conn = Connected::initial(Modulus::Mod128, RejectMode::Rej, ctx.params.window_size);
        let mut proposed = NegotiatedParams::from(Configured {
            window_size: WindowSize::new(2, Modulus::Mod128).unwrap(),
            max_info_len: NonZeroU16::new(128).unwrap(),
            ..Configured::default()
        });
        proposed.modulus = Modulus::Mod128;
        let mut xid = Frame::command_u(
            station::Id::try_from("NJ7P").unwrap(),
            station::Id::try_from("N7LEM").unwrap(),
            UnnumberedKind::Xid,
            Poll::Poll,
        );
        xid.info = Bytes::from(super::super::xid::XidParams::from_params(&proposed).encode());

        let effects = conn.on_xid_command(&mut ctx, &xid);
        assert_eq!(ctx.params.window_size.get(), 2, "the smaller window");
        assert_eq!(ctx.params.max_info_len, 128, "the smaller I-field");
        assert_eq!(ctx.params.modulus, Modulus::Mod128);
        let [answer] = &effects.transmit[..] else {
            panic!("an XID response");
        };
        assert_eq!(
            answer.control,
            ControlField::U {
                kind: UnnumberedKind::Xid,
                poll_final: PollFinal::Final(Final::Final),
            }
        );
        assert_eq!(answer.path.src.id, station::Id::try_from("NJ7P").unwrap());
        assert_eq!(answer.path.dst.id, station::Id::try_from("N7LEM").unwrap());
        let said = super::super::xid::XidParams::parse(&answer.info).unwrap();
        assert_eq!(
            said.negotiate(&super::super::xid::XidParams::from_params(&proposed))
                .window_size
                .get(),
            2
        );
        assert!(effects.indications.is_empty(), "the link was already up");
    }

    #[test]
    fn modulus_derived_from_seq() {
        // After removing the modulus field, modulus() must be derived
        // from vs.modulus() and agree with vr and va.
        let conn = Connected::initial(
            Modulus::Mod8,
            RejectMode::Rej,
            WindowSize::new(4, Modulus::Mod8).unwrap(),
        );
        assert_eq!(conn.modulus(), Modulus::Mod8);

        let conn128 = Connected::initial(
            Modulus::Mod128,
            RejectMode::Rej,
            WindowSize::new(32, Modulus::Mod128).unwrap(),
        );
        assert_eq!(conn128.modulus(), Modulus::Mod128);
    }

    // ================================================================
    // Compression tests — derived from TLA+ model traces.
    //
    // Each test corresponds to a specific counterexample trace
    // extracted from ax25_connected.tla, exercising a scenario that
    // the model checker verified.  Compression is handled by
    // CompressSession above the state machine; take_rx_data returns
    // raw (pid, data, effects) for the session layer to interpret.
    // ================================================================

    /// Build an inbound I-frame with a specific PID.
    fn inbound_i_frame_with_pid(ns: u8, nr: u8, pid: super::super::Pid, data: &[u8]) -> Frame {
        Frame {
            path: Path::command(
                station::Id::try_from("NJ7P").unwrap(),
                station::Id::try_from("N7LEM").unwrap(),
            ),
            control: ControlField::I {
                ns: Seq::new(ns, Modulus::Mod8).unwrap(),
                nr: Seq::new(nr, Modulus::Mod8).unwrap(),
                poll: Poll::NoPoll,
            },
            pid: Some(pid),
            info: Bytes::copy_from_slice(data),
        }
    }

    /// TLA+ Trace 1: Successful compressed batch delivery.
    ///
    /// Model trace (ws=2):
    ///   State 2: SABM → Connected
    ///   State 3: PeerSendsIFrame(N(S)=0, PID=CompressedMore)
    ///   State 4: PeerSendsIFrame(N(S)=1, PID=CompressedFinal)
    ///   State 5: SessionConsumes → decompress_buf=1
    ///   State 6: SessionConsumes → delivered=1, decompress_buf=0
    ///
    /// Concrete: two I-frames form a compressed batch.  The info
    /// fields concatenated and decompressed must yield the original
    /// PID (0xF0) + data.
    #[test]
    // Derived from TLA+ model trace.
    fn tla_trace1_compressed_batch_delivery() {
        use super::super::Pid;
        use super::super::compress::{self, CompressSession, DecompressResult};

        let ctx = test_ctx();
        let mut conn = default_connected();
        let mut cs = CompressSession::new(true, 256);

        // Prepare the compressed payload: original PID (0xF0) + data.
        let original_data = b"hello world hello world hello world";
        let mut plaintext = vec![Pid::NoLayer3.to_byte()];
        plaintext.extend_from_slice(original_data);
        let compressed = compress::compress(&plaintext).expect("repetitive data should compress");

        // Split compressed data into two fragments.
        let mid = compressed.len() / 2;
        let frag0 = &compressed[..mid];
        let frag1 = &compressed[mid..];

        // Peer sends CompressedMore (N(S)=0) then CompressedFinal (N(S)=1).
        let _ = conn.on_i_frame(
            &ctx,
            &inbound_i_frame_with_pid(0, 0, Pid::CompressedMore, frag0),
        );
        let _ = conn.on_i_frame(
            &ctx,
            &inbound_i_frame_with_pid(1, 0, Pid::CompressedFinal, frag1),
        );

        // Feed frames through CompressSession: first accumulates, second decompresses.
        let (pid0, data0, _effects0) = conn.take_rx_data(&ctx).expect("slot 0 occupied");
        assert_eq!(
            cs.decompress_inbound(pid0, data0),
            DecompressResult::Accumulating
        );

        let (pid1, data1, _effects1) = conn.take_rx_data(&ctx).expect("slot 1 occupied");
        let result = cs.decompress_inbound(pid1, data1);
        assert_eq!(
            result,
            DecompressResult::Decompressed(Bytes::from(original_data.as_slice()))
        );

        // No more data.
        assert!(conn.take_rx_data(&ctx).is_none());
    }

    /// TLA+ Trace 1b: Single-frame compressed batch (no fragments).
    ///
    /// CompressedFinal with no preceding CompressedMore — the batch
    /// is a single compressed frame.
    #[test]
    // Derived from TLA+ model trace.
    fn tla_trace1b_single_frame_compressed() {
        use super::super::Pid;
        use super::super::compress::{self, CompressSession, DecompressResult};

        let ctx = test_ctx();
        let mut conn = default_connected();
        let mut cs = CompressSession::new(true, 256);

        let original_data = b"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
        let mut plaintext = vec![Pid::NoLayer3.to_byte()];
        plaintext.extend_from_slice(original_data);
        let compressed = compress::compress(&plaintext).expect("repetitive data should compress");

        let _ = conn.on_i_frame(
            &ctx,
            &inbound_i_frame_with_pid(0, 0, Pid::CompressedFinal, &compressed),
        );

        let (pid, data, _effects) = conn.take_rx_data(&ctx).expect("slot 0 occupied");
        let result = cs.decompress_inbound(pid, data);
        assert_eq!(
            result,
            DecompressResult::Decompressed(Bytes::from(original_data.as_slice()))
        );
    }

    /// TLA+ Trace 2: Interleaving triggers connection reset.
    ///
    /// Model trace (ws=1):
    ///   State 3: PeerSendsIFrame(N(S)=0, PID=CompressedMore)
    ///   State 4: SessionConsumes → decompress_buf=1
    ///   State 5: PeerSendsIFrame(N(S)=1, PID=Normal)
    ///   State 6: SessionConsumes → compression_resets=1, link_state=Disconnected
    ///
    /// Concrete: CompressedMore then Normal — interleaving detected,
    /// connection must reset.
    #[test]
    // Derived from TLA+ model trace.
    fn tla_trace2_interleaving_triggers_reset() {
        use super::super::Pid;
        use super::super::compress::{CompressSession, DecompressResult, Error as CompressError};

        let ctx = test_ctx();
        let mut conn = default_connected();
        let mut cs = CompressSession::new(true, 256);

        // Peer sends CompressedMore (N(S)=0) — accumulates.
        let _ = conn.on_i_frame(
            &ctx,
            &inbound_i_frame_with_pid(0, 0, Pid::CompressedMore, b"frag"),
        );

        // Peer sends Normal (N(S)=1) — interleaving!
        let _ = conn.on_i_frame(
            &ctx,
            &inbound_i_frame_with_pid(1, 0, Pid::NoLayer3, b"text"),
        );

        // Feed slot 0 (CompressedMore) — accumulates.
        let (pid0, data0, _effects0) = conn.take_rx_data(&ctx).expect("slot 0 occupied");
        assert_eq!(
            cs.decompress_inbound(pid0, data0),
            DecompressResult::Accumulating
        );

        // Feed slot 1 (Normal PID while accumulating) — interleaving error.
        let (pid1, data1, _effects1) = conn.take_rx_data(&ctx).expect("slot 1 occupied");
        assert_eq!(
            cs.decompress_inbound(pid1, data1),
            DecompressResult::Error(CompressError::Interleaving),
        );
        // CompressSession buf cleared by error.
        assert!(!cs.is_accumulating());
    }

    /// TLA+ Trace 3: Accumulation overflow triggers reset.
    ///
    /// Model trace (ws=1, MaxDecompressBuf=2):
    ///   State 3: PeerSendsIFrame(N(S)=0, PID=CompressedMore) → buf=1
    ///   State 4: SessionConsumes → decompress_buf=1
    ///   State 5: PeerSendsIFrame(N(S)=1, PID=CompressedMore) → buf=2
    ///   State 6: SessionConsumes → decompress_buf=2
    ///   State 7: PeerSendsIFrame(N(S)=2, PID=CompressedMore) → buf=3 → OVERFLOW
    ///   State 8: SessionConsumes → compression_resets=1, Disconnected
    ///
    /// Concrete: too many CompressedMore without a terminating
    /// CompressedFinal — overflow bound hit, connection resets.
    #[test]
    // Derived from TLA+ model trace.
    fn tla_trace3_accumulation_overflow_resets() {
        use super::super::Pid;
        use super::super::compress::{CompressSession, DecompressResult, Error as CompressError};

        let mut ctx = test_ctx();
        // Allow large I-frames so Error O doesn't reject them first.
        ctx.params.max_info_len = 8192;
        let mut conn = Connected::initial(
            Modulus::Mod128,
            RejectMode::Rej,
            WindowSize::new(32, Modulus::Mod128).unwrap(),
        );
        let mut cs = CompressSession::new(true, 8192);

        // Each frame has a large payload to exceed MAX_ACCUMULATE
        // (65536 bytes) in fewer frames.
        let big_payload = vec![0xAA; 4096];
        // 17 frames x 4096 = 69632 > 65536
        for i in 0u8..17 {
            let frame = Frame {
                path: Path::command(
                    station::Id::try_from("NJ7P").unwrap(),
                    station::Id::try_from("N7LEM").unwrap(),
                ),
                control: ControlField::I {
                    ns: Seq::new(i, Modulus::Mod128).unwrap(),
                    nr: Seq::new(0, Modulus::Mod128).unwrap(),
                    poll: Poll::NoPoll,
                },
                pid: Some(Pid::CompressedMore),
                info: Bytes::from(big_payload.clone()),
            };
            let _ = conn.on_i_frame(&ctx, &frame);
        }

        // Feed frames through CompressSession — overflow detected.
        let mut saw_error = false;
        while let Some((pid, data, _effects)) = conn.take_rx_data(&ctx) {
            match cs.decompress_inbound(pid, data) {
                DecompressResult::Error(CompressError::OutputTooLarge) => {
                    saw_error = true;
                    break;
                }
                DecompressResult::Accumulating => {}
                other => panic!("unexpected result: {other:?}"),
            }
        }
        assert!(saw_error, "should have detected overflow");
        assert!(!cs.is_accumulating());
    }

    /// TLA+ Trace 4: Disconnect clears compress session state.
    ///
    /// Accumulate compressed fragments, then reset the session.
    /// The session state must be cleared — no stale data.
    #[test]
    // Derived from TLA+ model trace.
    fn tla_trace4_disconnect_clears_compress_session() {
        use super::super::Pid;
        use super::super::compress::{CompressSession, DecompressResult};

        let ctx = test_ctx();
        let mut conn = default_connected();
        let mut cs = CompressSession::new(true, 256);

        // Accumulate a CompressedMore frame.
        let _ = conn.on_i_frame(
            &ctx,
            &inbound_i_frame_with_pid(0, 0, Pid::CompressedMore, b"frag"),
        );
        let (pid, data, _effects) = conn.take_rx_data(&ctx).expect("slot 0 occupied");
        assert_eq!(
            cs.decompress_inbound(pid, data),
            DecompressResult::Accumulating
        );
        assert!(cs.is_accumulating());

        // Disconnect — caller resets CompressSession.
        cs.reset();
        assert!(!cs.is_accumulating());

        // Re-connect: fresh Connected, normal frame delivers cleanly.
        let mut conn2 = default_connected();
        let _ = conn2.on_i_frame(
            &ctx,
            &inbound_i_frame_with_pid(0, 0, Pid::NoLayer3, b"clean"),
        );
        let (pid2, data2, _effects) = conn2
            .take_rx_data(&ctx)
            .expect("normal delivery after reconnect");
        assert_eq!(
            cs.decompress_inbound(pid2, data2),
            DecompressResult::Data(Bytes::from_static(b"clean"))
        );
    }

    /// TLA+ Trace 5: Gap mid-batch recovered by retransmission.
    ///
    /// Model trace (ws=4):
    ///   State 3: PeerSendsIFrame(N(S)=0, PID=CompressedMore) → recv[0]
    ///   State 4: PeerLosesFrame(N(S)=1)                      → gap
    ///   State 5: PeerSendsIFrame(N(S)=2, PID=Normal)         → recv[2]
    ///   State 6: SessionConsumes(slot 0, CompressedMore)      → buf=1
    ///   State 7: SessionConsumes blocked (gap at slot 1)      → None
    ///   State 8: Retransmit N(S)=1, PID=CompressedFinal      → recv[1]
    ///   State 9: SessionConsumes(slot 1, CompressedFinal)     → deliver, buf=0
    ///   State 10: SessionConsumes(slot 2, Normal)             → deliver
    ///
    /// Concrete: compressed batch with a gap in the middle.
    /// The gap is filled by SREJ retransmission.  Delivery
    /// succeeds after the gap is filled.
    #[test]
    // Derived from TLA+ model trace.
    fn tla_trace5_gap_mid_batch_srej_recovery() {
        use super::super::Pid;
        use super::super::compress::{self, CompressSession, DecompressResult};

        let ctx = test_ctx();
        let mut conn = default_connected();
        let mut cs = CompressSession::new(true, 256);

        // Prepare compressed data — highly repetitive so zlib compresses.
        let original_data = b"ABCABCABCABCABCABCABCABCABCABCABCABCABCABCABCABCABCABCABCABC";
        let mut plaintext = vec![Pid::NoLayer3.to_byte()];
        plaintext.extend_from_slice(original_data);
        let compressed = compress::compress(&plaintext).expect("repetitive data should compress");

        let mid = compressed.len() / 2;
        let frag0 = &compressed[..mid];
        let frag1 = &compressed[mid..];

        // N(S)=0: CompressedMore (first fragment).
        let _ = conn.on_i_frame(
            &ctx,
            &inbound_i_frame_with_pid(0, 0, Pid::CompressedMore, frag0),
        );

        // N(S)=1 is LOST (PeerLosesFrame).  Skip to N(S)=2.

        // N(S)=2: Normal frame (after the batch).
        let _ = conn.on_i_frame(
            &ctx,
            &inbound_i_frame_with_pid(2, 0, Pid::NoLayer3, b"after"),
        );

        // Slot 0 delivers (CompressedMore) — accumulates in session.
        let (pid0, data0, _effects0) = conn.take_rx_data(&ctx).expect("slot 0 occupied");
        assert_eq!(
            cs.decompress_inbound(pid0, data0),
            DecompressResult::Accumulating
        );

        // Slot 1 is empty (gap) — returns None.
        assert!(conn.take_rx_data(&ctx).is_none());

        // Retransmission: N(S)=1 arrives with CompressedFinal.
        let _ = conn.on_i_frame(
            &ctx,
            &inbound_i_frame_with_pid(1, 0, Pid::CompressedFinal, frag1),
        );

        // Slot 1 now delivers — completes the compressed batch.
        let (pid1, data1, _effects1) = conn.take_rx_data(&ctx).expect("slot 1 after gap fill");
        assert_eq!(
            cs.decompress_inbound(pid1, data1),
            DecompressResult::Decompressed(Bytes::from(original_data.as_slice())),
        );

        // Slot 2: Normal frame.
        let (pid2, data2, _effects2) = conn.take_rx_data(&ctx).expect("normal frame after batch");
        assert_eq!(
            cs.decompress_inbound(pid2, data2),
            DecompressResult::Data(Bytes::from_static(b"after"))
        );
    }

    /// Full TX→RX compression roundtrip using CompressSession.
    ///
    /// TX side: CompressSession compresses, on_data_request sends with compressed PID.
    /// RX side: take_rx_data delivers raw frame, CompressSession decompresses.
    #[test]
    fn tx_rx_compression_roundtrip() {
        use super::super::Pid;
        use super::super::compress::{CompressSession, DecompressResult};

        let original =
            Bytes::from_static(b"hello world hello world hello world hello world hello world!!");

        // TX side: compress with CompressSession, send via on_data_request.
        let tx_cs = CompressSession::new(true, 256);
        let (pid, payload) = tx_cs.compress_outbound(&original);
        assert_eq!(pid, Pid::CompressedFinal);

        let tx_ctx = test_ctx();
        let mut tx_conn = default_connected();
        tx_conn
            .windows
            .tx
            .send(
                tx_ctx.local_id,
                tx_ctx.remote_id,
                tx_conn.windows.rx.vr(),
                pid,
                payload,
            )
            .expect("should accept data");
        let frames = tx_conn.windows.tx.take_frames();
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].pid, Some(Pid::CompressedFinal));

        // RX side: feed the compressed frame, decompress with CompressSession.
        let rx_ctx = test_ctx();
        let mut rx_conn = default_connected();
        let mut rx_cs = CompressSession::new(true, 256);
        let rx_frame = inbound_i_frame_with_pid(0, 0, Pid::CompressedFinal, &frames[0].info);
        let _ = rx_conn.on_i_frame(&rx_ctx, &rx_frame);
        let (rx_pid, rx_data, _effects) = rx_conn.take_rx_data(&rx_ctx).expect("slot 0 occupied");
        let result = rx_cs.decompress_inbound(rx_pid, rx_data);
        assert_eq!(result, DecompressResult::Decompressed(original));
    }
}

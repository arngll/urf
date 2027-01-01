//! AX.25 data-link state machine.
//!
//! Each protocol state is a distinct Rust type; transition methods consume
//! the current state and produce the next, making invalid transitions a
//! compile-time error.
//!
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md)

use std::marker::PhantomData;
use std::num::{NonZeroU8, NonZeroU16, NonZeroU32};
use std::time::Duration;

use super::recovery::Recovery;
use super::srej::Selected;
use super::xid::{Negotiation, Order};
use crate::timers::{Attempt, TimerChange};
use bitflags::bitflags;
use bytes::Bytes;
use urf::ax25::codec::{CommandResponse, Frame, Unnumbered};
use urf::ax25::{N2, T1};
use urf::station;
use urf_protocol::ax25::{
    ControlField, Final, Modulus, Poll, Seq, SupervisoryKind, UnnumberedKind,
};

// ---------------------------------------------------------------------------
// RejectMode
// ---------------------------------------------------------------------------

/// How a link handles out-of-sequence I-frames.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum RejectMode {
    /// Implicit reject: REJ on sequence error (v2.0 default).
    Rej,
    /// Selective reject: SREJ for specific missing frames (v2.2 option).
    Srej,
    SrejMultiframe,
}

// ---------------------------------------------------------------------------
// TimerId
// ---------------------------------------------------------------------------

/// The three AX.25 data-link timers, and the frame lifetime guard's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, strum::Display, strum::IntoStaticStr)]
pub enum TimerId {
    /// T1: outstanding I-frame or P-bit acknowledgment.
    T1,
    /// T2: response delay (delayed acknowledgment).
    T2,
    /// T3: idle link supervision.
    T3,
    /// The frame lifetime: turns the epochs of acknowledgments the
    /// lifetime guard counts.
    #[strum(serialize = "lifetime")]
    Lifetime,
}

impl TimerId {
    /// The timer's name, as logs and metrics say it.
    pub fn name(self) -> &'static str {
        self.into()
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
    #[error("O: an I field of {octets} octets, longer than the {limit} the link takes")]
    O { octets: usize, limit: u16 },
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
// Indication
// ---------------------------------------------------------------------------

/// Events delivered to the upper layer by the data-link state machine.
///
/// These correspond to the DL-* service primitives in the AX.25 spec.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Indication {
    /// DL-CONNECT Indication: incoming connection from peer.
    Connect {
        /// The peer.
        remote: station::Id,
    },
    /// DL-CONNECT Confirm: outgoing connection request succeeded.
    ConnectConfirm,
    /// DL-DISCONNECT Indication: peer initiated disconnect.
    Disconnect {
        /// The peer.
        remote: station::Id,
    },
    NoLink {
        remote: station::Id,
    },
    NoRoute,
    MissingFrame {
        ns: Seq,
        polls: u8,
    },
    /// DL-DISCONNECT Confirm: our disconnect request completed.
    DisconnectConfirm,
    /// What the peer sent that the session had not taken when the link
    /// went.  The receive window is dropped with the state, so a
    /// teardown hands out what is left in it rather than losing it.
    Data {
        /// The protocol id of the information.
        pid: urf_protocol::ax25::Pid,
        /// The information.
        data: Bytes,
    },
    /// DL-ERROR Indication: protocol error occurred.
    Error {
        /// Which error, by the specification's letter.
        code: ErrorCode,
    },
    /// DL-DATA Request rejected: the link is not up,
    /// or its window is full or the peer busy.  Returns the piece to
    /// the caller, PID and all, to offer again.
    DataRequestRejected {
        /// The piece's protocol id.
        pid: urf_protocol::ax25::Pid,
        /// The piece.
        data: Bytes,
    },
    /// The peer sent a SABME this link will not take, and was
    /// answered DM.  Where the link was up it is down: the peer
    /// asked to continue in a version this link does not speak.
    ConnectRefused,
    /// The link is gone, given up after an error it met again at once:
    /// the peer FRMRed a link asked for again before it had taken
    /// anything on it.  DISC went, and the link is not
    /// asked for again.
    Failed,
    /// The peer's XID named a receive limit below AX.25 v2.0's 256
    /// octets, which is not credible, and the link keeps 256.
    ReceiveLimitIgnored {
        /// The limit the peer named, in octets.
        octets: u16,
    },
    SrejListUnreadable {
        list: Bytes,
    },
    XidAnsweredOnlyOnTheLink,
}

impl Indication {
    /// True if this indication signals the link has been torn down.
    ///
    /// Terminal indications: Disconnect, NoLink, NoRoute, MissingFrame,
    /// DisconnectConfirm, ConnectRefused, Failed, and errors with
    /// terminal codes.
    pub fn is_terminal(&self) -> bool {
        match self {
            Self::Disconnect { .. }
            | Self::NoLink { .. }
            | Self::NoRoute
            | Self::MissingFrame { .. }
            | Self::DisconnectConfirm
            | Self::ConnectRefused
            | Self::Failed => true,
            Self::Error { code } => code.is_terminal(),
            _ => false,
        }
    }
}

// ---------------------------------------------------------------------------
// Effects
// ---------------------------------------------------------------------------

/// What a transition says of the link's timers: at most one change
/// apiece, as the NET/ROM circuit and the ROSE call say it of theirs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timers {
    /// T1's change, if any.
    pub t1: Option<TimerChange>,
    /// T2's change, if any.
    pub t2: Option<TimerChange>,
    /// T3's change, if any.
    pub t3: Option<TimerChange>,
    /// The frame lifetime's change, if any.
    pub lifetime: Option<TimerChange>,
}

impl Timers {
    /// No timer changes.
    pub const NONE: Self = Self { t1: None, t2: None, t3: None, lifetime: None };

    /// Start `timer` for `after`, or start it over.
    pub fn start(timer: TimerId, after: impl Into<Option<Duration>>) -> Self {
        Self::NONE.and_start(timer, after)
    }

    /// Stop `timer`.
    pub fn stop(timer: TimerId) -> Self {
        Self::NONE.and_stop(timer)
    }

    /// These changes, and `timer` started for `after`.
    #[must_use]
    pub fn and_start(self, timer: TimerId, after: impl Into<Option<Duration>>) -> Self {
        self.with(timer, after.into().map_or(TimerChange::Stop, TimerChange::Start))
    }

    /// These changes, and `timer` stopped.
    #[must_use]
    pub fn and_stop(self, timer: TimerId) -> Self {
        self.with(timer, TimerChange::Stop)
    }

    /// These changes, and then `later`'s: where both change a timer,
    /// the later word stands.
    fn then(self, later: Self) -> Self {
        Self {
            t1: later.t1.or(self.t1),
            t2: later.t2.or(self.t2),
            t3: later.t3.or(self.t3),
            lifetime: later.lifetime.or(self.lifetime),
        }
    }

    /// These changes, leaving T1 and T3 as they are.
    fn sparing_t1_and_t3(self) -> Self {
        Self { t1: None, t3: None, ..self }
    }

    fn with(mut self, timer: TimerId, change: TimerChange) -> Self {
        *self.slot(timer) = Some(change);
        self
    }

    fn slot(&mut self, timer: TimerId) -> &mut Option<TimerChange> {
        match timer {
            TimerId::T1 => &mut self.t1,
            TimerId::T2 => &mut self.t2,
            TimerId::T3 => &mut self.t3,
            TimerId::Lifetime => &mut self.lifetime,
        }
    }

    /// Every timer that changes, with its change, T1 first.
    pub fn each(self) -> impl Iterator<Item = (TimerId, TimerChange)> {
        [
            (TimerId::T1, self.t1),
            (TimerId::T2, self.t2),
            (TimerId::T3, self.t3),
            (TimerId::Lifetime, self.lifetime),
        ]
        .into_iter()
        .filter_map(|(timer, change)| change.map(|change| (timer, change)))
    }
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opening {
    V20,
    V20Plus,
    V22Minus,
    V22,
}

impl Opening {
    pub fn takes_a_sabme(self) -> bool {
        match self {
            Self::V20 => false,
            Self::V20Plus | Self::V22Minus | Self::V22 => true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lesson {
    Negotiated(Opening),
    Corrected(Opening),
    Called(Opening),
}

/// Structured effects from a state machine transition.
///
/// Each transition says what to transmit, up to two timer operations,
/// and what the upper layer is told.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use = "ignoring effects loses transmissions and timer updates"]
pub struct Effects {
    /// The frames to put on the air, in order.
    pub transmit: Vec<Frame>,
    /// Timer start/stop/restart operations.
    pub timers: Timers,
    /// What the upper layer is told, in order.
    pub indications: Vec<Indication>,
    /// Where a round trip the link is timing begins or ends.
    pub round_trip: RoundTrip,
    pub lesson: Option<Lesson>,
}

impl Effects {
    /// Empty effects — nothing to transmit, no timer changes, nothing
    /// told.
    pub const EMPTY: Self = Self {
        transmit: Vec::new(),
        timers: Timers::NONE,
        indications: Vec::new(),
        round_trip: RoundTrip::None,
        lesson: None,
    };
}

/// The effects of a transition on a link that is up, whose frames go
/// into its send window rather than out with the effects: the link
/// drains the window when it may transmit, and [`Effects`] is made
/// from these where it does.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use = "ignoring effects loses timer updates and indications"]
pub(crate) struct WindowEffects {
    /// Timer start/stop/restart operations.
    pub(crate) timers: Timers,
    /// What the upper layer is told, in order.
    pub(crate) indications: Vec<Indication>,
    /// Where a round trip the link is timing begins or ends.
    pub(crate) round_trip: RoundTrip,
    pub(crate) lesson: Option<Lesson>,
}

impl WindowEffects {
    /// No timer changes, nothing told, nothing timed.
    pub(crate) const NONE: Self = Self {
        timers: Timers::NONE,
        indications: Vec::new(),
        round_trip: RoundTrip::None,
        lesson: None,
    };
}

impl From<WindowEffects> for Effects {
    fn from(effects: WindowEffects) -> Self {
        Self {
            transmit: Vec::new(),
            timers: effects.timers,
            indications: effects.indications,
            round_trip: effects.round_trip,
            lesson: effects.lesson,
        }
    }
}

// ---------------------------------------------------------------------------
// NegotiatedParams
// ---------------------------------------------------------------------------

/// The window a link starts at, before anything moves it to modulo 128.
pub type Mod8Window = crate::seq::Window<7>;

/// The window (k) and the modulus it is counted under: one to seven
/// at modulo 8, one to 127 at modulo 128.  A window no smaller than its
/// modulus cannot be built, so no link can be made with one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowSize {
    /// At modulo 8.
    Mod8(Mod8Window),
    /// At modulo 128.
    Mod128(crate::seq::Window<127>),
}

impl WindowSize {
    /// A window of `value` at `modulus`, if it is one to less than the
    /// modulus.
    pub fn new(value: u8, modulus: Modulus) -> Option<Self> {
        Some(match modulus {
            Modulus::Mod8 => Self::Mod8(crate::seq::Window::new(value)?),
            Modulus::Mod128 => Self::Mod128(crate::seq::Window::new(value)?),
        })
    }

    /// The least window at `modulus`: one frame.
    pub fn one(modulus: Modulus) -> Self {
        match modulus {
            Modulus::Mod8 => Self::Mod8(crate::seq::Window::MIN),
            Modulus::Mod128 => Self::Mod128(crate::seq::Window::MIN),
        }
    }

    /// This window at `modulus`: the same number of frames where the
    /// modulus holds them, and all it allows where it does not.
    #[must_use]
    pub fn at(self, modulus: Modulus) -> Self {
        match modulus {
            Modulus::Mod8 => {
                Self::Mod8(crate::seq::Window::new(self.get()).unwrap_or(crate::seq::Window::MAX))
            }
            Modulus::Mod128 => {
                Self::Mod128(crate::seq::Window::new(self.get()).unwrap_or(crate::seq::Window::MAX))
            }
        }
    }

    /// The modulus the window is counted under.
    pub fn modulus(self) -> Modulus {
        match self {
            Self::Mod8(_) => Modulus::Mod8,
            Self::Mod128(_) => Modulus::Mod128,
        }
    }

    /// How many frames the window holds at once, never zero.
    pub fn at_once(self) -> NonZeroU8 {
        match self {
            Self::Mod8(window) => window.into(),
            Self::Mod128(window) => window.into(),
        }
    }

    /// How many frames the window holds at once.
    pub fn get(self) -> u8 {
        self.at_once().get()
    }
}

/// The parameters a port's links start from, as the operator set
/// them: what [`NegotiatedParams`] is before any XID exchange moves
/// it.  The defaults are AX.25 v2.0's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Configured {
    /// k: the window a link starts at, within modulo 8.
    pub window_size: Mod8Window,
    /// N1: maximum I-field length in octets.
    pub max_info_len: NonZeroU16,
    /// T1: outstanding I-frame or P-bit timeout.
    pub t1: T1,
    /// T2: response delay timer.
    pub t2: Duration,
    /// T3: inactive link timer.
    pub t3: Duration,
    /// N2: maximum retransmission count.
    pub n2: N2,
    pub retries_restart: RetriesRestart,
    pub missing_frame_limit: Option<NonZeroU8>,
    /// How many times an unanswered XID command goes again before the
    /// station is taken for v2.0 and the connection made with SABM.
    pub xid_retries: u8,
    /// Whether the port offers LinBPQ's compression (PI 0x10) when it
    /// negotiates, which a link uses where the peer agrees.
    pub compression: bool,
}

impl Default for Configured {
    fn default() -> Self {
        Self {
            window_size: Mod8Window::new(4).expect("four is a window at modulo 8"),
            max_info_len: NonZeroU16::new(256).expect("two hundred and fifty-six"),
            t1: T1::new(Duration::from_millis(3000)).expect("three seconds"),
            t2: Duration::from_millis(500),
            t3: Duration::from_secs(180),
            n2: N2::new(10).expect("ten"),
            retries_restart: RetriesRestart::default(),
            missing_frame_limit: None,
            xid_retries: NegotiatedParams::DEFAULT_XID_MAX_RETRIES,
            compression: false,
        }
    }
}

impl From<Configured> for NegotiatedParams {
    /// A link starts at modulo 8 with REJ recovery, offering
    /// compression where the port does; version negotiation and XID
    /// move it from there.
    fn from(configured: Configured) -> Self {
        Self {
            recovery: Recovery::new(RejectMode::Rej, WindowSize::Mod8(configured.window_size)),
            max_info_len: configured.max_info_len,
            ack_timeout: configured.t1.get(),
            resp_delay: configured.t2,
            idle_timeout: Some(configured.t3),
            max_retries: configured.n2.get().get(),
            retries_restart: configured.retries_restart,
            missing_frame_limit: configured.missing_frame_limit,
            xid_max_retries: configured.xid_retries,
            compression: Compression::offered(configured.compression),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RetriesRestart {
    #[default]
    WhenRecovered,
    OnProgress,
}

impl RetriesRestart {
    fn after_progress(self, retry_count: u8) -> u8 {
        match self {
            Self::WhenRecovered => retry_count,
            Self::OnProgress => 0,
        }
    }
}

/// LinBPQ's compression (PI 0x10 offers it and PI 0x11 accepts it): a
/// link compresses only once both have agreed, and a port that offers
/// it says so in every XID it sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Compression {
    /// Neither offered nor agreed.
    Off,
    /// Offered, and not agreed: nothing is compressed.
    Offered,
    /// Agreed by both: the link compresses.
    Agreed,
}

impl Compression {
    /// Offered where `offered`, and off where not.
    pub(crate) fn offered(offered: bool) -> Self {
        if offered { Self::Offered } else { Self::Off }
    }

    /// Agreed where `agreed`, and off where not.
    pub(crate) fn agreed(agreed: bool) -> Self {
        if agreed { Self::Agreed } else { Self::Off }
    }
}

/// Parameters governing a data-link connection.
///
/// Begin at v2.0 defaults; updated by XID negotiation in v2.2 mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NegotiatedParams {
    pub(crate) recovery: Recovery,
    /// N1: maximum I-field length in octets.
    pub(crate) max_info_len: NonZeroU16,
    /// T1: outstanding frame acknowledgment timeout.
    pub(crate) ack_timeout: Duration,
    /// T2: response delay (delayed acknowledgment) timeout.
    pub(crate) resp_delay: Duration,
    /// T3: idle link supervision timeout.
    pub(crate) idle_timeout: Option<Duration>,
    /// N2: maximum retry count.
    pub(crate) max_retries: u8,
    pub(crate) retries_restart: RetriesRestart,
    pub(crate) missing_frame_limit: Option<NonZeroU8>,
    /// How many times an unanswered XID command goes again.
    ///
    /// After that, a station that answers none is taken for v2.0 and
    /// the connection is made with SABM, or under `v22` the call fails.
    /// Section 6.3.2 has no timeout in it; this is what a station that
    /// says nothing at all costs.
    pub(crate) xid_max_retries: u8,
    /// Whether the link compresses, and whether it offers to.
    pub(crate) compression: Compression,
}

impl NegotiatedParams {
    /// How many times an unanswered XID goes again by default.
    ///
    /// One, not the three a SABM(E) fallback used to take.  Section
    /// 6.3.2 gives the negotiation no retry count, and what asking
    /// costs falls on the station that answers none -- LinBPQ ignores an
    /// XID for a station it already holds a link with, which is every
    /// node it exchanges NET/ROM with.  A lost XID costs
    /// the capability, not the call: the connection is still made, at
    /// modulo 8.
    pub(crate) const DEFAULT_XID_MAX_RETRIES: u8 = 1;

    /// The most information one frame may hold under these
    /// parameters, which is what a UI frame on the port keeps to as
    /// much as an I-frame on a link does.
    pub fn max_info_len(&self) -> NonZeroU16 {
        self.max_info_len
    }

    pub fn ack_timeout(&self) -> Duration {
        self.ack_timeout
    }

    pub fn resp_delay(&self) -> Duration {
        self.resp_delay
    }

    pub fn idle_timeout(&self) -> Option<Duration> {
        self.idle_timeout
    }

    pub fn max_retries(&self) -> u8 {
        self.max_retries
    }

    /// The longest frame these parameters send, in octets: N1 and the
    /// addresses, control, PID, FCS and a flag around it.
    fn max_frame_octets(&self) -> u32 {
        // Dest(7) + Src(7) + Control(2) + PID(1) + FCS(2) + Flag(1).
        const AX25_OVERHEAD: u32 = 20;
        u32::from(self.max_info_len.get()) + AX25_OVERHEAD
    }

    /// What a negotiation settled, with this station's own response
    /// delay (T2), idle timeout (T3) and XID retry count: XID has no
    /// field for any of them, so neither an answer nor the default set
    /// a silent peer is taken to have can say otherwise.
    pub(crate) fn settled(&self, agreed: NegotiatedParams) -> NegotiatedParams {
        NegotiatedParams {
            resp_delay: self.resp_delay,
            idle_timeout: self.idle_timeout,
            retries_restart: self.retries_restart,
            missing_frame_limit: self.missing_frame_limit,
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
        }
        .expect("the specification's default window fits its modulus");
        Self { recovery: Recovery::new(RejectMode::Rej, window_size), ..Self::v2_0_defaults() }
    }

    /// The modulus the link's sequence numbers run under: the window's.
    pub(crate) fn modulus(&self) -> Modulus {
        self.recovery.modulus()
    }

    /// These parameters at `modulus`, as a SABM or a SABME sets it.
    #[must_use]
    pub(crate) fn at(self, modulus: Modulus) -> Self {
        Self { recovery: self.recovery.at(modulus), ..self }
    }

    #[must_use]
    pub fn with_window(self, window: crate::seq::Window<127>) -> Self {
        let window_size =
            WindowSize::new(window.get(), self.modulus()).unwrap_or(WindowSize::Mod128(window));
        Self { recovery: Recovery::new(self.recovery.reject_mode(), window_size), ..self }
    }

    #[must_use]
    pub fn with_max_info_len(self, max_info_len: NonZeroU16) -> Self {
        Self { max_info_len, ..self }
    }

    #[must_use]
    pub fn with_max_retries(self, max_retries: NonZeroU8) -> Self {
        Self { max_retries: max_retries.get(), ..self }
    }

    #[must_use]
    pub fn with_retries_restart(self, retries_restart: RetriesRestart) -> Self {
        Self { retries_restart, ..self }
    }

    #[must_use]
    pub fn with_ack_timeout(self, ack_timeout: Duration) -> Self {
        Self { ack_timeout, resp_delay: self.resp_delay.min(ack_timeout), ..self }
    }

    #[must_use]
    pub fn with_resp_delay(self, resp_delay: Duration) -> Self {
        Self { resp_delay, ..self }
    }

    #[must_use]
    pub fn with_idle_timeout(self, idle_timeout: Option<Duration>) -> Self {
        Self { idle_timeout, ..self }
    }

    #[must_use]
    pub fn offering_compression(self, offered: bool) -> Self {
        Self { compression: Compression::offered(offered), ..self }
    }

    /// The same parameters with compression agreed or not, as XID
    /// would leave them; for tests of what sits above the link.
    #[must_use]
    pub fn with_compression(mut self, compression: bool) -> Self {
        self.compression = Compression::agreed(compression);
        self
    }
}

// ---------------------------------------------------------------------------
// State types
// ---------------------------------------------------------------------------

/// State 0: no connection exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Disconnected;

/// A call given up with no link, on a port with a frame lifetime.
/// Until the lifetime runs out an answer to it, or a request the peer
/// has since given up, may still be in the air, and AX.25 gives a U
/// frame nothing to tell one from a fresh one by.  So
/// nothing is taken from the air meanwhile, and a call asked for waits
/// for the lifetime rather than going now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settling {
    /// A call has been asked for, to go when the lifetime runs out.
    pub(crate) called: bool,
}

impl Settling {
    /// A call asked for: held until the lifetime runs out.
    pub(crate) fn on_connect_request(self) -> Self {
        Self { called: true }
    }

    /// The call asked for is given up before it went.
    pub(crate) fn on_disconnect_request(self) -> Self {
        Self { called: false }
    }
}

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
    /// XID commands sent so far, in this order.
    pub(crate) retry_count: u8,
    /// Which way round the HDLC field's octets went.
    pub(crate) order: Order,
    pub(crate) answered: Option<NegotiatedParams>,
}

impl XidSent {
    pub(crate) fn new(order: Order) -> Self {
        Self { retry_count: 0, order, answered: None }
    }
}

/// A peer's XID command answered, awaiting the SABM(E) that opens the
/// link with what the answer said.
///
/// LinBPQ opens every link this way (L2Code.c, ProcessXIDCommand, its
/// state 1), and the link it makes runs what both agreed: the peer's
/// smaller window and I field are its limits (4.3.3.7).  Nothing of
/// ours is out, so nothing times it here; the port's kill timeout
/// reaps one whose SABM(E) never comes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct XidAnswered;

impl XidAnswered {
    /// The peer's SABM or SABME: the link, at the modulus it asks for,
    /// with what the XID agreed.
    pub(crate) fn on_sabm(
        self,
        ctx: &mut LinkContext,
        frame: &Frame,
        modulus: Modulus,
    ) -> (Connected, WindowEffects) {
        if modulus != ctx.modulus() {
            return accepted(ctx, frame, modulus);
        }
        accept_connection(ctx, frame, modulus)
    }
}

/// What a SABM or a SABME asks for: the modulus a UA to it brings
/// the link up at.
pub trait Asked: Copy + std::fmt::Debug + PartialEq + Eq {
    /// The command sent, and sent again on T1.
    const KIND: Unnumbered;
    /// The modulus a UA to it is acceptance of.
    const MODULUS: Modulus;
    /// What a DM or FRMR to it means.
    const REFUSAL: Refusal = Refusal::Call;
}

/// What a DM or FRMR to a SABM(E) means, which depends on what was
/// settled before it went out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The call is refused: the XID response, or the operator, said the
    /// peer takes what was asked, so a DM refuses the call rather than
    /// the version.
    Call,
    /// The version may be refused: nothing was settled, so a DM or
    /// FRMR marks the request refused, and the link waits out T1 in
    /// case it was a copy of the DM that answered the XID.
    Version,
    /// Refused already, waiting out T1: a UA before it expires is the
    /// link, and at T1 the call goes on with SABM.
    Waiting,
}

/// A SABM: modulo 8.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sabm;

impl Asked for Sabm {
    const KIND: Unnumbered = Unnumbered::Sabm;
    const MODULUS: Modulus = Modulus::Mod8;
}

/// A SABME: modulo 128, by 4.3.3.2.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sabme;

impl Asked for Sabme {
    const KIND: Unnumbered = Unnumbered::Sabme;
    const MODULUS: Modulus = Modulus::Mod128;
}

/// A SABME asked after a DM to our XID, or no answer to it, or of a
/// station remembered as taking one: modulo 128
/// if the peer takes it, and nothing settled.  A DM says the peer has no link, not that
/// it has no v2.2, since a station with no link answers any command
/// but SABM(E) with DM (C4.1) and C5.2 takes only an FRMR to the XID
/// to mean v2.0; Linux and JNOS2 answer this way and take the SABME.
/// A v2.0 TNC refuses it with DM too, as the KPC-3+ does, and once T1
/// has run out ([`Refused`]) is asked with SABM, as Direwolf asks it
/// (ax25_link.c, dm_frame in state 5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tentative;

impl Asked for Tentative {
    const KIND: Unnumbered = Unnumbered::Sabme;
    const MODULUS: Modulus = Modulus::Mod128;
    const REFUSAL: Refusal = Refusal::Version;
}

/// The tentative SABME refused by a DM or FRMR, and T1 not yet run
/// out.  A DM carries nothing to say which command it answers, and a
/// channel that duplicates frames can deliver a second copy of the DM
/// that answered the XID after the SABME has gone out; taken at once
/// as a refusal, it would bring this end up at modulo 8 on the SABM
/// while the peer came up at 128 on the SABME.  So a UA before T1
/// expires is still the link at modulo 128, and at T1 the call goes on
/// with SABM.  A copy that outlives a whole T1 is the stale frame
/// [ax25_collision_stale.cfg](/docs/packetd/formal/ax25_collision_stale.cfg)
/// records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Refused;

impl Asked for Refused {
    const KIND: Unnumbered = Unnumbered::Sabme;
    const MODULUS: Modulus = Modulus::Mod128;
    const REFUSAL: Refusal = Refusal::Waiting;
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
    pub(crate) requests: NonZeroU8,
    pub(crate) asked: PhantomData<M>,
    /// The session hung up while this was asked.  C4.2 requeues the
    /// request rather than drop it, so the UA that answers is answered
    /// with DISC.
    pub(crate) disconnect_requested: bool,
    /// This asks for a link again (C4.4b's establish data link), at
    /// once or once the peer let the link go.
    /// The link it brings up is given up on, not asked for again, if
    /// the peer FRMRs it before taking anything of ours.
    pub(crate) asked_again: bool,
}

impl<M: Asked> Asking<M> {
    /// The first request, with nothing asked of it yet.
    pub(crate) fn new() -> Self {
        Self {
            requests: NonZeroU8::MIN,
            asked: PhantomData,
            disconnect_requested: false,
            asked_again: false,
        }
    }
}

/// SABM sent, awaiting UA or DM: modulo 8 when it comes up.
pub(crate) type SabmSent = Asking<Sabm>;

/// SABME sent, awaiting UA or DM: modulo 128 when it comes up.
pub(crate) type SabmeSent = Asking<Sabme>;

/// The tentative SABME out, awaiting UA, or DM or FRMR and a SABM.
pub(crate) type SabmeTried = Asking<Tentative>;

/// The tentative SABME refused, waiting out T1 for a UA.
pub(crate) type SabmeRefused = Asking<Refused>;

/// State 2: DISC sent, awaiting UA or DM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwaitingRelease {
    /// Disconnect attempts so far.
    pub(crate) retry_count: u8,
    /// The modulus the link is asked for again at once the peer lets it
    /// go, where it is released after an FRMR; none
    /// where the session hung up.
    pub(crate) recall: Option<Modulus>,
}

impl AwaitingRelease {
    /// The first DISC, for a session that hung up.
    pub(crate) fn new() -> Self {
        Self { retry_count: 0, recall: None }
    }
}

bitflags! {
    /// Which directions RNR holds: ours, when our receiver is full and
    /// we said so and owe an RR when room opens, and the peer's, when
    /// it said so and we send no I-frames.  Two independent flags, as
    /// the model has them (ax25_connected).
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
    pub(crate) struct Busy: u8 {
        /// Our receiver is full: we sent RNR.
        const RX = 0b01;
        /// The peer's receiver is full: it sent RNR.
        const TX = 0b10;
    }
}

/// Protocol I/O windows: what has been sent and not acknowledged, and
/// what has arrived and not been taken.  Symmetric pair.
///
/// Held by [`Connected`], and so by [`TimerRecovery`], which are the
/// only states either can be non-empty in.  Boxed there, so a state
/// that is consumed and produced moves one word.
#[derive(Debug, Clone)]
pub(crate) struct Windows {
    /// Receive-side resequencing buffer for I-frames.
    pub(crate) rx: crate::seq::ReceiveWindow<Modulus, (urf_protocol::ax25::Pid, Bytes)>,
    /// Transmit window: the unacknowledged pieces and the output queue.
    pub(crate) tx: super::tx_window::TransmitWindow,
}

impl Windows {
    /// Create new windows for a fresh connection.
    pub fn new(window_size: WindowSize) -> Self {
        let modulus = window_size.modulus();
        Self {
            rx: crate::seq::ReceiveWindow::new(window_size.get(), Seq::zero(modulus)),
            tx: super::tx_window::TransmitWindow::new(window_size.at_once(), modulus),
        }
    }

    /// On a port with a frame lifetime, the transmit window counts
    /// what it has acknowledged within one.
    pub(crate) fn guard_lifetime(&mut self, ctx: &LinkContext) {
        let Some(lifetime) = ctx.frame_lifetime else {
            return;
        };
        self.tx.guard_lifetime(lifetime);
    }

    /// A SABM(E) answered for a link at `modulus`: on a port with a
    /// frame lifetime a copy of it is not a reset for a lifetime.
    /// `timers`, and the lifetime timer started if it
    /// must be for that.
    pub(crate) fn answered(&mut self, modulus: Modulus, timers: Timers) -> Timers {
        match self.tx.answered(mode_setting_command(modulus).into()) {
            Some(lifetime) => timers.and_start(TimerId::Lifetime, lifetime),
            None => timers,
        }
    }

    pub(crate) fn resize(&mut self, ctx: &LinkContext) {
        self.tx.hold_at_most(ctx.window());
        self.rx.resize(ctx.params.recovery.window_size().get());
    }

    /// I frames sent and not yet acknowledged by the peer.
    ///
    /// What a DISC would discard: a link that comes down with frames
    /// outstanding loses them, since the peer never said it had them.
    pub fn outstanding(&self) -> u8 {
        self.tx.outstanding()
    }
}

/// State 3: active data transfer.
///
/// Holds the I/O windows, which exist for exactly as long as this
/// state, [`TimerRecovery`] and [`Negotiating`] do: boxed, so that consume-and-produce
/// moves one word rather than the windows themselves.
#[derive(Debug, Clone)]
pub struct Connected {
    /// What has been sent and not acknowledged, and what has arrived
    /// and not been taken.
    pub(crate) windows: Box<Windows>,
    /// Reject recovery mode.
    pub(crate) reject_mode: RejectMode,
    /// Flow control sub-state.
    pub(crate) flow: Busy,
    /// Its flags and counts, all clear when it comes up.
    pub(crate) conditions: Conditions,
    /// What the peer's acknowledgments show it has taken of ours on
    /// this link.  Unlike the conditions, it starts from how the link
    /// came up.
    pub(crate) taken: Taken,
    pub(crate) xid_answered: Option<NegotiatedParams>,
    pub(crate) data_crossed: bool,
}

/// What the peer has taken of ours on a link that is up, as its
/// acknowledgments show, which decides what an FRMR on the link does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Taken {
    /// Nothing, on a link made by a call or an answer.  The peer may
    /// not hold the link: LinBPQ takes a SABM for a copy of the first
    /// until it has had an I frame from us, and keeps its numbers.  An
    /// FRMR releases the link and asks for it again.
    Nothing,
    /// Nothing, on a link asked for again.  An FRMR
    /// gives the link up rather than asking for it again, the one thing
    /// that bounds a peer that FRMRs whatever we send.
    NothingSinceAskedAgain,
    /// An I frame: the peer holds the link, and an FRMR asks for it
    /// again with SABM(E), which the peer starts over on.
    Something,
}

/// A connected link's flags and counts, as AX.25's SDL keeps them
/// and packetd adds to them: all clear when the link comes up.
#[derive(Debug, Clone, Default)]
pub(crate) struct Conditions {
    /// The peer is owed N(R) for what the session has taken.  T2 sends
    /// it, unless a frame with N(R) goes out first.
    pub(crate) ack_pending: bool,
    pub(crate) rejected: Rejected,
    /// Retransmission attempt count.
    pub(crate) retry_count: u8,
    /// REJ-driven retransmits in a row with nothing acknowledged
    /// since, bounded by N2 as T1 expiries are.
    pub(crate) rejects: u8,
    /// What is being timed for T1, while something is: the first
    /// frame out, or an enquiry.
    pub(crate) timed: Option<Timed>,
    /// The peer has sent an I or supervisory frame on this link, which
    /// it does only once it holds the link.  Until it has, a SABM(E) of
    /// the kind that made the link is the peer asking again, the UA
    /// having been lost, as LinBPQ takes it; LinBPQ
    /// counts only an I frame, and a peer that has acknowledged our
    /// data and not yet sent any would then have its new link taken
    /// for a copy.
    pub(crate) heard_numbered: bool,
    polls_with_a_frame_missing: u8,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum Rejected {
    #[default]
    Nothing,
    /// REJ has been sent, awaiting retransmission.
    Rej,
    Srej {
        asked: Vec<Seq>,
        dropped: Vec<Seq>,
    },
}

impl Rejected {
    fn rej(&mut self) -> bool {
        let first = *self == Rejected::Nothing;
        if first {
            *self = Rejected::Rej;
        }
        first
    }

    fn srej(&mut self, missing: &[Seq]) {
        match self {
            Rejected::Rej => {}
            Rejected::Nothing => {
                *self = Rejected::Srej { asked: missing.to_vec(), dropped: Vec::new() };
            }
            Rejected::Srej { asked, .. } => {
                asked.retain(|ns| !missing.contains(ns));
                asked.extend_from_slice(missing);
            }
        }
    }

    fn dropped(&mut self, ns: Seq) {
        match self {
            Rejected::Srej { dropped, .. } if !dropped.contains(&ns) => dropped.push(ns),
            Rejected::Srej { .. } | Rejected::Rej | Rejected::Nothing => {}
        }
    }

    fn arrived(&mut self, ns: Seq, in_sequence: bool) -> Vec<Seq> {
        match self {
            Rejected::Rej if in_sequence => *self = Rejected::Nothing,
            Rejected::Srej { asked, dropped } => {
                asked.retain(|&missing| missing != ns);
                dropped.retain(|&missing| missing != ns);
                if asked.is_empty() {
                    let never_asked_for = std::mem::take(dropped);
                    *self = Rejected::Nothing;
                    return never_asked_for;
                }
            }
            Rejected::Rej | Rejected::Nothing => {}
        }
        vec![]
    }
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

#[derive(Debug)]
pub(crate) struct IFrame {
    ns: Seq,
    nr: Seq,
    polled: bool,
    pid: urf_protocol::ax25::Pid,
    info: Bytes,
}

impl IFrame {
    pub(crate) fn new(
        ctx: &LinkContext,
        ns: Seq,
        nr: Seq,
        polled: bool,
        pid: urf_protocol::ax25::Pid,
        info: Bytes,
    ) -> Result<Self, ErrorCode> {
        let limit = ctx.receive_limit();
        if info.len() > usize::from(limit) {
            return Err(ErrorCode::O { octets: info.len(), limit });
        }
        Ok(Self { ns, nr, polled, pid, info })
    }
}

#[derive(Debug, Clone)]
pub(crate) struct SFrame {
    kind: SupervisoryKind,
    nr: Seq,
    acknowledged: Option<Seq>,
    polled: bool,
    selected: Selected,
}

impl SFrame {
    pub(crate) fn new(frame: &Frame, kind: SupervisoryKind, nr: Seq) -> Self {
        let acknowledges = kind != SupervisoryKind::Srej || frame.poll_final();
        Self {
            kind,
            nr,
            acknowledged: acknowledges.then_some(nr),
            polled: frame.is_poll(),
            selected: Selected::of(frame),
        }
    }
}

// In-state operations use `&mut self` rather than consume-and-produce because
// the state type does not change.  State-changing transitions (disc, sabm
// received, t1 expiry) consume self and return the new state type.
impl Connected {
    /// Initial Connected state: all sequences zero, all flags clear,
    /// and windows sized to what was negotiated.
    pub(crate) fn initial(recovery: Recovery) -> Self {
        Self {
            windows: Box::new(Windows::new(recovery.window_size())),
            reject_mode: recovery.reject_mode(),
            flow: Busy::empty(),
            conditions: Conditions::default(),
            taken: Taken::Nothing,
            xid_answered: None,
            data_crossed: false,
        }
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

    // ---------------------------------------------------------------
    // Flow control transitions.
    // ---------------------------------------------------------------

    /// Transition: peer sent RNR — we cannot transmit.
    fn enter_tx_busy(&mut self) {
        self.flow.insert(Busy::TX);
    }

    /// Transition: peer sent RR or REJ — we can transmit again.
    fn exit_tx_busy(&mut self) {
        self.flow.remove(Busy::TX);
    }

    /// The PID of the next deliverable frame, if there is one, so the
    /// caller can take it only when whoever it is for has room.
    pub fn next_rx_pid(&self) -> Option<urf_protocol::ax25::Pid> {
        self.windows.rx.peek().map(|(pid, _)| *pid)
    }

    /// Consume the next deliverable frame for the session.
    ///
    /// Returns `Some((pid, data))` if the head slot is occupied.
    /// Advances V(R).  The caller (or a compression layer above) interprets
    /// the PID to handle compressed batches.
    ///
    /// The frame was acknowledged when it arrived, so taking it says
    /// nothing to the peer -- except where the buffer was full and
    /// this made room, which is the RNR withdrawn: an RR at the same
    /// N(R), queued in the window, tells the peer it may send again.
    pub(crate) fn take_rx_data(
        &mut self,
        ctx: &LinkContext,
    ) -> Option<(urf_protocol::ax25::Pid, Bytes)> {
        let taken = self.windows.rx.take_next()?;
        self.room_changed(ctx);
        Some(taken)
    }

    fn room_changed(&mut self, ctx: &LinkContext) {
        let full = self.windows.rx.is_full();
        if full == self.flow.contains(Busy::RX) {
            return;
        }
        self.flow.set(Busy::RX, full);
        self.windows.tx.push(response_s(ctx, self.receiver(), self.windows.rx.vr()));
        self.conditions.ack_pending = false;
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

    /// Advance V(A) to `nr` and drain acknowledged frames.
    ///
    /// The pending queue is contiguous by construction — entry `i`
    /// has N(S) = `va.advance(i)`.  The drain count is exact.
    /// Take the acknowledgment up to `nr`.  The first frame out is
    /// the one being timed, so an acknowledgment that moves V(A) ends
    /// its round trip.
    fn acknowledge_up_to(&mut self, ctx: &LinkContext, nr: Seq) -> RoundTrip {
        let advanced = nr != self.va();
        if advanced {
            // A frame got through in sequence: not a REJ storm, and
            // the peer has taken something on this link.
            self.conditions.rejects = 0;
            self.conditions.retry_count =
                ctx.retries_restart().after_progress(self.conditions.retry_count);
            self.taken = Taken::Something;
        }
        self.windows.tx.acknowledge_up_to(nr);
        if advanced && self.conditions.timed == Some(Timed::Frame) {
            self.conditions.timed = None;
            return RoundTrip::End { allowance: Duration::ZERO };
        }
        RoundTrip::None
    }

    /// What an acknowledgment does to T1 and T3, once taken, with
    /// `advanced` saying whether it moved V(A): SDL C4.7's check I
    /// frames acknowledged, as Linux's ax25_check_iframes_acked has it.
    /// Everything acknowledged stops T1 and starts T3 to watch the idle
    /// link; something more, short of everything, starts T1 over for
    /// what is left.  A busy peer's T1 runs on, so that the link asks
    /// again if it never says otherwise ([`Self::peer_busy`]).
    fn acknowledged(&self, ctx: &LinkContext, advanced: bool) -> Timers {
        if self.flow.contains(Busy::TX) {
            Timers::NONE
        } else if self.va() == self.vs() {
            Timers::stop(TimerId::T1).and_start(TimerId::T3, ctx.params.idle_timeout)
        } else if advanced {
            Timers::start(TimerId::T1, ctx.timing.t1())
        } else {
            Timers::NONE
        }
    }

    /// What was being timed goes out again: Karn's rule discards it,
    /// an answer being to either copy.
    fn sent_again(&mut self) -> RoundTrip {
        match self.conditions.timed.take() {
            Some(_) => RoundTrip::Discard,
            None => RoundTrip::None,
        }
    }

    /// The lifetime timer expired: the acknowledgments the guard
    /// counts move an epoch on, and the timer runs on while anything is
    /// outstanding or still counted.
    pub(crate) fn on_lifetime_expired(&mut self) -> WindowEffects {
        let timers = match self.windows.tx.turn_lifetime_epoch() {
            Some(lifetime) => Timers::start(TimerId::Lifetime, lifetime),
            None => Timers::NONE,
        };
        WindowEffects { timers, ..WindowEffects::NONE }
    }

    /// T2 expired — send pending acknowledgment if one is due.
    pub(crate) fn on_t2_expired(&mut self, ctx: &LinkContext) {
        if self.conditions.ack_pending {
            self.conditions.ack_pending = false;
            self.windows.tx.push(Frame::response_s(
                ctx.remote_id,
                ctx.local_id,
                self.receiver(),
                self.windows.rx.vr(),
                Final::NotFinal,
            ));
        }
    }

    /// The enquiry: RR at V(R) with P set, which asks the peer to say
    /// where it is.
    fn enquiry(&self, ctx: &LinkContext) -> Frame {
        Frame::command_s(
            ctx.remote_id,
            ctx.local_id,
            SupervisoryKind::Rr,
            self.windows.rx.vr(),
            Poll::Poll,
        )
    }

    fn give_up(self, ctx: &LinkContext) -> (Disconnected, Effects) {
        let code = self.exhausted();
        self.leave(ctx, Indication::Error { code }, Final::NotFinal)
    }

    pub(crate) fn gives_up_on_the_missing_frame(&self, ctx: &LinkContext) -> bool {
        let limit = ctx.params.missing_frame_limit;
        limit.is_some_and(|limit| self.conditions.polls_with_a_frame_missing >= limit.get())
    }

    pub(crate) fn leave_for_the_missing_frame(self, ctx: &LinkContext) -> (Disconnected, Effects) {
        let ns = self.windows.rx.vr();
        let polls = self.conditions.polls_with_a_frame_missing;
        self.leave(ctx, Indication::MissingFrame { ns, polls }, Final::Final)
    }

    pub(crate) fn leave(
        mut self,
        ctx: &LinkContext,
        why: Indication,
        f: Final,
    ) -> (Disconnected, Effects) {
        // A station that leaves a link after an error says so with
        // DM (6.3.5, SDL C4.5c), so a peer that can hear us does
        // not go on as though the link were up.
        let dm = Frame::response_u(ctx.remote_id, ctx.local_id, Unnumbered::Dm, f);
        // What the peer sent that the session has not taken goes
        // to it first, the window going with this state.
        let mut indications = self.undelivered();
        indications.push(why);
        (Disconnected, Effects { transmit: vec![dm], indications, ..Effects::EMPTY })
    }

    /// What N2 unanswered enquiries mean (SDL C4.5c): error I with
    /// frames unacknowledged, whatever the peer said of its receiver;
    /// otherwise U where the peer is busy, and T where it is silent.
    fn exhausted(&self) -> ErrorCode {
        if self.va() != self.vs() {
            ErrorCode::I
        } else if self.flow.contains(Busy::TX) {
            ErrorCode::U
        } else {
            ErrorCode::T
        }
    }

    /// T1 or T3 ran out on a link that is up: the peer is asked, and
    /// the link is in timer recovery with one enquiry out (SDL C4.4b,
    /// RC <- 1), timed as a fresh command.
    fn enquire(mut self, ctx: &LinkContext) -> TimerRecovery {
        let rr = self.enquiry(ctx);
        self.windows.tx.enquire(rr);
        self.conditions.retry_count = 1;
        self.conditions.timed = Some(Timed::Poll);
        TimerRecovery { inner: self, resend: Resend::OnAnswer }
    }

    /// T1 expired with something unanswered: recovery.
    pub(crate) fn on_t1_expired(self, ctx: &LinkContext) -> (TimerRecovery, WindowEffects) {
        let effects = WindowEffects {
            timers: Timers::start(TimerId::T1, ctx.timing.t1()),
            round_trip: RoundTrip::Begin,
            ..WindowEffects::NONE
        };
        (self.enquire(ctx), effects)
    }

    /// T3 expired — idle supervision: is the peer still there?
    pub(crate) fn on_t3_expired(self, ctx: &LinkContext) -> (TimerRecovery, WindowEffects) {
        let effects = WindowEffects {
            timers: Timers::stop(TimerId::T3).and_start(TimerId::T1, ctx.timing.t1()),
            round_trip: RoundTrip::Begin,
            ..WindowEffects::NONE
        };
        (self.enquire(ctx), effects)
    }

    pub(crate) fn can_send(&self) -> bool {
        !self.flow.contains(Busy::TX) && !self.windows.tx.is_full()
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
        pid: urf_protocol::ax25::Pid,
        data: Bytes,
    ) -> Result<WindowEffects, Bytes> {
        // A caller holds its data until the answer settles the window
        // and the I field it may fill.  The station that answered a
        // SABME holds nothing: its own defaults are what a v2.0 link
        // would use, and its XID only asks whether the far end agrees
        // about the modulus, so waiting would cost a round trip on
        // every inbound link, and a T1 where the far end does no XID.
        if !self.can_send() {
            return Err(data);
        }
        let was_idle = self.windows.tx.outstanding() == 0;
        self.windows.tx.send(ctx.local_id, ctx.remote_id, self.windows.rx.vr(), pid, data)?;
        self.conditions.ack_pending = false;
        self.data_crossed = true;

        // Start T1 if this is the first outstanding frame, which T3,
        // watching the idle link, gives way to (SDL C4.4, I frame pops
        // off queue), and the lifetime timer if it is not running.
        let mut timers = Timers::NONE;
        if was_idle {
            timers = timers.and_start(TimerId::T1, ctx.timing.t1()).and_stop(TimerId::T3);
        }
        if let Some(lifetime) = self.windows.tx.start_lifetime() {
            timers = timers.and_start(TimerId::Lifetime, lifetime);
        }
        let round_trip = if was_idle {
            self.conditions.timed = Some(Timed::Frame);
            RoundTrip::Begin
        } else {
            RoundTrip::None
        };
        Ok(WindowEffects { timers, round_trip, ..WindowEffects::NONE })
    }

    /// Received a supervisory frame (RR, RNR, REJ, SREJ) from the peer.
    pub(crate) fn on_s_frame(&mut self, ctx: &LinkContext, frame: SFrame) -> WindowEffects {
        let SFrame { nr, acknowledged, polled, .. } = frame;
        self.conditions.heard_numbered = true;

        // Validate and advance V(A), drain acknowledged frames.
        if !nr.in_window(self.va(), self.vs()) {
            return WindowEffects {
                indications: vec![Indication::Error { code: ErrorCode::J }],
                ..WindowEffects::NONE
            };
        }
        let acknowledged = acknowledged.unwrap_or(self.va());
        let advanced = acknowledged != self.va();
        let ended = self.acknowledge_up_to(ctx, acknowledged);

        let out = self.on_s_kind(ctx, frame, advanced);
        let out = WindowEffects { round_trip: ended.or(out.round_trip), ..out };
        if polled {
            // An enquiry: answered at once with F set, whatever else
            // the frame did.
            self.answer_poll(ctx);
        }
        out
    }

    /// The enquiry response: RR, REJ, SREJ, or RNR while we are busy, as a
    /// response with F set at V(R).  It says what any owed
    /// acknowledgment would have, so none is owed.
    fn answer_poll(&mut self, ctx: &LinkContext) {
        if self.conditions.rejected != Rejected::Nothing && !self.flow.contains(Busy::RX) {
            self.conditions.polls_with_a_frame_missing =
                self.conditions.polls_with_a_frame_missing.saturating_add(1);
        }
        self.conditions.ack_pending = false;
        let answer = self.poll_answer(ctx);
        self.windows.tx.push(answer);
    }

    pub(crate) fn answer_rr_or_rnr(&mut self, ctx: &LinkContext) {
        self.conditions.ack_pending = false;
        let answer = self.rr_or_rnr(ctx);
        self.windows.tx.push(answer);
    }

    fn poll_answer(&mut self, ctx: &LinkContext) -> Frame {
        self.waiting_rej(ctx).unwrap_or_else(|| self.receive_status(ctx))
    }

    fn waiting_rej(&mut self, ctx: &LinkContext) -> Option<Frame> {
        let vr = self.windows.rx.vr();
        let withdrawn = !self.flow.contains(Busy::RX) && self.windows.tx.withdraw_rej(vr);
        withdrawn.then(|| {
            Frame::response_s(ctx.remote_id, ctx.local_id, SupervisoryKind::Rej, vr, Final::Final)
        })
    }

    fn receive_status(&mut self, ctx: &LinkContext) -> Frame {
        let missing = self.missing_at_poll();
        let Some((&first, others)) = missing.split_first() else {
            return self.rr_or_rnr(ctx);
        };
        let lists_all = self.reject_mode == RejectMode::SrejMultiframe;
        self.windows.tx.withdraw_srejs(|nr| lists_all || nr == first);
        self.conditions.rejected.srej(&missing);
        self.srej(ctx, first, others)
    }

    fn rr_or_rnr(&self, ctx: &LinkContext) -> Frame {
        let vr = self.windows.rx.vr();
        Frame::response_s(ctx.remote_id, ctx.local_id, self.receiver(), vr, Final::Final)
    }

    fn settle_reject_mode(&mut self, mode: RejectMode) {
        self.reject_mode = mode;
        if mode == RejectMode::Rej && self.conditions.rejected != Rejected::Rej {
            self.conditions.rejected = Rejected::Nothing;
        }
    }

    fn missing_at_poll(&self) -> Vec<Seq> {
        if self.flow.contains(Busy::RX) || self.conditions.rejected == Rejected::Rej {
            return vec![];
        }
        let missing = self.windows.rx.missing();
        match self.reject_mode {
            RejectMode::Rej => vec![],
            RejectMode::Srej => missing.take(1).collect(),
            RejectMode::SrejMultiframe => missing.collect(),
        }
    }

    fn receiver(&self) -> SupervisoryKind {
        if self.flow.contains(Busy::RX) { SupervisoryKind::Rnr } else { SupervisoryKind::Rr }
    }

    /// The peer is busy: nothing more goes until it says otherwise, and
    /// T1 runs so that the link asks again if it never does, as the
    /// AX.25 2.2 SDL's check of acknowledged I-frames has it.  An RNR
    /// the medium delivers after the RR that withdrew it would
    /// otherwise leave a link with nothing outstanding silent.
    /// With frames outstanding T1 runs already.
    fn peer_busy(&mut self, ctx: &LinkContext) -> WindowEffects {
        let was_busy = self.flow.contains(Busy::TX);
        self.enter_tx_busy();
        let timers = if self.va() == self.vs() && !was_busy {
            Timers::start(TimerId::T1, ctx.timing.t1()).and_stop(TimerId::T3)
        } else {
            Timers::NONE
        };
        WindowEffects { timers, ..WindowEffects::NONE }
    }

    /// What an S-frame's kind does once its N(R) is taken, `advanced`
    /// saying whether that moved V(A).
    fn on_s_kind(&mut self, ctx: &LinkContext, frame: SFrame, advanced: bool) -> WindowEffects {
        match frame.kind {
            SupervisoryKind::Rr => {
                self.exit_tx_busy();
                WindowEffects { timers: self.acknowledged(ctx, advanced), ..WindowEffects::NONE }
            }
            SupervisoryKind::Rnr => self.peer_busy(ctx),
            SupervisoryKind::Rej => self.rejected(ctx, frame.nr, advanced),
            SupervisoryKind::Srej => {
                self.selectively_rejected(ctx, frame.nr, frame.selected, advanced)
            }
        }
    }

    fn selectively_rejected(
        &mut self,
        ctx: &LinkContext,
        nr: Seq,
        selected: Selected,
        advanced: bool,
    ) -> WindowEffects {
        let indications = self.send_selected(ctx, nr, selected);
        let timers = if self.va() == self.vs() {
            self.acknowledged(ctx, advanced)
        } else {
            Timers::start(TimerId::T1, ctx.timing.t1()).and_stop(TimerId::T3)
        };
        WindowEffects { timers, indications, round_trip: self.sent_again(), lesson: None }
    }

    fn send_selected(&mut self, ctx: &LinkContext, nr: Seq, selected: Selected) -> Vec<Indication> {
        let (frames, indications) = match selected {
            Selected::Frames(frames) => (frames, vec![]),
            Selected::Unreadable(list) => (vec![nr], vec![Indication::SrejListUnreadable { list }]),
        };
        let vr = self.windows.rx.vr();
        for ns in frames {
            self.windows.tx.retransmit_one(ctx.local_id, ctx.remote_id, vr, ns);
        }
        indications
    }

    /// The peer's REJ, its N(R) taken: what is unacknowledged from `nr`
    /// goes again at once, which is its point, recovery from one frame
    /// lost or out of order without waiting for T1.  T1 starts over on
    /// it and T3 stops, as C4.4's REJ stops both and the frame that
    /// pops off the queue starts T1.
    ///
    /// A peer that answers every burst with another REJ would have the
    /// link retransmit as fast as the channel takes it and never reach
    /// N2, which every other recovery path counts toward (Linux net/ax25
    /// had this: linux-netdev/mod-orphan PR 8).  So a REJ counts as a T1
    /// expiry does; past N2 with nothing acknowledged since, the burst
    /// waits for T1, and recovery gives up as it always did.
    /// With nothing left to send again, or past N2, the
    /// REJ is an acknowledgment like any other.
    fn rejected(&mut self, ctx: &LinkContext, nr: Seq, advanced: bool) -> WindowEffects {
        self.exit_tx_busy();
        if self.conditions.rejects >= ctx.params.max_retries || self.va() == self.vs() {
            return WindowEffects {
                timers: self.acknowledged(ctx, advanced),
                ..WindowEffects::NONE
            };
        }
        self.conditions.rejects += 1;
        self.windows.tx.rejected();
        self.windows.tx.retransmit_from(ctx.local_id, ctx.remote_id, self.windows.rx.vr(), nr);
        WindowEffects {
            timers: Timers::start(TimerId::T1, ctx.timing.t1()).and_stop(TimerId::T3),
            round_trip: self.sent_again(),
            ..WindowEffects::NONE
        }
    }

    /// Received an I-frame from the peer.
    ///
    /// Inserts the frame into the receive window and sends the
    /// appropriate protocol response.  Data delivery is NOT through
    /// `WindowEffects` — the session pulls via `ReceiveWindow::take_next()`.
    pub(crate) fn on_i_frame(&mut self, ctx: &LinkContext, frame: IFrame) -> WindowEffects {
        self.conditions.heard_numbered = true;
        self.data_crossed = true;
        let polled = frame.polled;
        let outside = self.outside_window(frame.ns);
        let out = self.on_i_content(ctx, frame);
        match (polled, outside) {
            (true, true) => self.answer_rr_or_rnr(ctx),
            (true, false) => self.answer_poll(ctx),
            (false, _) => {}
        }
        out
    }

    fn outside_window(&self, ns: Seq) -> bool {
        usize::from(ns.distance_from(self.windows.rx.vr())) >= self.windows.rx.reach()
    }

    /// What an I-frame's numbers and text do, before any enquiry it
    /// makes is answered.
    fn on_i_content(&mut self, ctx: &LinkContext, frame: IFrame) -> WindowEffects {
        let nr = frame.nr;

        // Process N(R): acknowledge our frames up to N(R).
        if !nr.in_window(self.va(), self.vs()) {
            return WindowEffects {
                indications: vec![Indication::Error { code: ErrorCode::J }],
                ..WindowEffects::NONE
            };
        }
        let advanced = nr != self.va();
        let ended = self.acknowledge_up_to(ctx, nr);
        let acknowledged = self.acknowledged(ctx, advanced);
        let out = self.on_i_ns(ctx, frame);
        WindowEffects {
            timers: acknowledged.then(out.timers),
            round_trip: ended.or(out.round_trip),
            ..out
        }
    }

    /// What an I-frame's N(S) and text do, its N(R) taken.
    fn on_i_ns(&mut self, ctx: &LinkContext, frame: IFrame) -> WindowEffects {
        let ns = frame.ns;
        // Window full — cannot accept.
        if self.windows.rx.is_full() {
            return WindowEffects::NONE;
        }

        if self.outside_window(ns) {
            return WindowEffects::NONE;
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
        let window_size = self.windows.rx.reach();
        let ahead = ns.distance_from(self.windows.rx.vr()) as usize;
        if ahead >= modulus - window_size {
            self.reject_dropped(ctx, ns);
            return WindowEffects::NONE;
        }

        // Check N(S) against the receive window, whose room is
        // measured from what the session has not taken.
        if !self.windows.rx.in_window(ns) {
            self.reject_dropped(ctx, ns);
            return WindowEffects::NONE;
        }

        self.file(ctx, frame)
    }

    /// File an I-frame whose N(S) is within the receive window, and
    /// send what it calls for: REJ or SREJ for a gap, RNR where it
    /// fills the window.
    fn file(&mut self, ctx: &LinkContext, frame: IFrame) -> WindowEffects {
        let ns = frame.ns;
        let in_sequence = ns == self.windows.rx.vr();
        let old_high = self.windows.rx.high();
        if !self.windows.rx.insert(ns, (frame.pid, frame.info)) {
            self.reject_copy(ctx);
            return WindowEffects::NONE;
        }

        // Received is acknowledged: V(R) has moved, and the peer is
        // owed word of it, which T2 sends unless a frame with N(R)
        // goes out first.  Acknowledging only what the session has
        // read would look, to the peer, exactly like the frame having
        // been lost.
        if in_sequence {
            self.conditions.ack_pending = true;
            self.conditions.polls_with_a_frame_missing = 0;
        }

        // The frame V(R) waited for ends the reject exception, so the
        // next loss is rejected in its turn (4.3.2.3, SDL C4.4c).
        self.end_reject(ctx, ns, in_sequence);

        // Check for gaps requiring reject.
        self.reject_response(ctx, ns, in_sequence, old_high);

        // Nowhere to put another: that is what RNR says, and it is
        // how a session that has stopped reading stops the peer.
        if self.windows.rx.is_full() {
            self.flow.insert(Busy::RX);
            self.conditions.ack_pending = true;
        }

        if !self.conditions.ack_pending {
            return WindowEffects::NONE;
        }
        WindowEffects {
            timers: Timers::start(TimerId::T2, ctx.params.resp_delay),
            ..WindowEffects::NONE
        }
    }

    fn end_reject(&mut self, ctx: &LinkContext, ns: Seq, in_sequence: bool) {
        let never_asked_for = self.conditions.rejected.arrived(ns, in_sequence);
        if !never_asked_for.is_empty() {
            self.reject_out_of_sequence(ctx);
        }
    }

    fn reject_dropped(&mut self, ctx: &LinkContext, ns: Seq) {
        self.conditions.rejected.dropped(ns);
        self.reject_out_of_sequence(ctx);
    }

    fn reject_copy(&mut self, ctx: &LinkContext) {
        // A copy of a frame already buffered: past V(R), since
        // V(R)'s slot is the first empty one, so out of sequence
        // and rejected as such when no REJ stands.
        if self.reject_mode == RejectMode::Rej {
            self.reject_out_of_sequence(ctx);
        }
    }

    /// Send what a gap calls for, after inserting a frame into the window.
    ///
    /// In REJ mode: send REJ(V(R)) for a frame out of sequence when no
    /// REJ already stands (4.3.2.3, SDL C4.4c).  A frame in sequence is
    /// never rejected, whatever gap the frames buffered past it leave:
    /// that gap is the loss already rejected, which the go-back-N
    /// retransmission in flight fills, and rejecting it again for each
    /// frame of that retransmission sends the peer back each time.
    ///
    /// In SREJ mode: send SREJ for each sequence in the newly revealed
    /// gap range `old_high..ns` (half-open), or one that lists them all
    /// where the peer agreed to it.  If the gap is large
    /// (more than half the window or > 8), fall back to REJ(V(R)).
    ///
    /// The gap is what lies between the old high and `ns` when the
    /// frame moved the window's high; V(R) is what a REJ names, since
    /// that is the first one missing.
    fn reject_response(&mut self, ctx: &LinkContext, ns: Seq, in_sequence: bool, old_high: Seq) {
        match self.reject_mode {
            RejectMode::Rej => {
                if !in_sequence {
                    self.reject_out_of_sequence(ctx);
                }
            }
            RejectMode::Srej | RejectMode::SrejMultiframe => {
                // Only SREJ for newly revealed gaps (old_high..ns).
                // If ns didn't extend high, this is a gap-fill — the
                // missing frame was already requested.
                let gap_len =
                    if self.windows.rx.high() != old_high { ns.distance_from(old_high) } else { 0 };

                if gap_len == 0 || self.conditions.rejected == Rejected::Rej {
                    return;
                }

                // Large gap → fall back to REJ.
                let window_size = self.windows.rx.capacity();
                let wide = usize::from(gap_len) > window_size / 2 || gap_len > 8;
                if wide && self.conditions.rejected == Rejected::Nothing {
                    self.reject_out_of_sequence(ctx);
                    return;
                }

                let gap: Vec<Seq> = (0..gap_len).map(|i| old_high.advance(i)).collect();
                self.select(ctx, &gap);
            }
        }
    }

    fn select(&mut self, ctx: &LinkContext, missing: &[Seq]) {
        let per_frame = match self.reject_mode {
            RejectMode::SrejMultiframe => missing.len(),
            RejectMode::Rej | RejectMode::Srej => 1,
        };
        for listed in missing.chunks(per_frame) {
            let srej = self.srej(ctx, listed[0], &listed[1..]);
            self.windows.tx.push(srej);
        }
        self.conditions.rejected.srej(missing);
    }

    fn srej(&self, ctx: &LinkContext, first: Seq, others: &[Seq]) -> Frame {
        let f = Final::from_bit(first == self.windows.rx.vr());
        Frame::response_s(ctx.remote_id, ctx.local_id, SupervisoryKind::Srej, first, f)
            .with_info(Selected::list(others.iter().copied()))
    }

    /// A frame out of sequence in REJ mode: REJ(V(R)), unless one
    /// already stands.
    fn reject_out_of_sequence(&mut self, ctx: &LinkContext) {
        if self.conditions.rejected.rej() {
            self.conditions.ack_pending = false;
            self.windows.tx.push(response_s(ctx, SupervisoryKind::Rej, self.windows.rx.vr()));
        }
    }

    /// Upper layer requests disconnect.  Send DISC, start T1.  What the
    /// peer sent that the session had not taken goes to it first.
    ///
    /// The DISC goes in hand rather than through the tx_window
    /// because this method consumes `self` — the Connected state, and
    /// the windows it holds, are dropped for AwaitingRelease.
    pub(crate) fn on_disconnect_request(mut self, ctx: &LinkContext) -> (AwaitingRelease, Effects) {
        let disc = command_u(ctx, Unnumbered::Disc);
        let effects = Effects {
            transmit: vec![disc],
            indications: self.undelivered(),
            timers: Timers::stop(TimerId::T3).and_start(TimerId::T1, ctx.timing.t1()),
            ..Effects::EMPTY
        };
        (AwaitingRelease::new(), effects)
    }

    /// The peer's DM while we are connected: it has no link with us,
    /// whatever we thought, so ours is down (error E): T1 and T3 stop
    /// and the session is told, after what the peer sent that it had
    /// not taken, the window going with this state.  Nothing is sent;
    /// there is nobody to send it to.
    pub(crate) fn on_peer_dm(mut self, ctx: &LinkContext) -> (Disconnected, Effects) {
        let mut indications = self.undelivered();
        indications.push(Indication::NoLink { remote: ctx.remote_id });
        let effects = Effects {
            timers: Timers::stop(TimerId::T1).and_stop(TimerId::T3),
            indications,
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
        let ua = response_u_echoing(ctx, Unnumbered::Ua, frame);
        // What the peer sent before it hung up goes first: the window
        // it is in goes with this state.
        let mut indications = self.undelivered();
        indications.push(Indication::Disconnect { remote: ctx.remote_id });
        let effects = Effects {
            transmit: vec![ua],
            timers: Timers::stop(TimerId::T1).and_stop(TimerId::T3),
            indications,
            ..Effects::EMPTY
        };
        (Disconnected, effects)
    }

    /// SABME received while connected on a link that does not speak
    /// v2.2 — refuse it and come down.
    ///
    /// The peer has asked to continue in a version this link cannot
    /// read, and what it had is gone with the reset it asked for:
    /// DM says so, and the link is disconnected rather than left
    /// pretending.  What the peer sent that the session had not taken
    /// goes to it first.
    pub(crate) fn refuse_connection(
        mut self,
        ctx: &LinkContext,
        frame: &Frame,
    ) -> (Disconnected, Effects) {
        let dm = response_u_echoing(ctx, Unnumbered::Dm, frame);
        let mut indications = self.undelivered();
        indications.push(Indication::ConnectRefused);
        let effects = Effects {
            transmit: vec![dm],
            timers: Timers::stop(TimerId::T1).and_stop(TimerId::T3),
            indications,
            ..Effects::EMPTY
        };
        (Disconnected, effects)
    }

    /// The peer's FRMR, error K, or its I field longer than the link
    /// takes, error O: `code` is reported, T3 stopped, and what the receive
    /// window held that the session had not taken goes to it first, the
    /// window going with this state.  What follows turns on what the
    /// peer has [`Taken`] of ours.
    ///
    /// A peer that has acknowledged an I frame of ours holds the link,
    /// and it is asked for again from the top at the modulus it ran
    /// (C4.4b, C4.5b's establish data link; 6.5): SABM or SABME.  One
    /// that has not may take that SABM(E) for a copy of the first and
    /// keep its numbers, as LinBPQ does until it has had an I frame from
    /// us, whatever else it has heard (L2Code.c 1283-1287, 2547), and
    /// then send again what we had taken: DISC goes, and the link is
    /// asked for once the peer has let it go, both ends starting from
    /// zero.  A link asked for again that the peer
    /// FRMRs before taking anything of ours is given up.
    pub(crate) fn establish_again(
        mut self,
        ctx: &mut LinkContext,
        code: ErrorCode,
    ) -> ConnectRequestResult {
        let mut indications = self.undelivered();
        indications.push(Indication::Error { code });
        if self.taken == Taken::NothingSinceAskedAgain {
            return self.given_up(ctx, indications);
        }
        self.ask_again(ctx, indications)
    }

    pub(crate) fn on_connect_request(mut self, ctx: &mut LinkContext) -> ConnectRequestResult {
        let undelivered = self.undelivered();
        self.ask_again(ctx, undelivered)
    }

    fn ask_again(
        self,
        ctx: &mut LinkContext,
        indications: Vec<Indication>,
    ) -> ConnectRequestResult {
        let modulus = self.modulus();
        if self.taken == Taken::Something {
            return asked_again(ctx, modulus, Timers::stop(TimerId::T3), indications);
        }
        let (mut released, mut effects) = self.on_disconnect_request(ctx);
        released.recall = Some(modulus);
        effects.indications = indications;
        ConnectRequestResult::Released(released, effects)
    }

    /// A link the peer has FRMRed again before taking anything on it,
    /// asked for again once already: it would only be FRMRed again, so
    /// DISC goes, the session is told the link failed, and nothing asks
    /// for it again.
    fn given_up(self, ctx: &LinkContext, mut indications: Vec<Indication>) -> ConnectRequestResult {
        indications.push(Indication::Failed);
        let effects = Effects {
            transmit: vec![command_u(ctx, Unnumbered::Disc)],
            timers: Timers::stop(TimerId::T1).and_stop(TimerId::T3),
            indications,
            ..Effects::EMPTY
        };
        ConnectRequestResult::Refused(Disconnected, effects)
    }

    /// Whether a SABM(E) of `kind` repeats the one that made this link:
    /// a copy of the one it answered, or the peer's that crossed its
    /// own, which the medium can still deliver, or,
    /// before the peer's first I frame, one of the link's own kind
    /// sent again because the UA was lost.
    pub(crate) fn repeats(&self, kind: UnnumberedKind) -> bool {
        let made_by: UnnumberedKind = mode_setting_command(self.modulus()).into();
        self.windows.tx.repeats(kind) || (!self.conditions.heard_numbered && kind == made_by)
    }

    /// A copy of the SABM(E) this link answered: answered again, since
    /// the peer may be waiting on it, and nothing else.
    pub(crate) fn answer_again(&mut self, ctx: &LinkContext, frame: &Frame) {
        self.windows.tx.push(response_u_echoing(ctx, Unnumbered::Ua, frame));
    }

    /// SABM(E) received while connected: the peer starts the link over
    /// at the modulus it asks for, with what the port gave it, as the
    /// SDL's "set version" has a reset do; what an XID settled on the
    /// old link goes with it.  The reset is reported (error F), after
    /// what the peer sent on the old link that the session had not taken.
    pub(crate) fn on_sabm_after(
        self,
        xid: Option<NegotiatedParams>,
        ctx: &mut LinkContext,
        frame: &Frame,
    ) -> (Connected, WindowEffects) {
        let modulus = modulus_asked_by(frame);
        ctx.start_over_after(xid, modulus);
        let made = accept_connection(ctx, frame, modulus);
        self.started_over(made)
    }

    fn started_over(
        mut self,
        (made, effects): (Connected, WindowEffects),
    ) -> (Connected, WindowEffects) {
        let mut indications = self.undelivered();
        indications.push(Indication::Error { code: ErrorCode::F });
        let timers = Timers::stop(TimerId::T1).then(effects.timers);
        (made, WindowEffects { timers, indications, ..effects })
    }

    /// XID command received: the peer proposes parameters, as the
    /// caller does once its SABME is taken, or as either end may on a
    /// link that is up.
    pub(crate) fn on_xid_command(&mut self, ctx: &mut LinkContext, frame: &Frame) -> WindowEffects {
        let peer = super::xid::XidParams::parse(frame.info()).ok();
        let agreed = peer.as_ref().map(|peer| self.agreed_with_caller(ctx, peer));
        if let Some(agreed) = agreed.filter(|agreed| agreed.modulus() == ctx.modulus()) {
            self.settle(ctx, agreed);
        }
        self.xid_answered = agreed;
        let said = agreed.unwrap_or(ctx.params.with_compression(ctx.compression()));
        let answer = response_u_echoing(ctx, Unnumbered::Xid, frame)
            .with_info(Bytes::from(super::xid::XidParams::from_params(&said).encode_answer()));
        self.windows.tx.push(answer);
        WindowEffects {
            indications: peer.as_ref().map_or_else(Vec::new, doubted),
            ..WindowEffects::NONE
        }
    }

    fn agreed_with_caller(
        &self,
        ctx: &LinkContext,
        peer: &super::xid::XidParams,
    ) -> NegotiatedParams {
        let ours = super::xid::XidParams::capabilities(&ctx.configured, ctx.version.speaks_v22());
        let agreed = ours.negotiate(peer);
        if agreed.modulus() == ctx.modulus() {
            self.compressing_as_it_may(ctx, agreed)
        } else {
            agreed
        }
    }

    fn compressing_as_it_may(
        &self,
        ctx: &LinkContext,
        agreed: NegotiatedParams,
    ) -> NegotiatedParams {
        if self.data_crossed && !ctx.compression() {
            NegotiatedParams { compression: Compression::Off, ..agreed }
        } else {
            agreed
        }
    }

    fn settle(&mut self, ctx: &mut LinkContext, agreed: NegotiatedParams) {
        ctx.agree(agreed);
        self.settle_reject_mode(ctx.params.recovery.reject_mode());
        self.windows.resize(ctx);
        self.room_changed(ctx);
    }
}

fn agreed_with(ctx: &LinkContext, peer: &super::xid::XidParams) -> Option<NegotiatedParams> {
    let modulus = ctx.params.modulus();
    let agreed = super::xid::XidParams::offer(&ctx.configured.at(modulus)).negotiate(peer);
    (agreed.modulus() == modulus).then_some(agreed)
}

/// State 4: timer recovery — retransmission after T1 expiry.
///
/// Wraps `Connected`, which it is with the peer being asked: what
/// the peer sent before is still the session's, so the link reaches
/// the `Connected` inside through [`Link::connected`](super::link::Link::connected).
#[derive(Debug, Clone)]
pub struct TimerRecovery {
    /// The underlying connected state.
    pub(crate) inner: Connected,
    pub(crate) resend: Resend,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Resend {
    OnAnswer,
    WhenNotBusy,
    Done,
}

impl TimerRecovery {
    /// T1 expired — send enquiry (RR P=1) or give up.
    pub(crate) fn on_t1_expired(mut self, ctx: &LinkContext) -> Retry<Self, WindowEffects> {
        if self.inner.conditions.retry_count >= ctx.params.max_retries {
            let (next, effects) = self.inner.give_up(ctx);
            return Retry::GiveUp(next, effects);
        }
        self.inner.conditions.retry_count += 1;
        if self.resend == Resend::Done {
            self.resend = Resend::OnAnswer;
        }
        let rr = self.inner.enquiry(ctx);
        self.inner.windows.tx.enquire(rr);
        let effects = WindowEffects {
            timers: Timers::start(TimerId::T1, ctx.timing.t1()),
            round_trip: self.inner.sent_again(),
            ..WindowEffects::NONE
        };
        Retry::Again(self, effects)
    }

    fn enquiry_round_trip(&mut self, ctx: &LinkContext) -> RoundTrip {
        // The enquiry's answer, and the round trip it measures: an
        // enquiry is short and answered at once, so a data frame's
        // allowance is added.
        match self.inner.conditions.timed.take() {
            Some(Timed::Poll) => {
                RoundTrip::End { allowance: ctx.timing.poll_allowance(ctx.params.resp_delay) }
            }
            _ => RoundTrip::None,
        }
    }

    fn answer_round_trip(&mut self, ctx: &LinkContext, kind: SupervisoryKind) -> RoundTrip {
        match (kind, self.enquiry_round_trip(ctx)) {
            (SupervisoryKind::Srej, RoundTrip::End { .. }) => RoundTrip::Discard,
            (_, round_trip) => round_trip,
        }
    }

    /// RR or RNR response with F=1: the answer to our enquiry, which
    /// ends recovery only where it leaves nothing unacknowledged (SDL
    /// C4.5b).
    pub(crate) fn on_final_response(mut self, ctx: &LinkContext, frame: SFrame) -> Answered {
        let SFrame { kind, nr, .. } = frame;
        self.inner.conditions.heard_numbered = true;
        if !nr.in_window(self.inner.va(), self.inner.vs()) {
            let effects = WindowEffects {
                indications: vec![Indication::Error { code: ErrorCode::J }],
                ..WindowEffects::NONE
            };
            return Answered::Recovering(self, effects);
        }
        let round_trip = self.answer_round_trip(ctx, kind);
        self.inner.acknowledge_up_to(ctx, nr);
        let was_busy = self.inner.flow.contains(Busy::TX);
        if kind == SupervisoryKind::Rnr {
            self.inner.enter_tx_busy();
        } else {
            self.inner.exit_tx_busy();
        }

        // Everything sent is acknowledged: T1 stops, T3 watches the
        // idle link, unless the peer is busy, and the retry count
        // starts over, which nothing short of this does.  Something is
        // not: it goes again from V(A), as the SDL's "invoke
        // retransmission", T1 runs on it, and recovery goes on, so a
        // peer that is not busy, answers every enquiry and acknowledges
        // nothing is given up on at N2.  To a peer that answered RNR nothing goes:
        // the SDL's "I frame pops off queue" holds what that queued
        // while the peer is busy, as Linux's ax25_kick does, and the RR
        // that says it is busy no more is what sends it again.
        let still_busy = ctx.disconnect_pending() && self.inner.flow.contains(Busy::TX);
        if self.inner.va() == self.inner.vs() && !still_busy {
            return self.recovered(ctx, kind, round_trip);
        }
        if kind == SupervisoryKind::Rnr && !ctx.disconnect_pending() {
            self.inner.conditions.retry_count = 0;
        }
        if self.resend == Resend::Done && matches!(kind, SupervisoryKind::Rr | SupervisoryKind::Rej)
        {
            let effects = WindowEffects { round_trip, ..WindowEffects::NONE };
            return Answered::Recovering(self, effects);
        }
        let indications = self.resend(ctx, frame, was_busy);
        let effects = WindowEffects {
            timers: Timers::start(TimerId::T1, ctx.timing.t1()).and_stop(TimerId::T3),
            indications,
            round_trip,
            ..WindowEffects::NONE
        };
        Answered::Recovering(self, effects)
    }

    fn resend(&mut self, ctx: &LinkContext, frame: SFrame, was_busy: bool) -> Vec<Indication> {
        match frame.kind {
            SupervisoryKind::Rnr => {
                self.resend = Resend::WhenNotBusy;
                vec![]
            }
            SupervisoryKind::Srej => {
                if self.resend == Resend::WhenNotBusy {
                    self.resend = Resend::OnAnswer;
                }
                let tx = &self.inner.windows.tx;
                let selected = frame.selected.without(|ns| tx.sent_since_enquiry(ns));
                self.inner.send_selected(ctx, frame.nr, selected)
            }
            SupervisoryKind::Rr | SupervisoryKind::Rej => {
                if !was_busy {
                    self.inner.windows.tx.missing_at_enquiry();
                }
                self.resend_from_va(ctx);
                self.resend = Resend::Done;
                vec![]
            }
        }
    }

    fn recovered(
        mut self,
        ctx: &LinkContext,
        kind: SupervisoryKind,
        round_trip: RoundTrip,
    ) -> Answered {
        self.inner.conditions.retry_count = 0;
        let timers = match kind {
            SupervisoryKind::Rnr => {
                Timers::start(TimerId::T1, ctx.timing.t1()).and_stop(TimerId::T3)
            }
            _ => Timers::stop(TimerId::T1).and_start(TimerId::T3, ctx.params.idle_timeout),
        };
        let effects = WindowEffects { timers, round_trip, ..WindowEffects::NONE };
        Answered::Recovered(self.inner, effects)
    }

    fn resend_from_va(&mut self, ctx: &LinkContext) {
        let from = self.inner.va();
        self.inner.windows.tx.retransmit_from(
            ctx.local_id,
            ctx.remote_id,
            self.inner.windows.rx.vr(),
            from,
        );
    }

    /// An S-frame that does not end recovery: its N(R) and kind are
    /// taken as in Connected, but T1 runs on whatever it acknowledges
    /// and T3 does not start.  Only the F=1 response ends timer
    /// recovery, and T1 running out is what asks for it again; stopped
    /// here, the link would wait in recovery with nothing to wake it.
    pub(crate) fn on_s_frame(&mut self, ctx: &LinkContext, frame: SFrame) -> WindowEffects {
        let kind = frame.kind;
        let out = self.inner.on_s_frame(ctx, frame);
        let resent = self.busy_cleared(ctx, kind);
        WindowEffects { timers: out.timers.sparing_t1_and_t3().then(resent), ..out }
    }

    fn busy_cleared(&mut self, ctx: &LinkContext, kind: SupervisoryKind) -> Timers {
        if self.resend != Resend::WhenNotBusy || self.inner.flow.contains(Busy::TX) {
            return Timers::NONE;
        }
        if kind != SupervisoryKind::Rr || self.inner.va() == self.inner.vs() {
            self.resend = Resend::OnAnswer;
            return Timers::NONE;
        }
        self.resend_from_va(ctx);
        self.resend = Resend::Done;
        Timers::start(TimerId::T1, ctx.timing.t1())
    }

    pub(crate) fn on_data_request(
        &mut self,
        ctx: &LinkContext,
        pid: urf_protocol::ax25::Pid,
        data: Bytes,
    ) -> Result<WindowEffects, Bytes> {
        let timed = self.inner.conditions.timed;
        let out = self.inner.on_data_request(ctx, pid, data)?;
        self.inner.conditions.timed = timed;
        Ok(WindowEffects {
            timers: out.timers.sparing_t1_and_t3(),
            round_trip: RoundTrip::None,
            ..out
        })
    }

    /// An I-frame during timer recovery: taken as in Connected, but,
    /// as for an S-frame, T1 runs on and T3 does not start, as Linux's
    /// state 4 takes its N(R) and nothing else.
    pub(crate) fn on_i_frame(&mut self, ctx: &LinkContext, frame: IFrame) -> WindowEffects {
        let out = self.inner.on_i_frame(ctx, frame);
        WindowEffects { timers: out.timers.sparing_t1_and_t3(), ..out }
    }
}

#[derive(Debug, Clone)]
pub struct Negotiating {
    pub(crate) inner: Connected,
    pub(crate) retry_count: u8,
}

impl Negotiating {
    fn begin(ctx: &LinkContext, inner: Connected) -> (Self, Timers) {
        let mut negotiating = Self { inner, retry_count: 0 };
        let timers = negotiating.ask(ctx);
        (negotiating, timers)
    }

    fn ask(&mut self, ctx: &LinkContext) -> Timers {
        let offer = ctx.configured.at(ctx.params.modulus());
        let (xid, wait) = xid_command(ctx, &offer, Order::Figure);
        self.inner.windows.tx.push(xid);
        Timers::start(TimerId::T1, wait).and_stop(TimerId::T3)
    }

    pub(crate) fn on_t1_expired(mut self, ctx: &LinkContext) -> Negotiated {
        if self.retry_count >= ctx.params.xid_max_retries {
            return self.over(ctx, Opening::V20Plus, Vec::new());
        }
        self.retry_count += 1;
        let timers = self.ask(ctx);
        Negotiated::Asking(self, WindowEffects { timers, ..WindowEffects::NONE })
    }

    pub(crate) fn on_xid_response(mut self, ctx: &mut LinkContext, frame: &Frame) -> Negotiated {
        if !frame.poll_final() {
            let unasked = Indication::Error { code: ErrorCode::D };
            let out = WindowEffects { indications: vec![unasked], ..WindowEffects::NONE };
            return Negotiated::Asking(self, out);
        }
        let peer = super::xid::XidParams::parse(frame.info()).ok();
        if let Some(agreed) = peer.as_ref().and_then(|peer| agreed_with(ctx, peer)) {
            self.inner.settle(ctx, agreed);
        }
        let mut indications = peer.as_ref().map_or_else(Vec::new, doubted);
        if ctx.xid_unanswered {
            indications.push(Indication::XidAnsweredOnlyOnTheLink);
        }
        self.over(ctx, Opening::V22Minus, indications)
    }

    pub(crate) fn on_frmr(self, ctx: &mut LinkContext) -> ConnectRequestResult {
        let mut asked = self.inner.establish_again(ctx, ErrorCode::K);
        asked.effects_mut().lesson = ctx.link_opened_as(Opening::V20Plus);
        asked
    }

    fn over(
        self,
        ctx: &LinkContext,
        opened_as: Opening,
        indications: Vec<Indication>,
    ) -> Negotiated {
        let timers = if self.inner.flow.contains(Busy::TX) {
            Timers::start(TimerId::T1, ctx.timing.t1()).and_stop(TimerId::T3)
        } else {
            Timers::stop(TimerId::T1).and_start(TimerId::T3, ctx.params.idle_timeout)
        };
        let lesson = ctx.link_opened_as(opened_as);
        let out = WindowEffects { timers, indications, lesson, ..WindowEffects::NONE };
        Negotiated::Over(self.inner, out)
    }

    pub(crate) fn on_i_frame(&mut self, ctx: &LinkContext, frame: IFrame) -> WindowEffects {
        let out = self.inner.on_i_frame(ctx, frame);
        WindowEffects { timers: out.timers.sparing_t1_and_t3(), ..out }
    }

    pub(crate) fn on_s_frame(&mut self, ctx: &LinkContext, frame: SFrame) -> WindowEffects {
        let out = self.inner.on_s_frame(ctx, frame);
        WindowEffects { timers: out.timers.sparing_t1_and_t3(), ..out }
    }
}

pub(crate) enum Negotiated {
    Over(Connected, WindowEffects),
    Asking(Negotiating, WindowEffects),
}

/// What the peer's final response to our enquiry comes to.
pub(crate) enum Answered {
    /// Nothing is left unacknowledged: recovery is over.
    Recovered(Connected, WindowEffects),
    /// Something is, and goes again, or the response named a frame
    /// never sent: recovery goes on.
    Recovering(TimerRecovery, WindowEffects),
}

/// What T1 running out with something unanswered comes to: the same
/// again from state `S`, or, at N2, giving up.
pub enum Retry<S, E = Effects> {
    /// Asked again, and T1 restarted.
    Again(S, E),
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
/// on_ua, on_sabm_after) update `params` to reflect the
/// negotiated mode — this is intentional mutation via `&mut self`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkContext {
    /// Our station identity on this link.
    pub(crate) local_id: station::Id,
    /// The peer's station identity.
    pub(crate) remote_id: station::Id,
    /// Current negotiated parameters.
    pub(crate) params: NegotiatedParams,
    /// What the port gave the link: what it starts over from.
    pub(crate) configured: NegotiatedParams,
    pub(crate) sends_at_most: Option<NonZeroU16>,
    pub(crate) window_asked: Option<crate::seq::Window<127>>,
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
    pub(crate) remembered: Option<Opening>,
    pub(crate) call: Option<CallTries>,
    pub(crate) least_receive_limit: u16,
    pub(crate) negotiated: bool,
    pub(crate) xid_unanswered: bool,
    pub(crate) segment_unnegotiated: bool,
    pub(crate) disconnect: Disconnect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Disconnect {
    NotPending,
    Pending,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CallTries {
    tries: NonZeroU8,
    expired: u8,
}

impl CallTries {
    fn left(self) -> u8 {
        self.tries.get().saturating_sub(self.expired)
    }
}

impl LinkContext {
    pub fn xid_command(&self, order: Order) -> Frame {
        xid_command(self, &self.params, order).0
    }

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
        let timing =
            super::timer::Timing::new(params.ack_timeout, baud_rate, params.max_frame_octets());
        Self {
            local_id,
            remote_id,
            params,
            configured: params,
            sends_at_most: None,
            window_asked: None,
            timing,
            frame_lifetime: None,
            dama: Dama::None,
            version: Version::Auto,
            remembered: None,
            call: None,
            least_receive_limit: super::xid::LEAST_RECEIVE_LIMIT.get(),
            negotiated: false,
            xid_unanswered: false,
            segment_unnegotiated: false,
            disconnect: Disconnect::NotPending,
        }
    }

    #[must_use]
    pub fn with_segment_unnegotiated(mut self, segment_unnegotiated: bool) -> Self {
        self.set_segment_unnegotiated(segment_unnegotiated);
        self
    }

    pub fn set_segment_unnegotiated(&mut self, segment_unnegotiated: bool) {
        self.segment_unnegotiated = segment_unnegotiated;
    }

    pub fn set_disconnect(&mut self, disconnect: Disconnect) {
        self.disconnect = disconnect;
    }

    pub(crate) fn disconnect_pending(&self) -> bool {
        self.disconnect == Disconnect::Pending
    }

    fn retries_restart(&self) -> RetriesRestart {
        if self.disconnect_pending() {
            RetriesRestart::OnProgress
        } else {
            self.params.retries_restart
        }
    }

    pub fn segments(&self) -> bool {
        self.negotiated || self.segment_unnegotiated
    }

    #[must_use]
    pub fn with_call_tries(mut self, tries: Option<NonZeroU8>) -> Self {
        self.call = tries.map(|tries| CallTries { tries, expired: 0 });
        self
    }

    pub(crate) fn call_starts(&mut self) {
        self.call = self.call.map(|call| CallTries { expired: 0, ..call });
    }

    pub(crate) fn call_spent(&mut self) -> bool {
        self.call.as_mut().is_some_and(|call| {
            call.expired = call.expired.saturating_add(1);
            call.expired >= call.tries.get()
        })
    }

    /// A port whose medium may hold a copy of a frame for `lifetime`:
    /// the sender guards its sequence numbers against copies that old.
    #[must_use]
    pub fn with_frame_lifetime(mut self, lifetime: Duration) -> Self {
        self.frame_lifetime = Some(lifetime);
        self
    }

    /// The link starts over at `modulus` from what the port gave it.
    pub(crate) fn start_over(&mut self, modulus: Modulus) {
        self.params = self.configured.at(modulus);
        self.negotiated = false;
        self.retime();
    }

    pub(crate) fn start_over_after(&mut self, xid: Option<NegotiatedParams>, modulus: Modulus) {
        self.start_over(modulus);
        if let Some(agreed) = xid.filter(|agreed| agreed.modulus() == modulus) {
            self.agree(agreed);
        }
    }

    pub(crate) fn settle(&mut self, agreed: NegotiatedParams) {
        self.params = self.params.settled(agreed);
        self.retime();
    }

    fn settle_unanswered(&mut self, modulus: Modulus) {
        self.settle(NegotiatedParams {
            ack_timeout: self.configured.ack_timeout,
            max_retries: self.configured.max_retries,
            ..NegotiatedParams::defaults_at(modulus)
        });
    }

    /// Take what a negotiation `agreed`, keeping what XID has no field
    /// for, and wait as long as it says: T1 is the greater of the two
    /// offered (6.3.2) and N1 sizes the longest frame.
    pub(crate) fn agree(&mut self, agreed: NegotiatedParams) {
        self.settle(agreed);
        self.negotiated = true;
    }

    pub fn ask(&mut self, asked: impl Fn(NegotiatedParams) -> NegotiatedParams) {
        let agreed = self.params;
        let max_info_len = self.configured.max_info_len;
        let configured = asked(self.configured);
        if configured.max_info_len < max_info_len {
            self.sends_at_most = Some(configured.max_info_len);
        }
        self.configured = NegotiatedParams { max_info_len, ..configured };
        self.params = NegotiatedParams {
            max_info_len: agreed.max_info_len,
            compression: agreed.compression,
            ..asked(agreed)
        };
        self.retime();
    }

    /// Time the link by the T1 and N1 its parameters now hold.
    fn retime(&mut self) {
        self.timing = self.timing.retimed(self.params.ack_timeout, self.params.max_frame_octets());
    }

    /// The modulus the link's sequence numbers run under, and so the
    /// width of its I- and S-frames' control fields.  Set by connection
    /// establishment, which is all U-frames, before any I- or S-frame
    /// can arrive.
    pub fn modulus(&self) -> Modulus {
        self.params.modulus()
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

    pub fn round_trip(&self) -> Option<Duration> {
        self.timing.round_trip()
    }

    pub fn params(&self) -> &NegotiatedParams {
        &self.params
    }

    /// The largest I-field the link may send.
    pub fn max_info_len(&self) -> NonZeroU16 {
        let most = self.params.max_info_len.min(self.configured.max_info_len);
        self.sends_at_most.map_or(most, |asked| asked.min(most))
    }

    fn receive_limit(&self) -> u16 {
        self.params.max_info_len.get().max(self.least_receive_limit)
    }

    #[must_use]
    pub fn with_least_receive_limit(mut self, octets: u16) -> Self {
        self.set_least_receive_limit(octets);
        self
    }

    pub fn set_least_receive_limit(&mut self, octets: u16) {
        self.least_receive_limit = octets.max(super::xid::LEAST_RECEIVE_LIMIT.get());
    }

    #[must_use]
    pub fn with_window_asked(mut self, asked: Option<crate::seq::Window<127>>) -> Self {
        self.window_asked = asked;
        self
    }

    pub fn window(&self) -> NonZeroU8 {
        let configured = self.configured.at(self.modulus()).recovery.window_size();
        let most = self.params.recovery.window_size().at_once().min(configured.at_once());
        self.window_asked.map_or(NonZeroU8::MAX, NonZeroU8::from).min(most)
    }

    /// Whether both sides agreed to compress.
    pub fn compression(&self) -> bool {
        self.params.compression == Compression::Agreed
    }

    /// A link on a port that is a DAMA slave: standard AX.25 until a
    /// master speaks on it.
    #[must_use]
    pub fn with_dama_slave(mut self, slave: DamaSlave) -> Self {
        self.dama = Dama::Slave(slave);
        self
    }

    /// Whether the link answers to a DAMA master.
    pub fn dama(&self) -> Dama {
        self.dama
    }

    pub(crate) fn masters_silence(&self, slave: DamaSlave) -> Duration {
        let longest = slave.master_silence;
        self.params.idle_timeout.map_or(longest, |t3| t3.min(longest))
    }

    /// This context, for a link speaking `version`.
    #[must_use]
    pub fn with_version(mut self, version: Version) -> Self {
        self.version = version;
        self
    }

    #[must_use]
    pub fn with_remembered(mut self, remembered: Option<Opening>) -> Self {
        self.remembered = remembered;
        self
    }

    fn link_opened_as(&self, opening: Opening) -> Option<Lesson> {
        match (self.version, self.remembered) {
            (Version::Auto, None) => Some(Lesson::Negotiated(opening)),
            (Version::Auto, Some(remembered)) if remembered != opening => {
                Some(Lesson::Corrected(opening))
            }
            _ => None,
        }
    }

    fn called_as(&self, opening: Opening) -> Option<Lesson> {
        (self.version == Version::Auto).then_some(Lesson::Called(opening))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DamaSlave {
    pub master_silence: Duration,
}

/// Whether a link answers to a DAMA master, which says when it may
/// transmit.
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
    Slave(DamaSlave),
    /// A master speaks on this link: it sends only when polled, and
    /// `unanswered` counts the polls since one acknowledged everything
    /// the link had sent.
    UnderMaster {
        slave: DamaSlave,
        /// Polls since one acknowledged everything the link had sent.
        unanswered: u8,
    },
}

/// What version of AX.25 a peer is taken to speak, and so how a call
/// to it opens.
///
/// The operator names this per station where they know the answer, and
/// each variant has a real station behind it.  Negotiating costs an
/// exchange and asking the wrong station costs a capability, so the
/// setting is worth having.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, strum::EnumString)]
pub enum Version {
    /// Unknown: negotiate first, and let the answer decide (default).
    #[default]
    #[strum(serialize = "auto")]
    Auto,
    /// v2.0 only: SABM at modulo 8, and no XID.  For a TNC that
    /// ignores a SABME or chokes on one.
    #[strum(serialize = "v20")]
    V20,
    /// A station that takes a SABME but answers no XID: open with
    /// SABME and ask nothing.  Linux `net/ax25` is the case -- it sets
    /// modulo 128 on any SABME it receives (`ax25_in.c`) and has no
    /// XID code at all, so it answers an XID command with DM.  Asking
    /// it to negotiate would cost the modulus it would have given.
    #[strum(serialize = "v20+")]
    V20Plus,
    #[strum(serialize = "v22-")]
    V22Minus,
    /// A station known to negotiate: XID first, then SABME.
    #[strum(serialize = "v22")]
    V22,
}

impl Version {
    /// Whether a link under this version speaks v2.2, and so may take
    /// a SABME.  The one rule for the state machine and for the switch
    /// that decides whether to offer a call at all.
    pub fn speaks_v22(self) -> bool {
        !matches!(self, Self::V20)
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

/// What a peer's XID leaves the session to be told: a receive limit
/// it named that is not believed.
fn doubted(peer: &super::xid::XidParams) -> Vec<Indication> {
    peer.ignored_receive_limit()
        .map(|octets| Indication::ReceiveLimitIgnored { octets })
        .into_iter()
        .collect()
}

fn command_u(ctx: &LinkContext, kind: Unnumbered) -> Frame {
    Frame::command_u(ctx.remote_id, ctx.local_id, kind, Poll::Poll)
}

/// Build a response U-frame with F copied from incoming frame's P bit.
fn response_u_echoing(ctx: &LinkContext, kind: Unnumbered, frame: &Frame) -> Frame {
    Frame::response_u(ctx.remote_id, ctx.local_id, kind, Final::from_bit(frame.poll_final()))
}

/// Error D: a UA without F, where a command we sent with P set is out
/// and a UA answering it would have F set.  Reported and nothing else.
pub(crate) fn unasked_ua() -> Effects {
    Effects { indications: vec![Indication::Error { code: ErrorCode::D }], ..Effects::EMPTY }
}

/// DM in answer to `frame`, F copying P: there is no link here for it
/// to act on.
pub(crate) fn answer_dm(ctx: &LinkContext, frame: &Frame) -> Effects {
    Effects { transmit: vec![response_u_echoing(ctx, Unnumbered::Dm, frame)], ..Effects::EMPTY }
}

pub(crate) fn answer_test(ctx: &LinkContext, frame: &Frame) -> Effects {
    if frame.command_response() != CommandResponse::Command {
        return Effects::EMPTY;
    }
    let response = response_u_echoing(ctx, Unnumbered::Test, frame);
    Effects { transmit: vec![response.with_info(frame.info().clone())], ..Effects::EMPTY }
}

// ---------------------------------------------------------------------------
// Disconnected transitions (spec Appendix C4, state 0)
// ---------------------------------------------------------------------------

impl Disconnected {
    /// Upper layer requests connection.  Respects `version`:
    /// - `Auto` and `V22`: send XID P=1, and let the answer decide.
    ///   `Auto` opens as what is remembered of the station says.
    /// - `V20`: send SABM P=1, asking nothing.
    /// - `V20Plus` and `V22Minus`: send SABME P=1, asking nothing.
    pub(crate) fn on_connect_request(self, ctx: &mut LinkContext) -> ConnectRequestResult {
        ctx.call_starts();
        ctx.start_over(ctx.configured.modulus());
        ctx.xid_unanswered = false;
        match (ctx.version, ctx.remembered) {
            (Version::Auto, Some(Opening::V20)) => no_negotiation(ctx),
            (Version::Auto, Some(Opening::V20Plus | Opening::V22Minus)) => ask_tentatively(ctx),
            // Negotiate before the connection is made, which is what
            // the 2017 revision of 6.3.2 has a station do.  What comes
            // back decides which request follows.
            (Version::Auto, None | Some(Opening::V22)) | (Version::V22, _) => {
                ConnectRequestResult::Xid(XidSent::new(Order::Figure), ask_xid(ctx, Order::Figure))
            }
            // The operator has already said what this station speaks,
            // so there is nothing to ask it.
            (Version::V20, _) => {
                ctx.start_over(Modulus::Mod8);
                ConnectRequestResult::Sabm(SabmSent::new(), ask(ctx, Unnumbered::Sabm))
            }
            (Version::V20Plus | Version::V22Minus, _) => {
                ctx.start_over(Modulus::Mod128);
                ConnectRequestResult::Sabme(SabmeSent::new(), ask(ctx, Unnumbered::Sabme))
            }
        }
    }

    /// Peer sends SABM — accept v2.0 connection.
    pub(crate) fn on_sabm(
        self,
        ctx: &mut LinkContext,
        frame: &Frame,
    ) -> (Connected, WindowEffects) {
        accepted(ctx, frame, Modulus::Mod8)
    }

    /// Peer sends SABME — accept v2.2 connection.
    pub(crate) fn on_sabme(
        self,
        ctx: &mut LinkContext,
        frame: &Frame,
    ) -> (Connected, WindowEffects) {
        let (connected, out) = accepted(ctx, frame, Modulus::Mod128);
        (connected, WindowEffects { lesson: ctx.called_as(Opening::V22Minus), ..out })
    }

    /// Peer sends SABME but this link does not do v2.2 — respond DM.
    ///
    /// DM is how a station says it cannot take the connection as
    /// offered, and the caller's [`Asking::on_dm`] takes it as the
    /// call refused, or, for the tentative SABME, the version.
    /// Accepting a SABME and then failing to speak mod-128 would be
    /// worse than refusing it: the peer would believe it had a v2.2
    /// link.
    pub(crate) fn refuse_connection(
        self,
        ctx: &LinkContext,
        frame: &Frame,
    ) -> (Disconnected, Effects) {
        let dm = response_u_echoing(ctx, Unnumbered::Dm, frame);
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
        (Disconnected, answer_dm(ctx, frame))
    }

    /// An XID command with no link: the peer is asking what this
    /// station will do before it opens one, which is what AX.25 2.2
    /// has XID for and how LinBPQ opens a link to a node it has heard.
    /// Section 6.3.2: the answer is what both accept, the lesser of the
    /// two offers, and both set up from it; the context takes it for
    /// the SABM(E) that follows.  One that cannot be read is answered
    /// with what this station can do and the reject mode a link that
    /// settled none runs, and settles nothing.
    pub(crate) fn on_xid_command(
        self,
        ctx: &mut LinkContext,
        frame: &Frame,
    ) -> (XidAnswered, Effects) {
        ctx.start_over(ctx.configured.modulus());
        let ours = super::xid::XidParams::capabilities(&ctx.params, ctx.version.speaks_v22());
        let peer = super::xid::XidParams::parse(frame.info()).ok();
        let said = match &peer {
            Some(peer) => {
                ctx.agree(ours.negotiate(peer));
                super::xid::XidParams::from_params(&ctx.params)
            }
            // Nothing was offered, so no compression is accepted.
            None => super::xid::XidParams::unsettled(&ctx.params, ctx.version.speaks_v22()),
        };
        let answer = response_u_echoing(ctx, Unnumbered::Xid, frame)
            .with_info(Bytes::from(said.encode_answer()));
        (
            XidAnswered,
            Effects {
                transmit: vec![answer],
                indications: peer.as_ref().map_or_else(Vec::new, doubted),
                lesson: ctx.called_as(Opening::V22),
                ..Effects::EMPTY
            },
        )
    }

    /// A UA with no link: nothing of ours is out for it to answer,
    /// which is errors C and D (C4.1), reported and nothing else.
    pub(crate) fn on_ua(self) -> (Disconnected, Effects) {
        let effects = Effects {
            indications: vec![
                Indication::Error { code: ErrorCode::C },
                Indication::Error { code: ErrorCode::D },
            ],
            ..Effects::EMPTY
        };
        (Disconnected, effects)
    }
}

/// What a connect request, or an FRMR on a link that was up, put on the air.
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
    /// The tentative SABME sent after a DM to our XID, or no answer to
    /// it, or to a station remembered as taking one: modulo 128 if the
    /// peer takes it, and a SABM if it does not.
    SabmeTried(SabmeTried, Effects),
    /// The tentative SABME refused, waiting out T1 for a UA that
    /// would still make the link at modulo 128.
    SabmeRefused(SabmeRefused, Effects),
    /// DISC sent after an FRMR on a link whose peer had acknowledged
    /// nothing of ours: the link is asked for again once the peer lets
    /// it go.
    Released(AwaitingRelease, Effects),
    /// Nothing sent: the call is refused, by the peer or by a station
    /// told to negotiate that would not.
    Refused(Disconnected, Effects),
}

impl ConnectRequestResult {
    fn effects_mut(&mut self) -> &mut Effects {
        match self {
            Self::Xid(_, effects)
            | Self::Sabm(_, effects)
            | Self::Sabme(_, effects)
            | Self::SabmeTried(_, effects)
            | Self::SabmeRefused(_, effects)
            | Self::Released(_, effects)
            | Self::Refused(_, effects) => effects,
        }
    }
}

/// Accept an incoming connection (shared by on_sabm and on_sabme).
fn accept_connection(
    ctx: &mut LinkContext,
    frame: &Frame,
    modulus: Modulus,
) -> (Connected, WindowEffects) {
    let (mut connected, timers) = connection(ctx, modulus);
    connected.windows.tx.push(response_u_echoing(ctx, Unnumbered::Ua, frame));
    let effects = WindowEffects {
        timers,
        indications: vec![Indication::Connect { remote: ctx.remote_id }],
        ..WindowEffects::NONE
    };
    (connected, effects)
}

/// A link that answered a SABM(E) at `modulus`, or that will answer
/// one that crossed its own, remembering it for a frame lifetime so
/// that a copy of it is not a reset.
fn connection(ctx: &mut LinkContext, modulus: Modulus) -> (Connected, Timers) {
    ctx.params = ctx.params.at(modulus);
    let mut connected = Connected::initial(ctx.params.recovery);
    connected.windows.tx.hold_at_most(ctx.window());
    connected.windows.guard_lifetime(ctx);
    // T3 watches the idle link from the start, as C4.2's UA has it.
    let idle = Timers::start(TimerId::T3, ctx.params.idle_timeout);
    let timers = connected.windows.answered(modulus, idle);
    (connected, timers)
}

// ---------------------------------------------------------------------------
// SabmSent and SabmeSent transitions (spec Appendix C4, states 1 and 5)
// ---------------------------------------------------------------------------

/// The link is up at `modulus`.  Nothing is negotiated here: whatever
/// was settled before the request went out stands, which is
/// what section 6.3.2 has a station do.
fn came_up(ctx: &mut LinkContext, modulus: Modulus) -> (Connected, WindowEffects) {
    let (connected, timers) = connection(ctx, modulus);
    let effects = WindowEffects {
        timers: Timers::stop(TimerId::T1).then(timers),
        indications: vec![Indication::ConnectConfirm],
        ..WindowEffects::NONE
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
/// [ax25_collision.tla](/docs/packetd/formal/ax25_collision.tla).
fn collided_differently(ctx: &LinkContext, frame: &Frame) -> (Disconnected, Effects) {
    let effects = Effects {
        transmit: vec![response_u_echoing(ctx, Unnumbered::Dm, frame)],
        timers: Timers::stop(TimerId::T1),
        indications: vec![Indication::Disconnect { remote: ctx.remote_id }],
        ..Effects::EMPTY
    };
    (Disconnected, effects)
}

/// Both ends called at once and asked each other for the same thing.
///
/// Section 6.3.6.2: "both TNCs send a UA response at the earliest
/// opportunity, and both devices enter the indicated state."  So the
/// request we answer is the link and our own is abandoned rather than
/// retransmitted, which also brings the pair up after a lost SABM(E)
/// without waiting out a T1.
fn collided_alike(
    ctx: &mut LinkContext,
    frame: &Frame,
    modulus: Modulus,
) -> (Connected, WindowEffects) {
    let (mut connected, effects) = came_up(ctx, modulus);
    connected.windows.tx.push(response_u_echoing(ctx, Unnumbered::Ua, frame));
    (connected, effects)
}

/// The SABM(E) that makes a link at `modulus`.
fn mode_setting_command(modulus: Modulus) -> Unnumbered {
    match modulus {
        Modulus::Mod8 => Unnumbered::Sabm,
        Modulus::Mod128 => Unnumbered::Sabme,
    }
}

fn modulus_asked_by(frame: &Frame) -> Modulus {
    match frame.control() {
        ControlField::U { kind: UnnumberedKind::Sabme, .. } => Modulus::Mod128,
        _ => Modulus::Mod8,
    }
}

/// A connection accepted at `modulus` from the peer's SABM(E), which
/// the link remembers for a frame lifetime.
fn accepted(ctx: &mut LinkContext, frame: &Frame, modulus: Modulus) -> (Connected, WindowEffects) {
    ctx.start_over(modulus);
    accept_connection(ctx, frame, modulus)
}

/// What an unnumbered frame costs on the air beside its information:
/// two addresses, the control octet and the frame check sequence.
const U_FRAME_OCTETS: u32 = 7 + 7 + 1 + 2;

/// Send `kind` as a command with P=1, and start T1 on it.
fn ask(ctx: &LinkContext, kind: Unnumbered) -> Effects {
    Effects {
        transmit: vec![command_u(ctx, kind)],
        timers: Timers::start(TimerId::T1, ctx.timing.t1()),
        ..Effects::EMPTY
    }
}

/// Ask for a link again at `modulus` after the peer's FRMR on it: SABM
/// or SABME, T1 started along with `timers`, and the session told
/// `indications`.  The link it brings up is given up on, not asked for
/// again, if the peer FRMRs it before taking anything of ours.
fn asked_again(
    ctx: &mut LinkContext,
    modulus: Modulus,
    timers: Timers,
    indications: Vec<Indication>,
) -> ConnectRequestResult {
    ctx.start_over(modulus);
    let effects = Effects {
        transmit: vec![command_u(ctx, mode_setting_command(modulus))],
        timers: timers.and_start(TimerId::T1, ctx.timing.t1()),
        indications,
        ..Effects::EMPTY
    };
    match modulus {
        Modulus::Mod8 => {
            ConnectRequestResult::Sabm(SabmSent { asked_again: true, ..SabmSent::new() }, effects)
        }
        Modulus::Mod128 => ConnectRequestResult::Sabme(
            SabmeSent { asked_again: true, ..SabmeSent::new() },
            effects,
        ),
    }
}

/// The XID command that opens a negotiated call: what this station can
/// do, rather than what any link is running.
fn ask_xid(ctx: &LinkContext, order: Order) -> Effects {
    let (frame, wait) = xid_command(ctx, &ctx.params, order);
    Effects { transmit: vec![frame], timers: Timers::start(TimerId::T1, wait), ..Effects::EMPTY }
}

fn xid_command(ctx: &LinkContext, offer: &NegotiatedParams, order: Order) -> (Frame, Duration) {
    let frame = command_u(ctx, Unnumbered::Xid).with_info(Bytes::from(
        super::xid::XidParams::command(offer, ctx.version.speaks_v22(), order),
    ));
    // Timed by its own size rather than by a longest frame's: the
    // answer is an XID too, and what the link allows a peer for
    // answering is its response delay.
    let octets = U_FRAME_OCTETS + u32::try_from(frame.info().len()).unwrap_or(u32::MAX);
    let wait = ctx.timing.t1_for(octets, ctx.params.resp_delay);
    (frame, wait)
}

/// What an unanswered, refused or unreadable negotiation leaves: the
/// v2.0 defaults of section 6.3.2, and the connection made with SABM.
/// Under `v22` the operator said the station negotiates, so one that
/// refuses has refused the call; silence there is
/// `XidSent::on_t1_expired`'s to fail.
fn no_negotiation(ctx: &mut LinkContext) -> ConnectRequestResult {
    if ctx.version == Version::V22 {
        let effects = Effects {
            timers: Timers::stop(TimerId::T1),
            indications: vec![Indication::Disconnect { remote: ctx.remote_id }],
            ..Effects::EMPTY
        };
        return ConnectRequestResult::Refused(Disconnected, effects);
    }
    ctx.settle_unanswered(Modulus::Mod8);
    ConnectRequestResult::Sabm(SabmSent::new(), ask(ctx, Unnumbered::Sabm))
}

fn ask_tentatively(ctx: &mut LinkContext) -> ConnectRequestResult {
    ctx.settle_unanswered(Modulus::Mod128);
    ConnectRequestResult::SabmeTried(SabmeTried::new(), ask(ctx, Unnumbered::Sabme))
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
        let Ok(peer) = super::xid::XidParams::parse(frame.info()) else {
            // An answer we cannot read settles nothing, and 6.3.2's
            // default set is what a station uses when it does not.
            return no_negotiation(ctx);
        };
        ctx.agree(ours.negotiate(&peer));
        let modulus = ctx.params.modulus();
        let effects =
            Effects { indications: doubted(&peer), ..ask(ctx, mode_setting_command(modulus)) };
        match modulus {
            Modulus::Mod128 => ConnectRequestResult::Sabme(SabmeSent::new(), effects),
            Modulus::Mod8 => ConnectRequestResult::Sabm(SabmSent::new(), effects),
        }
    }

    /// FRMR to our XID.  To one in the figure's order it may be LinBPQ,
    /// which reads the field the other way round and refuses what it
    /// then cannot find (L2Code.c, ProcessXIDCommand), so it is asked
    /// once more its way.  To that one, the station is older than v2.2
    /// (4.3.3.2): 6.3.2's default set stands and the connection is made
    /// with SABM.
    pub(crate) fn on_frmr(self, ctx: &mut LinkContext, _frame: &Frame) -> ConnectRequestResult {
        match self.order {
            Order::Figure => ConnectRequestResult::Xid(
                XidSent { retry_count: 0, order: Order::Reversed, ..self },
                ask_xid(ctx, Order::Reversed),
            ),
            Order::Reversed => no_negotiation(ctx),
        }
    }

    /// DM to our XID: a station with no link, answering a command it
    /// has no state for, which says nothing of its version.  It is
    /// asked with a tentative SABME ([`Tentative`]), and under `v22`,
    /// where the operator said it negotiates, the call fails.
    pub(crate) fn on_dm(self, ctx: &mut LinkContext, _frame: &Frame) -> ConnectRequestResult {
        if ctx.version == Version::V22 {
            return no_negotiation(ctx);
        }
        ask_tentatively(ctx)
    }

    /// The peer's DISC: it has no link with us to release, and is told
    /// so with DM, F copying P, as the disconnected state tells it.
    pub(crate) fn on_disc(&self, ctx: &LinkContext, frame: &Frame) -> Effects {
        answer_dm(ctx, frame)
    }

    /// The session hangs up with only the XID out.  Nothing has been
    /// asked that could make a link, so the call ends here: T1 stops
    /// and the hang-up is confirmed.
    pub(crate) fn on_disconnect_request(self) -> (Disconnected, Effects) {
        let effects = Effects {
            timers: Timers::stop(TimerId::T1),
            indications: vec![Indication::DisconnectConfirm],
            ..Effects::EMPTY
        };
        (Disconnected, effects)
    }

    /// The peer's own XID command, both having asked at once.  The
    /// answer is the lesser of the two offers, as 6.3.2 has a responder
    /// give; ours is still out.
    pub(crate) fn on_xid_command(self, ctx: &LinkContext, frame: &Frame) -> (Self, Effects) {
        let ours = super::xid::XidParams::capabilities(&ctx.params, ctx.version.speaks_v22());
        let peer = super::xid::XidParams::parse(frame.info()).ok();
        let answered = peer.as_ref().map(|peer| ours.negotiate(peer));
        let said = match &answered {
            Some(agreed) => super::xid::XidParams::from_params(agreed),
            None => super::xid::XidParams::unsettled(&ctx.params, ctx.version.speaks_v22()),
        };
        let answer = response_u_echoing(ctx, Unnumbered::Xid, frame)
            .with_info(Bytes::from(said.encode_answer()));
        let effects = Effects {
            transmit: vec![answer],
            indications: peer.as_ref().map_or_else(Vec::new, doubted),
            lesson: ctx.called_as(Opening::V22),
            ..Effects::EMPTY
        };
        (Self { answered, ..self }, effects)
    }

    /// The peer opened a link while we were still asking.  Nothing of
    /// ours is out to collide with it, so it is taken as it stands and
    /// at the modulus it asks for.
    pub(crate) fn on_peer_sabm(
        self,
        ctx: &mut LinkContext,
        frame: &Frame,
    ) -> (Connected, WindowEffects) {
        ctx.start_over_after(self.answered, Modulus::Mod8);
        collided_alike(ctx, frame, Modulus::Mod8)
    }

    /// The peer opened a v2.2 link while we were still asking.
    pub(crate) fn on_peer_sabme(
        self,
        ctx: &mut LinkContext,
        frame: &Frame,
    ) -> (Connected, WindowEffects) {
        let lesson = match self.answered {
            Some(_) => None,
            None => ctx.called_as(Opening::V22Minus),
        };
        ctx.start_over_after(self.answered, Modulus::Mod128);
        let (connected, out) = collided_alike(ctx, frame, Modulus::Mod128);
        (connected, WindowEffects { lesson, ..out })
    }

    /// T1 expired — ask again, or go on without an answer.
    ///
    /// A station that answers nothing is not a station that refuses:
    /// under `auto` it is asked with a tentative SABME, as after a DM
    /// ([`Tentative`]), and under `v22` the operator said
    /// it negotiates, so failing to is a failure to connect.
    pub(crate) fn on_t1_expired(self, ctx: &mut LinkContext) -> XidSentT1Result {
        if ctx.call_spent() {
            let (next, effects) = gave_up();
            return XidSentT1Result::GiveUp(next, effects);
        }
        self.ask_again_or_settle(ctx)
    }

    fn ask_again_or_settle(self, ctx: &mut LinkContext) -> XidSentT1Result {
        if self.retry_count < ctx.params.xid_max_retries {
            let next = XidSent { retry_count: self.retry_count + 1, ..self };
            return XidSentT1Result::Retry(next, ask_xid(ctx, self.order));
        }
        if ctx.version == Version::V22 {
            let (next, effects) = gave_up();
            XidSentT1Result::GiveUp(next, effects)
        } else {
            ctx.xid_unanswered = true;
            XidSentT1Result::Asked(ask_tentatively(ctx))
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
        Effects { indications: vec![Indication::Error { code: ErrorCode::G }], ..Effects::EMPTY },
    )
}

pub(crate) enum Up {
    Connected(Connected),
    TimerRecovery(TimerRecovery),
    Negotiating(Negotiating),
}

/// What an asking link makes of a UA, or of the peer's request for
/// the same thing.
pub(crate) enum Reply<M: Asked> {
    /// The link is up.
    Up(Up, WindowEffects),
    /// The same request is still out.
    Asking(Asking<M>, Effects),
    /// The session hung up while this was asked, and the link the UA
    /// brought up is released: our DISC is out.
    Released(AwaitingRelease, Effects),
}

impl<M: Asked> Asking<M> {
    /// The peer's same command while ours is out: both come up at the
    /// modulus it asks for, the UA answering its frame.  Where the
    /// session has hung up the UA is all it gets and ours stays out, as
    /// C4.2 has it, there being no link wanted.
    pub(crate) fn on_peer_same(self, ctx: &mut LinkContext, frame: &Frame) -> Reply<M> {
        if self.disconnect_requested {
            let out = Effects {
                transmit: vec![response_u_echoing(ctx, Unnumbered::Ua, frame)],
                ..Effects::EMPTY
            };
            return Reply::Asking(self, out);
        }
        let made = collided_alike(ctx, frame, M::MODULUS);
        self.up(ctx, made)
    }

    fn up(&self, ctx: &LinkContext, (up, out): (Connected, WindowEffects)) -> Reply<M> {
        let up = self.bound(up);
        if self.negotiates(ctx) {
            let (negotiating, asked) = Negotiating::begin(ctx, up);
            let out = WindowEffects { timers: out.timers.then(asked), ..out };
            Reply::Up(Up::Negotiating(negotiating), out)
        } else {
            Reply::Up(Up::Connected(up), WindowEffects { lesson: self.lesson(ctx), ..out })
        }
    }

    fn lesson(&self, ctx: &LinkContext) -> Option<Lesson> {
        if self.asked_again {
            return None;
        }
        if ctx.negotiated {
            return ctx.link_opened_as(Opening::V22);
        }
        match M::MODULUS {
            Modulus::Mod8 => ctx.link_opened_as(Opening::V20),
            Modulus::Mod128 => None,
        }
    }

    fn negotiates(&self, ctx: &LinkContext) -> bool {
        let takes_an_xid_on_the_link = match (ctx.version, ctx.remembered) {
            (Version::Auto, None | Some(Opening::V20 | Opening::V22Minus | Opening::V22)) => true,
            (Version::Auto, Some(Opening::V20Plus)) => false,
            (Version::V22Minus, _) => true,
            (Version::V20 | Version::V20Plus | Version::V22, _) => false,
        };
        M::MODULUS == Modulus::Mod128
            && takes_an_xid_on_the_link
            && !ctx.negotiated
            && !self.asked_again
            && !matches!(ctx.dama, Dama::UnderMaster { .. })
    }

    /// The link this request brought up, by the peer's UA or its own
    /// request crossing ours.  One asked for again is
    /// given up, not asked for again, if the peer FRMRs it before
    /// taking anything of ours.
    fn bound(&self, mut up: Connected) -> Connected {
        if self.asked_again {
            up.taken = Taken::NothingSinceAskedAgain;
        }
        up
    }

    /// The peer's other command while ours is out: different commands.
    pub(crate) fn on_peer_other(self, ctx: &LinkContext, frame: &Frame) -> (Disconnected, Effects) {
        collided_differently(ctx, frame)
    }

    /// UA received -- the link is up at the modulus asked for, 4.3.3.2
    /// making the UA to a SABME acceptance of it.  Where the session
    /// hung up meanwhile, the request it left is taken up now and the
    /// link is released at once.  A UA without F answers no request of
    /// ours: error D, and ours stays out (C4.2, C4.6b).
    pub(crate) fn on_ua(self, ctx: &mut LinkContext, frame: &Frame) -> Reply<M> {
        if !frame.poll_final() {
            return Reply::Asking(self, unasked_ua());
        }
        if self.disconnect_requested {
            return Reply::Released(AwaitingRelease::new(), ask(ctx, Unnumbered::Disc));
        }
        let made = came_up(ctx, M::MODULUS);
        self.up(ctx, made)
    }

    /// The session hangs up while this is asked.  C4.2 requeues the
    /// request: the call goes on, and what answers it decides what the
    /// request comes to.  Sending DISC now would leave a UA to the
    /// SABM(E), if one follows, to be taken for the UA to the DISC.
    pub(crate) fn on_disconnect_request(self) -> Self {
        Self { disconnect_requested: true, ..self }
    }

    /// The peer's DISC: it has no link with us to release, and is told
    /// so with DM, F copying P (C4.2, C4.6b).  Ours stays out.
    pub(crate) fn on_disc(&self, ctx: &LinkContext, frame: &Frame) -> Effects {
        answer_dm(ctx, frame)
    }

    /// DM received -- the peer refuses what was asked.
    ///
    /// For a request whose [`Refusal`] is `Call` there is nothing to
    /// fall back to.  A SABM is the least a station can be asked for.
    /// A SABME went out because the XID response said this station
    /// takes one, in which case a DM to it is the station refusing the
    /// call rather than the version, or because the operator said so
    /// with `v20+` and was wrong; asking again with SABM would put a
    /// second modulus into a session that has already settled one,
    /// which is what the fallback used to do
    /// ([ax25_collision.tla](/docs/packetd/formal/ax25_collision.tla)).  The
    /// tentative SABME settled nothing, and a DM to it is the version
    /// refused: the link waits out T1 as [`Refused`] and then asks with
    /// SABM, unless the session has hung up meanwhile.
    pub(crate) fn on_dm(self, ctx: &LinkContext, _frame: &Frame) -> ConnectRequestResult {
        match M::REFUSAL {
            Refusal::Version | Refusal::Waiting if !self.disconnect_requested => {
                ConnectRequestResult::SabmeRefused(self.refused(), Effects::EMPTY)
            }
            _ => {
                let effects = Effects {
                    timers: Timers::stop(TimerId::T1),
                    indications: vec![Indication::Disconnect { remote: ctx.remote_id }],
                    ..Effects::EMPTY
                };
                ConnectRequestResult::Refused(Disconnected, effects)
            }
        }
    }

    /// FRMR received -- an older implementation's way of refusing what
    /// it cannot read, and the same answer as a DM.
    pub(crate) fn on_frmr(self, ctx: &LinkContext, frame: &Frame) -> ConnectRequestResult {
        self.on_dm(ctx, frame)
    }

    /// The same request, marked refused.
    fn refused(self) -> SabmeRefused {
        Asking {
            requests: self.requests,
            asked: PhantomData,
            disconnect_requested: self.disconnect_requested,
            asked_again: self.asked_again,
        }
    }

    /// T1 expired with the tentative SABME refused, or unanswered N2
    /// times: the call goes on
    /// with SABM and 6.3.2's default set, unless the session has hung
    /// up meanwhile, which ends the call with its hang-up confirmed.
    pub(crate) fn on_refusal_waited(self, ctx: &mut LinkContext) -> ConnectRequestResult {
        if self.disconnect_requested {
            let effects = Effects {
                timers: Timers::stop(TimerId::T1),
                indications: vec![Indication::DisconnectConfirm],
                ..Effects::EMPTY
            };
            return ConnectRequestResult::Refused(Disconnected, effects);
        }
        no_negotiation(ctx)
    }

    /// T1 expired -- ask again, or give up at N2.
    pub(crate) fn on_t1_expired(self, ctx: &mut LinkContext) -> Retry<Self> {
        if self.out_of_tries(ctx) {
            let (next, effects) = gave_up();
            return Retry::GiveUp(next, effects);
        }
        Retry::Again(self.requested_again(), ask(ctx, M::KIND))
    }

    pub(crate) fn attempt(&self, ctx: &LinkContext) -> Attempt {
        let by_n2 = u16::from(ctx.params.max_retries);
        let by_call = ctx
            .call
            .filter(|_| !self.asked_again)
            .map(|call| u16::from(self.unanswered()) + u16::from(call.left()));
        Attempt {
            number: u16::from(self.requests.get()),
            of: by_call.map_or(by_n2, |by_call| by_call.min(by_n2)),
        }
    }

    pub(crate) fn unanswered(&self) -> u8 {
        self.requests.get() - 1
    }

    fn requested_again(self) -> Self {
        Self { requests: self.requests.saturating_add(1), ..self }
    }

    fn sent_n2(&self, ctx: &LinkContext) -> bool {
        self.requests.get() >= ctx.params.max_retries
    }

    fn out_of_tries(&self, ctx: &mut LinkContext) -> bool {
        self.sent_n2(ctx) || (!self.asked_again && ctx.call_spent())
    }
}

impl SabmeTried {
    pub(crate) fn on_silence(self, ctx: &mut LinkContext) -> ConnectRequestResult {
        if ctx.call_spent() {
            let (next, effects) = gave_up();
            return ConnectRequestResult::Refused(next, effects);
        }
        if self.sent_n2(ctx) {
            return self.on_refusal_waited(ctx);
        }
        ConnectRequestResult::SabmeTried(self.requested_again(), ask(ctx, Unnumbered::Sabme))
    }
}

/// What the answer to our DISC leaves.
pub(crate) enum Released {
    /// The link is down, the release confirmed.
    Down(Disconnected, Effects),
    /// The link released after an FRMR, asked for again.
    Recalled(ConnectRequestResult),
}

// ---------------------------------------------------------------------------
// AwaitingRelease transitions (spec Appendix C4, state 2)
// ---------------------------------------------------------------------------

impl AwaitingRelease {
    /// UA or DM with F: the peer has let the link go.  A link released
    /// after an FRMR is asked for again now, both ends starting from
    /// zero; any other release is confirmed.
    pub(crate) fn released(self, ctx: &mut LinkContext) -> Released {
        if let Some(modulus) = self.recall {
            Released::Recalled(asked_again(ctx, modulus, Timers::NONE, Vec::new()))
        } else {
            let (next, effects) = self.release_confirmed();
            Released::Down(next, effects)
        }
    }

    /// The session hangs up while the link is released to be asked for
    /// again: it is not asked for again, and the answer to the DISC
    /// confirms the release.
    pub(crate) fn on_disconnect_request(self) -> Self {
        Self { recall: None, ..self }
    }

    /// DISC received — the peer hung up as we did, and our DISCs
    /// crossed.  Answer it UA and go on waiting for the answer to ours.
    pub(crate) fn on_disc(self, ctx: &LinkContext, frame: &Frame) -> (Self, Effects) {
        let effects = Effects {
            transmit: vec![response_u_echoing(ctx, Unnumbered::Ua, frame)],
            ..Effects::EMPTY
        };
        (self, effects)
    }

    fn release_confirmed(self) -> (Disconnected, Effects) {
        let effects = Effects {
            timers: Timers::stop(TimerId::T1),
            indications: vec![Indication::DisconnectConfirm],
            ..Effects::EMPTY
        };
        (Disconnected, effects)
    }

    /// The peer's SABM(E), or an I, RR, RNR or REJ command that polls,
    /// while our DISC is out (C4.3): answered DM, F copying P.  The link
    /// waits on for the answer to its own DISC.
    pub(crate) fn answer(&self, ctx: &LinkContext, frame: &Frame) -> Effects {
        let answered = match frame.control() {
            ControlField::U { kind: UnnumberedKind::Sabm | UnnumberedKind::Sabme, .. } => true,
            ControlField::I { .. }
            | ControlField::S {
                kind: SupervisoryKind::Rr | SupervisoryKind::Rnr | SupervisoryKind::Rej,
                ..
            } => frame.is_poll(),
            _ => false,
        };
        if !answered {
            return Effects::EMPTY;
        }
        Effects { transmit: vec![response_u_echoing(ctx, Unnumbered::Dm, frame)], ..Effects::EMPTY }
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
        let disc = command_u(ctx, Unnumbered::Disc);
        let effects = Effects {
            transmit: vec![disc],
            timers: Timers::start(TimerId::T1, ctx.timing.t1()),
            ..Effects::EMPTY
        };
        let next = AwaitingRelease { retry_count: self.retry_count + 1, ..self };
        Retry::Again(next, effects)
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests;

//! Runtime dispatch envelope for the AX.25 data-link state machine.
//!
//! The protocol crate's state types use the typestate pattern — each state is
//! a distinct Rust type with compile-time safe transitions.  This module wraps
//! them in a `Link` enum for runtime dispatch by the port thread.
//!
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md)

use std::num::NonZeroU8;

use super::state::{
    Answered, Asked, Asking, AwaitingRelease, Busy, ConnectRequestResult, Connected, Dama,
    Disconnected, Effects, ErrorCode, IFrame, Indication, LinkContext, Negotiated,
    NegotiatedParams, Negotiating, Released, Reply, Retry, RoundTrip, SFrame, SabmSent,
    SabmeRefused, SabmeSent, SabmeTried, Settling, TimerId, TimerRecovery, Timers, Up,
    WindowEffects, Windows, XidAnswered, XidSent, XidSentT1Result, answer_dm, answer_test,
    unasked_ua,
};
use crate::timers::{Attempt, TimerChange};
use bytes::Bytes;
use urf::ax25::codec::{Body, CommandResponse, Frame, Unnumbered};
use urf_protocol::ax25::{ControlField, SupervisoryKind, UnnumberedKind};
use urf_protocol::seq::SequenceNumbers;

/// The link a DAMA master stopped polling or answering: it is gone,
/// as one whose peer fell silent or stayed busy through N2 tries is,
/// and `code` says which.
fn gone(code: ErrorCode) -> (Link, Effects) {
    let effects = Effects { indications: vec![Indication::Error { code }], ..Effects::EMPTY };
    (Link::Disconnected(Disconnected), effects)
}

fn without_a_route() -> (Link, Effects) {
    let effects = Effects {
        indications: vec![Indication::NoRoute],
        timers: Timers::stop(TimerId::T1),
        ..Effects::EMPTY
    };
    (Link::Disconnected(Disconnected), effects)
}

/// What a connect request, a negotiation that ended one way or
/// another, or an FRMR on a link that was up, put on the air.
fn asked(result: ConnectRequestResult) -> (Link, Effects) {
    match result {
        ConnectRequestResult::Xid(next, out) => (Link::XidSent(next), out),
        ConnectRequestResult::Sabm(next, out) => (Link::SabmSent(next), out),
        ConnectRequestResult::Sabme(next, out) => (Link::SabmeSent(next), out),
        ConnectRequestResult::SabmeTried(next, out) => (Link::SabmeTried(next), out),
        ConnectRequestResult::SabmeRefused(next, out) => (Link::SabmeRefused(next), out),
        ConnectRequestResult::Released(next, out) => (Link::AwaitingRelease(next), out),
        ConnectRequestResult::Refused(next, out) => (Link::Disconnected(next), out),
    }
}

/// Runtime state of an AX.25 data link.
#[derive(strum::Display)]
pub enum Link {
    /// No link.
    Disconnected(Disconnected),
    /// A call given up with no link, waiting out the frame lifetime.
    Settling(Settling),
    /// The peer's XID answered, awaiting its SABM(E).
    XidAnswered(XidAnswered),
    /// Our XID sent, awaiting the peer's answer.
    XidSent(XidSent),
    /// Our SABM sent, awaiting UA.
    SabmSent(SabmSent),
    /// Our SABME sent, awaiting UA.
    SabmeSent(SabmeSent),
    /// Our tentative SABME sent, a DM or nothing having answered our
    /// XID: awaiting UA, or a refusal and our SABM.
    SabmeTried(SabmeTried),
    /// Our tentative SABME refused, waiting out T1 for a UA before our
    /// SABM goes.
    SabmeRefused(SabmeRefused),
    /// Our DISC sent, awaiting UA.
    AwaitingRelease(AwaitingRelease),
    /// Connected.
    Connected(Connected),
    /// Connected, with the peer being asked to acknowledge.
    TimerRecovery(TimerRecovery),
    Negotiating(Negotiating),
}

impl From<Up> for Link {
    fn from(up: Up) -> Self {
        match up {
            Up::Connected(s) => Link::Connected(s),
            Up::TimerRecovery(s) => Link::TimerRecovery(s),
            Up::Negotiating(s) => Link::Negotiating(s),
        }
    }
}

enum Transition {
    Up(Up, WindowEffects),
    Disconnected(Disconnected, Effects),
    AwaitingRelease(AwaitingRelease, Effects),
    Asked(ConnectRequestResult),
}

impl From<Transition> for (Link, Effects) {
    fn from(transition: Transition) -> Self {
        match transition {
            Transition::Up(up, out) => (up.into(), out.into()),
            Transition::Disconnected(next, out) => (Link::Disconnected(next), out),
            Transition::AwaitingRelease(next, out) => (Link::AwaitingRelease(next), out),
            Transition::Asked(result) => asked(result),
        }
    }
}

/// Events that can be delivered to a data link.
#[derive(strum::Display)]
pub enum Event {
    /// Upper layer requests a connection.
    ConnectRequest,
    /// Upper layer requests disconnect.
    DisconnectRequest,
    /// Upper layer wants to send data with the given PID.
    DataRequest(urf_protocol::ax25::Pid, Bytes),
    /// A frame was received from the radio port.
    FrameReceived(Frame),
    NoRoute,
    /// T1 timer expired.
    T1Expired,
    /// T2 timer expired (delayed acknowledgment).
    T2Expired,
    /// T3 timer expired (idle link supervision).
    T3Expired,
    /// The frame lifetime timer expired.
    LifetimeExpired,
    /// The port was polled by a DAMA master, on this link or on
    /// another of the port's links: what this one holds may go.
    Polled,
}

impl Link {
    /// The connected state: in Connected, in recovery, which is
    /// Connected with the peer being asked, or in Negotiating; none in
    /// any other state.
    pub fn connected(&self) -> Option<&Connected> {
        match self {
            Self::Connected(connected) => Some(connected),
            Self::TimerRecovery(TimerRecovery { inner, .. })
            | Self::Negotiating(Negotiating { inner, .. }) => Some(inner),
            Self::Disconnected(_)
            | Self::Settling(_)
            | Self::XidAnswered(_)
            | Self::XidSent(_)
            | Self::SabmSent(_)
            | Self::SabmeSent(_)
            | Self::SabmeTried(_)
            | Self::SabmeRefused(_)
            | Self::AwaitingRelease(_) => None,
        }
    }

    /// The connected state, mutably: see [`Self::connected`].
    pub fn connected_mut(&mut self) -> Option<&mut Connected> {
        match self {
            Self::Connected(connected) => Some(connected),
            Self::TimerRecovery(TimerRecovery { inner, .. })
            | Self::Negotiating(Negotiating { inner, .. }) => Some(inner),
            Self::Disconnected(_)
            | Self::Settling(_)
            | Self::XidAnswered(_)
            | Self::XidSent(_)
            | Self::SabmSent(_)
            | Self::SabmeSent(_)
            | Self::SabmeTried(_)
            | Self::SabmeRefused(_)
            | Self::AwaitingRelease(_) => None,
        }
    }

    /// Drain the transmit window, returning all queued frames.
    ///
    /// A link that is not up has no window and nothing queued.
    pub fn take_frames(&mut self) -> Vec<Frame> {
        self.windows_mut().map_or_else(Vec::new, |w| w.tx.take_frames())
    }

    pub fn take_sent_again(&mut self) -> u64 {
        self.windows_mut().map_or(0, |w| w.tx.take_sent_again())
    }

    pub fn take_polled(&mut self) -> bool {
        self.windows_mut().is_some_and(|w| w.tx.take_polled())
    }

    /// The next frame the peer sent, for the session, and what taking
    /// it puts on the air.
    ///
    /// None while the link is not up or the head of its receive window
    /// is empty.
    pub fn take_rx_data(
        &mut self,
        ctx: &LinkContext,
    ) -> Option<(urf_protocol::ax25::Pid, Bytes, Effects)> {
        let (pid, data) = self.connected_mut()?.take_rx_data(ctx)?;
        let effects = Effects { transmit: self.unheld_frames(ctx), ..Effects::EMPTY };
        Some((pid, data, effects))
    }

    /// What the window may put on the air now: all of it, unless a
    /// DAMA master holds it for the turn its poll grants.
    fn unheld_frames(&mut self, ctx: &LinkContext) -> Vec<Frame> {
        match ctx.dama() {
            Dama::UnderMaster { .. } => Vec::new(),
            Dama::None | Dama::Slave => self.take_frames(),
        }
    }

    /// I frames sent and not yet acknowledged by the peer, which a
    /// DISC would discard.
    ///
    /// A link that is not up has no window and nothing outstanding.
    pub fn outstanding(&self) -> u8 {
        self.windows().map_or(0, Windows::outstanding)
    }

    pub fn sequence(&self) -> SequenceNumbers {
        self.windows().map_or_else(SequenceNumbers::default, |Windows { rx, tx }| {
            SequenceNumbers::new(tx.vs(), rx.vr(), tx.va())
        })
    }

    pub fn window(&self, ctx: &LinkContext) -> u8 {
        self.at_once().unwrap_or(ctx.window()).get()
    }

    pub fn at_once(&self) -> Option<NonZeroU8> {
        self.windows().map(|windows| windows.tx.at_once())
    }

    pub fn hold_at_most(&mut self, ctx: &mut LinkContext, asked: crate::seq::Window<127>) {
        ctx.window_asked = Some(asked);
        if let Some(connected) = self.connected_mut() {
            connected.windows.tx.hold_at_most(ctx.window());
        }
    }

    pub fn attempt(&self, ctx: &LinkContext) -> Option<Attempt> {
        match self {
            Self::SabmSent(asking) => Some(asking.attempt(ctx)),
            Self::SabmeSent(asking) => Some(asking.attempt(ctx)),
            Self::SabmeTried(asking) => Some(asking.attempt(ctx)),
            Self::Disconnected(_)
            | Self::Settling(_)
            | Self::XidAnswered(_)
            | Self::XidSent(_)
            | Self::SabmeRefused(_)
            | Self::AwaitingRelease(_)
            | Self::Connected(_)
            | Self::TimerRecovery(_)
            | Self::Negotiating(_) => None,
        }
    }

    pub fn tries(&self) -> u8 {
        match self {
            Self::Disconnected(_) | Self::Settling(_) | Self::XidAnswered(_) => 0,
            Self::XidSent(asking) => asking.retry_count,
            Self::SabmSent(asking) => asking.unanswered(),
            Self::SabmeSent(asking) => asking.unanswered(),
            Self::SabmeTried(asking) => asking.unanswered(),
            Self::SabmeRefused(asking) => asking.unanswered(),
            Self::AwaitingRelease(release) => release.retry_count,
            Self::Connected(connected) => connected.conditions.retry_count,
            Self::TimerRecovery(recovery) => recovery.inner.conditions.retry_count,
            Self::Negotiating(negotiating) => negotiating.retry_count,
        }
    }

    /// The windows of a link that has them, which is one that is up.
    ///
    /// Every other state is one where nothing has been sent that could
    /// be unacknowledged and nothing received that could be waiting.
    fn windows(&self) -> Option<&Windows> {
        self.connected().map(|connected| &*connected.windows)
    }

    /// The windows of a link that has them, for writing.
    fn windows_mut(&mut self) -> Option<&mut Windows> {
        self.connected_mut().map(|connected| &mut *connected.windows)
    }

    /// The link after the master's first frame on it, which puts the
    /// link under the master.
    ///
    /// A link in timer recovery leaves it for Connected: under a
    /// master the poll is what sends again what the master has not
    /// acknowledged, and T1 says nothing.  The master starts with its
    /// full N2 polls.  Any other event, or a port already under a
    /// master, leaves the link as it is.
    fn mastered(self, ctx: &mut LinkContext, event: &Event) -> Link {
        let first = matches!(event, Event::FrameReceived(frame) if frame.from_dama_master())
            && ctx.dama == Dama::Slave;
        if !first {
            return self;
        }
        ctx.dama = Dama::UnderMaster { unanswered: 0 };
        match self {
            Link::TimerRecovery(TimerRecovery { inner, .. })
            | Link::Negotiating(Negotiating { inner, .. }) => Link::Connected(inner),
            link => link,
        }
    }

    /// Dispatch on a port that is a DAMA slave: the master says when
    /// the link may transmit.
    ///
    /// A link holds what it would send until the master polls it, on
    /// this link or another of the port's; the turn takes the answer
    /// first, then what the master has not acknowledged from V(A) in
    /// N(S) order, then the new data.  Its own T1 and T2 say nothing
    /// while a master polls, and T3 expiring means the master is gone.
    /// A link in timer recovery when the master first speaks leaves it
    /// ([`mastered`](Self::mastered)).
    fn under_dama(self, ctx: &mut LinkContext, event: Event) -> (Link, Effects) {
        let link = self.mastered(ctx, &event);
        let Dama::UnderMaster { unanswered } = ctx.dama else {
            // No master has spoken on this link: standard AX.25, and a
            // poll heard elsewhere is not this link's business.
            return match event {
                Event::Polled => (link, Effects::EMPTY),
                event => link.dispatched(ctx, event),
            };
        };
        let polled = match &event {
            Event::Polled => true,
            Event::FrameReceived(frame) => frame.from_dama_master() && frame.is_poll(),
            _ => false,
        };
        match event {
            // The master's poll is what sends again what it has not
            // acknowledged, so T1 says nothing.  T2 still builds the
            // acknowledgment it owes; the turn is what sends it.
            Event::T1Expired => return (link, Effects::EMPTY),
            // No master has polled for as long as a link may be idle:
            // it is gone, and the link with it.
            Event::T3Expired => return gone(ErrorCode::T),
            _ => {}
        }
        let (mut link, mut effects) = match event {
            // A master polled another link of the port: this one sends
            // what it holds, and its idle timer starts over, a master
            // having spoken.
            Event::Polled => (
                link,
                Effects {
                    timers: Timers::start(TimerId::T3, ctx.params.idle_timeout),
                    ..Effects::EMPTY
                },
            ),
            event => link.dispatch(ctx, event),
        };
        // T1 says nothing under a master, so nothing is timed for it.
        effects.round_trip = RoundTrip::None;
        watching_the_master(&link, &mut effects.timers);
        let Some(up) = link.connected_mut() else {
            return link.unwindowed(ctx, polled, effects);
        };
        if !polled {
            // Whatever it would have said waits for the master's turn.
            // Nothing to transmit is not the same as nothing to send:
            // `Link::holding` is what says the window is owed one.
            return (link, effects);
        }
        let acknowledged = up.windows.tx.va() == up.windows.tx.vs();
        let (turn, again) = up.dama_turn(ctx);
        if again > 0 || ctx.disconnect_pending() && up.flow.contains(Busy::TX) {
            let unanswered = unanswered.saturating_add(1);
            ctx.dama = Dama::UnderMaster { unanswered };
            if unanswered >= ctx.params.max_retries {
                // The master is not hearing us, or stays busy, and the
                // link goes.  The turn's frames go with it, but what
                // the master sent that the session has not taken is
                // handed out rather than dropped with the state.
                let undelivered = up.undelivered();
                let (next, mut end) = gone(up.gone_for());
                end.indications.splice(..0, undelivered);
                return (next, end);
            }
        } else if acknowledged {
            ctx.dama = Dama::UnderMaster { unanswered: 0 };
        }
        effects.transmit = turn;
        (link, effects)
    }

    /// Under a master, a link with no window.  One awaiting release
    /// sends its DISC only in a turn, where the poll does what T1
    /// would: the DISC goes again, and after N2 of them the link gives
    /// up, as Linux's `ax25_ds_enquiry_response` has
    /// `ax25_ds_t1_timeout` do for a link in state 2.
    /// T3 keeps watching the master throughout.  Any other state holds
    /// nothing, and what was composed in hand goes as it is.
    fn unwindowed(self, ctx: &LinkContext, polled: bool, effects: Effects) -> (Link, Effects) {
        let Link::AwaitingRelease(s) = self else {
            return (self, effects);
        };
        if !polled {
            let held = Effects { transmit: Vec::new(), timers: Timers::NONE, ..effects };
            return (Link::AwaitingRelease(s), held);
        }
        match s.on_t1_expired(ctx) {
            Retry::Again(next, out) => {
                let turn =
                    Effects { timers: Timers::start(TimerId::T3, ctx.params.idle_timeout), ..out };
                (Link::AwaitingRelease(next), turn)
            }
            Retry::GiveUp(next, out) => (Link::Disconnected(next), out),
        }
    }

    /// What a station with no link to the sender answers `frame` with.
    ///
    /// A SABM or SABME here is one the station will not take, and is
    /// refused the way the Disconnected state refuses; anything else
    /// gets the Disconnected state's own handling.  No machine is kept:
    /// the effects are the whole answer.
    pub fn answer_disconnected(ctx: &mut LinkContext, frame: Frame) -> Effects {
        match frame.control() {
            ControlField::U { kind: UnnumberedKind::Sabm | UnnumberedKind::Sabme, .. } => {
                Disconnected.refuse_connection(ctx, &frame).1
            }
            ControlField::U { kind: UnnumberedKind::Test, .. } => answer_test(ctx, &frame),
            _ => Link::Disconnected(Disconnected).handle(ctx, Event::FrameReceived(frame)).1,
        }
    }

    /// The link after `event`, and what the transition does.  A poll
    /// means nothing unless the link is under DAMA, where it is the
    /// turn to transmit.
    pub fn handle(self, ctx: &mut LinkContext, event: Event) -> (Link, Effects) {
        match ctx.dama() {
            Dama::None => match event {
                Event::Polled => (self, Effects::EMPTY),
                event => self.dispatched(ctx, event),
            },
            Dama::Slave | Dama::UnderMaster { .. } => self.under_dama(ctx, event),
        }
    }

    /// Dispatch, and put what the window holds on the air behind
    /// whatever the transition composed in hand.
    ///
    /// A port that is no DAMA slave sends as soon as it has something
    /// to send, so the window is drained on every event.  Under a
    /// master it is [`under_dama`](Self::under_dama) that decides.
    fn dispatched(self, ctx: &mut LinkContext, event: Event) -> (Link, Effects) {
        let (mut link, mut effects) = self.dispatch(ctx, event);
        effects.transmit.extend(link.take_frames());
        (link, effects)
    }

    /// Frames the window holds that may not go yet.
    ///
    /// A link under a DAMA master keeps what it would send until the
    /// master polls it, so empty effects and a link that owes a turn
    /// are told apart here rather than in the effects.
    pub fn holding(&self) -> bool {
        self.windows().is_some_and(|w| w.tx.holding())
    }

    /// Dispatch an event to the current state, returning the new state
    /// and any effects.  Each state answers for itself; an event a
    /// state has no answer for is [`unanswered`].
    fn dispatch(self, ctx: &mut LinkContext, event: Event) -> (Link, Effects) {
        if let Event::FrameReceived(frame) = &event
            && matches!(frame.body(), Body::U { kind: Unnumbered::Ui(_), .. })
        {
            return self.on_ui(ctx, frame);
        }
        match self {
            Link::Disconnected(s) => s.dispatch(ctx, event),
            Link::Settling(s) => s.dispatch(ctx, event),
            Link::SabmSent(s) => {
                let asked = s.dispatch(ctx, event, Link::SabmSent);
                settle(ctx, asked)
            }
            Link::SabmeSent(s) => {
                let asked = s.dispatch(ctx, event, Link::SabmeSent);
                settle(ctx, asked)
            }
            Link::SabmeTried(s) => {
                let asked = s.dispatch_tried(ctx, event);
                settle(ctx, asked)
            }
            Link::SabmeRefused(s) => {
                let asked = s.dispatch_refused(ctx, event);
                settle(ctx, asked)
            }
            Link::XidAnswered(s) => s.dispatch(ctx, event),
            Link::XidSent(s) => {
                let asked = s.dispatch(ctx, event);
                settle(ctx, asked)
            }
            Link::AwaitingRelease(s) => s.dispatch(ctx, event),
            Link::Connected(s) => s.dispatch(ctx, event).into(),
            Link::TimerRecovery(tr) => tr.dispatch(ctx, event).into(),
            Link::Negotiating(negotiating) => negotiating.dispatch(ctx, event).into(),
        }
    }

    fn on_ui(mut self, ctx: &LinkContext, frame: &Frame) -> (Link, Effects) {
        if !frame.poll_final() {
            return (self, Effects::EMPTY);
        }
        match self.connected_mut() {
            Some(up) => {
                up.answer_rr_or_rnr(ctx);
                (self, Effects::EMPTY)
            }
            None => (self, answer_dm(ctx, frame)),
        }
    }
}

impl Disconnected {
    fn dispatch(self, ctx: &mut LinkContext, event: Event) -> (Link, Effects) {
        let s = self;
        match event {
            Event::ConnectRequest => asked(s.on_connect_request(ctx)),
            Event::FrameReceived(frame) => match frame.control() {
                ControlField::U { kind: UnnumberedKind::Sabm, .. } => {
                    let (next, out) = s.on_sabm(ctx, &frame);
                    (Link::Connected(next), out.into())
                }
                ControlField::U { kind: UnnumberedKind::Sabme, .. }
                    if !ctx.version.speaks_v22() =>
                {
                    let (next, out) = s.refuse_connection(ctx, &frame);
                    (Link::Disconnected(next), out)
                }
                ControlField::U { kind: UnnumberedKind::Sabme, .. } => {
                    let (next, out) = s.on_sabme(ctx, &frame);
                    (Link::Connected(next), out.into())
                }
                ControlField::U { kind: UnnumberedKind::Ua, .. } => {
                    let (next, out) = s.on_ua();
                    (Link::Disconnected(next), out)
                }
                ControlField::U { kind: UnnumberedKind::Xid, .. }
                    if matches!(frame.command_response(), CommandResponse::Command) =>
                {
                    let (next, out) = s.on_xid_command(ctx, &frame);
                    (Link::XidAnswered(next), out)
                }
                ControlField::U { kind: UnnumberedKind::Disc, .. }
                | ControlField::I { .. }
                | ControlField::S {
                    kind: SupervisoryKind::Rr | SupervisoryKind::Rnr | SupervisoryKind::Rej,
                    ..
                } if matches!(frame.command_response(), CommandResponse::Command) => {
                    let (next, out) = s.answer_command(ctx, &frame);
                    (Link::Disconnected(next), out)
                }
                _ => (Link::Disconnected(s), Effects::EMPTY),
            },
            event => unanswered(Link::Disconnected(s), event),
        }
    }
}

/// Under a master T3 is what notices the master has gone, T1 saying
/// nothing, so on a link that is up it is never stopped: the first
/// frame out, which stops it on a standard link (SDL C4.4), leaves it
/// watching.
fn watching_the_master(link: &Link, timers: &mut Timers) {
    if link.connected().is_some() && timers.t3 == Some(TimerChange::Stop) {
        timers.t3 = None;
    }
}

/// A call given up with no link settles on a port with a frame
/// lifetime, for as long as an answer to it could still arrive;
/// on a port with none it is plainly disconnected.
fn settle(ctx: &LinkContext, (link, mut effects): (Link, Effects)) -> (Link, Effects) {
    let (Link::Disconnected(_), Some(lifetime)) = (&link, ctx.frame_lifetime) else {
        return (link, effects);
    };
    effects.timers = effects.timers.and_start(TimerId::Lifetime, lifetime.saturating_mul(2));
    (Link::Settling(Settling { called: false }), effects)
}

impl Settling {
    /// Nothing the air brings is taken; a call waits for the lifetime.
    fn dispatch(self, ctx: &mut LinkContext, event: Event) -> (Link, Effects) {
        match event {
            Event::FrameReceived(_) => (Link::Settling(self), Effects::EMPTY),
            Event::ConnectRequest => (Link::Settling(self.on_connect_request()), Effects::EMPTY),
            Event::DisconnectRequest => {
                (Link::Settling(self.on_disconnect_request()), Effects::EMPTY)
            }
            Event::LifetimeExpired if self.called => asked(Disconnected.on_connect_request(ctx)),
            Event::LifetimeExpired => (Link::Disconnected(Disconnected), Effects::EMPTY),
            event => unanswered(Link::Settling(self), event),
        }
    }
}

impl XidAnswered {
    /// The SABM(E) makes the link with what the XID agreed, and a
    /// second XID is answered afresh; anything else is the Disconnected
    /// state's, there being no link yet.  A disconnect request, the
    /// kill timer's, ends it with nothing sent.
    fn dispatch(self, ctx: &mut LinkContext, event: Event) -> (Link, Effects) {
        match event {
            Event::FrameReceived(frame) => match frame.control() {
                ControlField::U { kind: UnnumberedKind::Sabm, .. } => {
                    let (next, out) = self.on_sabm(ctx, &frame, urf_protocol::ax25::Modulus::Mod8);
                    (Link::Connected(next), out.into())
                }
                ControlField::U { kind: UnnumberedKind::Sabme, .. } if ctx.version.speaks_v22() => {
                    let (next, out) =
                        self.on_sabm(ctx, &frame, urf_protocol::ax25::Modulus::Mod128);
                    (Link::Connected(next), out.into())
                }
                _ => Disconnected.dispatch(ctx, Event::FrameReceived(frame)),
            },
            Event::DisconnectRequest => (Link::Disconnected(Disconnected), Effects::EMPTY),
            event => unanswered(Link::XidAnswered(self), event),
        }
    }
}

impl<M: Asked> Asking<M> {
    /// Asking with a SABM or a SABME, which `stay` makes the link.
    fn dispatch(
        self,
        ctx: &mut LinkContext,
        event: Event,
        stay: fn(Self) -> Link,
    ) -> (Link, Effects) {
        match event {
            Event::FrameReceived(frame) => self.heard(ctx, &frame, stay),
            Event::T1Expired => retried(self.on_t1_expired(ctx), stay),
            Event::NoRoute => without_a_route(),
            Event::DisconnectRequest => (stay(self.on_disconnect_request()), Effects::EMPTY),
            event => unanswered(stay(self), event),
        }
    }

    /// What the peer sent while ours is out.
    fn heard(
        self,
        ctx: &mut LinkContext,
        frame: &Frame,
        stay: fn(Self) -> Link,
    ) -> (Link, Effects) {
        let ControlField::U { kind, .. } = frame.control() else {
            return (stay(self), Effects::EMPTY);
        };
        match kind {
            UnnumberedKind::Ua => replied(self.on_ua(ctx, frame), stay),
            // Both called at once, and asked for the same thing: the
            // request we answer is the link (6.3.6.2).
            kind if kind == M::KIND.into() => replied(self.on_peer_same(ctx, frame), stay),
            // Different things: both ends start over (6.3.6.2).
            UnnumberedKind::Sabm | UnnumberedKind::Sabme => {
                let (next, out) = self.on_peer_other(ctx, frame);
                (Link::Disconnected(next), out)
            }
            // A DM without F is sent unsolicited (6.3.6.3) and answers
            // nothing of ours: it falls to the last arm.
            UnnumberedKind::Dm if frame.poll_final() => asked(self.on_dm(ctx, frame)),
            // A peer refusing what it cannot read: the same answer
            // as DM, from an implementation that says it that way.
            UnnumberedKind::Frmr => asked(self.on_frmr(ctx, frame)),
            UnnumberedKind::Disc => {
                let out = self.on_disc(ctx, frame);
                (stay(self), out)
            }
            _ => (stay(self), Effects::EMPTY),
        }
    }
}

impl SabmeTried {
    fn dispatch_tried(self, ctx: &mut LinkContext, event: Event) -> (Link, Effects) {
        match event {
            Event::T1Expired => asked(self.on_silence(ctx)),
            event => self.dispatch(ctx, event, Link::SabmeTried),
        }
    }
}

impl SabmeRefused {
    fn dispatch_refused(self, ctx: &mut LinkContext, event: Event) -> (Link, Effects) {
        match event {
            Event::T1Expired => asked(self.on_refusal_waited(ctx)),
            event => self.dispatch(ctx, event, Link::SabmeRefused),
        }
    }
}

/// An asking link's reply as the link, `stay` making it where the
/// same request is still out.
fn replied<M: Asked>(reply: Reply<M>, stay: fn(Asking<M>) -> Link) -> (Link, Effects) {
    match reply {
        Reply::Up(next, out) => (next.into(), out.into()),
        Reply::Asking(next, out) => (stay(next), out),
        Reply::Released(next, out) => (Link::AwaitingRelease(next), out),
    }
}

impl XidSent {
    /// Negotiating, with nothing yet committed to.
    fn dispatch(self, ctx: &mut LinkContext, event: Event) -> (Link, Effects) {
        let s = self;
        match event {
            Event::FrameReceived(frame) => match frame.control() {
                ControlField::U { kind: UnnumberedKind::Xid, .. }
                    if matches!(frame.command_response(), CommandResponse::Response) =>
                {
                    asked(s.on_xid_response(ctx, &frame))
                }
                // Both asked at once: the answer says what we would
                // bring, and ours is still out.
                ControlField::U { kind: UnnumberedKind::Xid, .. } => {
                    let (next, out) = s.on_xid_command(ctx, &frame);
                    (Link::XidSent(next), out)
                }
                ControlField::U { kind: UnnumberedKind::Frmr, .. } => asked(s.on_frmr(ctx, &frame)),
                // As while a SABM(E) is out, only a DM with F answers.
                ControlField::U { kind: UnnumberedKind::Dm, .. } if frame.poll_final() => {
                    asked(s.on_dm(ctx, &frame))
                }
                // The peer opened a link while we were still asking.
                ControlField::U { kind: UnnumberedKind::Sabm, .. } => {
                    let (next, out) = s.on_peer_sabm(ctx, &frame);
                    (Link::Connected(next), out.into())
                }
                ControlField::U { kind: UnnumberedKind::Sabme, .. } => {
                    let (next, out) = s.on_peer_sabme(ctx, &frame);
                    (Link::Connected(next), out.into())
                }
                ControlField::U { kind: UnnumberedKind::Disc, .. } => {
                    let out = s.on_disc(ctx, &frame);
                    (Link::XidSent(s), out)
                }
                _ => (Link::XidSent(s), Effects::EMPTY),
            },
            Event::T1Expired => match s.on_t1_expired(ctx) {
                XidSentT1Result::Retry(next, out) => (Link::XidSent(next), out),
                XidSentT1Result::Asked(result) => asked(result),
                XidSentT1Result::GiveUp(next, out) => (Link::Disconnected(next), out),
            },
            Event::NoRoute => without_a_route(),
            Event::DisconnectRequest => {
                let (next, out) = s.on_disconnect_request();
                (Link::Disconnected(next), out)
            }
            event => unanswered(Link::XidSent(s), event),
        }
    }
}

impl AwaitingRelease {
    fn dispatch(self, ctx: &mut LinkContext, event: Event) -> (Link, Effects) {
        let s = self;
        match event {
            Event::FrameReceived(frame) => s.dispatch_frame(ctx, &frame),
            Event::T1Expired => retried(s.on_t1_expired(ctx), Link::AwaitingRelease),
            Event::NoRoute => without_a_route(),
            Event::DisconnectRequest => {
                (Link::AwaitingRelease(s.on_disconnect_request()), Effects::EMPTY)
            }
            event => unanswered(Link::AwaitingRelease(s), event),
        }
    }

    fn dispatch_frame(self, ctx: &mut LinkContext, frame: &Frame) -> (Link, Effects) {
        match frame.control() {
            ControlField::U { kind: UnnumberedKind::Ua | UnnumberedKind::Dm, .. }
                if frame.poll_final() =>
            {
                match self.released(ctx) {
                    Released::Down(next, out) => (Link::Disconnected(next), out),
                    Released::Recalled(result) => asked(result),
                }
            }
            // A UA without F answers no DISC of ours, which went
            // with P set: error D, and the wait goes on (C4.3).  A
            // DM without F is sent unsolicited (6.3.6.3), and the
            // last arm leaves it alone.
            ControlField::U { kind: UnnumberedKind::Ua, .. } => {
                (Link::AwaitingRelease(self), unasked_ua())
            }
            ControlField::U { kind: UnnumberedKind::Disc, .. } => {
                let (next, out) = self.on_disc(ctx, frame);
                (Link::AwaitingRelease(next), out)
            }
            _ => {
                let out = self.answer(ctx, frame);
                (Link::AwaitingRelease(self), out)
            }
        }
    }
}

impl Connected {
    /// The turn a DAMA master's poll grants: the answers, then every
    /// piece from V(A), and how many of those have gone before.  To a
    /// busy peer only the answers go, though what it has not
    /// acknowledged still counts.
    fn dama_turn(&mut self, ctx: &LinkContext) -> (Vec<Frame>, usize) {
        let w = &mut self.windows;
        if self.flow.contains(Busy::TX) {
            return w.tx.answers();
        }
        w.tx.turn(ctx.local_id, ctx.remote_id, w.rx.vr())
    }

    /// Why a link whose peer left N2 tries unanswered goes: an extended
    /// peer busy (U) while the peer says RNR, as AX.25 2.2 has it, and
    /// no response (T) otherwise.
    fn gone_for(&self) -> ErrorCode {
        if self.flow.contains(Busy::TX) { ErrorCode::U } else { ErrorCode::T }
    }

    fn dispatch(self, ctx: &mut LinkContext, event: Event) -> Transition {
        let mut s = self;
        match event {
            Event::FrameReceived(frame) => s.dispatch_frame(ctx, &frame),
            Event::ConnectRequest => Transition::Asked(s.on_connect_request(ctx)),
            Event::DataRequest(pid, data) => match s.on_data_request(ctx, pid, data) {
                Ok(out) => Transition::Up(Up::Connected(s), out),
                Err(data) => Transition::Up(Up::Connected(s), handed_back(pid, data)),
            },
            Event::DisconnectRequest => {
                let (next, out) = s.on_disconnect_request(ctx);
                Transition::AwaitingRelease(next, out)
            }
            // T1 on a live link is an unanswered I-frame or poll:
            // recovery.  There is no other kind here, a negotiation on
            // the link being `Negotiating`'s to time.
            Event::T1Expired => {
                let (tr, out) = s.on_t1_expired(ctx);
                Transition::Up(Up::TimerRecovery(tr), out)
            }
            Event::NoRoute => up_without_a_route(s, ctx),
            Event::T2Expired => {
                s.on_t2_expired(ctx);
                Transition::Up(Up::Connected(s), WindowEffects::NONE)
            }
            Event::LifetimeExpired => {
                let out = s.on_lifetime_expired();
                Transition::Up(Up::Connected(s), out)
            }
            Event::T3Expired => {
                let (tr, out) = s.on_t3_expired(ctx);
                Transition::Up(Up::TimerRecovery(tr), out)
            }
            Event::Polled => Transition::Up(Up::Connected(s), WindowEffects::NONE),
        }
    }

    fn dispatch_frame(mut self, ctx: &mut LinkContext, frame: &Frame) -> Transition {
        let xid = self.xid_answered.take();
        match *frame.body() {
            Body::I { ns, nr, pid, ref info, .. } => {
                match IFrame::new(ctx, ns, nr, frame.is_poll(), pid, info.clone()) {
                    Ok(i) => {
                        let out = self.on_i_frame(ctx, i);
                        Transition::Up(Up::Connected(self), out)
                    }
                    Err(code) => Transition::Asked(self.establish_again(ctx, code)),
                }
            }
            Body::S { kind, nr, .. } => {
                let out = self.on_s_frame(ctx, SFrame::new(frame, kind, nr));
                Transition::Up(Up::Connected(self), out)
            }
            Body::U { kind, .. } => unnumbered_on(self, xid, ctx, frame, kind, Up::Connected),
        }
    }
}

impl TimerRecovery {
    fn dispatch(self, ctx: &mut LinkContext, event: Event) -> Transition {
        let mut tr = self;
        match event {
            Event::FrameReceived(frame) => tr.dispatch_frame(ctx, &frame),
            Event::ConnectRequest => Transition::Asked(tr.inner.on_connect_request(ctx)),
            // A session that hangs up while the link is recovering
            // still hangs up: DISC goes as from Connected.
            Event::DisconnectRequest => {
                let (next, out) = tr.inner.on_disconnect_request(ctx);
                Transition::AwaitingRelease(next, out)
            }
            Event::DataRequest(pid, data) => {
                let out = tr
                    .on_data_request(ctx, pid, data)
                    .unwrap_or_else(|data| handed_back(pid, data));
                Transition::Up(Up::TimerRecovery(tr), out)
            }
            Event::T1Expired => enquired(tr.on_t1_expired(ctx)),
            Event::NoRoute => up_without_a_route(tr.inner, ctx),
            // What arrived during recovery is owed its acknowledgment as
            // in Connected (SDL C4.5's LM-SEIZE confirm).
            Event::T2Expired => {
                tr.inner.on_t2_expired(ctx);
                Transition::Up(Up::TimerRecovery(tr), WindowEffects::NONE)
            }
            Event::LifetimeExpired => {
                let out = tr.inner.on_lifetime_expired();
                Transition::Up(Up::TimerRecovery(tr), out)
            }
            Event::T3Expired | Event::Polled => {
                Transition::Up(Up::TimerRecovery(tr), WindowEffects::NONE)
            }
        }
    }

    fn dispatch_frame(mut self, ctx: &mut LinkContext, frame: &Frame) -> Transition {
        let xid = self.inner.xid_answered.take();
        match *frame.body() {
            Body::I { ns, nr, pid, ref info, .. } => {
                match IFrame::new(ctx, ns, nr, frame.is_poll(), pid, info.clone()) {
                    Ok(i) => {
                        let out = self.on_i_frame(ctx, i);
                        Transition::Up(Up::TimerRecovery(self), out)
                    }
                    Err(code) => Transition::Asked(self.inner.establish_again(ctx, code)),
                }
            }
            Body::S { poll_final, kind, nr, .. }
                if poll_final.is_set() && frame.command_response() == CommandResponse::Response =>
            {
                answered(self.on_final_response(ctx, SFrame::new(frame, kind, nr)))
            }
            Body::S { kind, nr, .. } => {
                // Any other S-frame during recovery: process the
                // ack, and answer it if it is the peer's enquiry.
                let out = self.on_s_frame(ctx, SFrame::new(frame, kind, nr));
                Transition::Up(Up::TimerRecovery(self), out)
            }
            Body::U { kind, .. } => {
                let requeued = self.requeued;
                let stay = move |inner| Up::TimerRecovery(TimerRecovery { inner, requeued });
                unnumbered_on(self.inner, xid, ctx, frame, kind, stay)
            }
        }
    }
}

impl Negotiating {
    fn dispatch(self, ctx: &mut LinkContext, event: Event) -> Transition {
        let mut s = self;
        let out = match event {
            Event::FrameReceived(frame) => return s.dispatch_frame(ctx, &frame),
            Event::ConnectRequest => return Transition::Asked(s.inner.on_connect_request(ctx)),
            Event::DisconnectRequest => {
                let (next, out) = s.inner.on_disconnect_request(ctx);
                return Transition::AwaitingRelease(next, out);
            }
            Event::T1Expired => return negotiated(s.on_t1_expired(ctx)),
            Event::NoRoute => return up_without_a_route(s.inner, ctx),
            Event::DataRequest(pid, data) => handed_back(pid, data),
            Event::T2Expired => {
                s.inner.on_t2_expired(ctx);
                WindowEffects::NONE
            }
            Event::LifetimeExpired => s.inner.on_lifetime_expired(),
            Event::T3Expired | Event::Polled => WindowEffects::NONE,
        };
        Transition::Up(Up::Negotiating(s), out)
    }

    fn dispatch_frame(mut self, ctx: &mut LinkContext, frame: &Frame) -> Transition {
        let xid = self.inner.xid_answered.take();
        match *frame.body() {
            Body::I { ns, nr, pid, ref info, .. } => {
                match IFrame::new(ctx, ns, nr, frame.is_poll(), pid, info.clone()) {
                    Ok(i) => {
                        let out = self.on_i_frame(ctx, i);
                        Transition::Up(Up::Negotiating(self), out)
                    }
                    Err(code) => Transition::Asked(self.inner.establish_again(ctx, code)),
                }
            }
            Body::S { kind, nr, .. } => {
                let out = self.on_s_frame(ctx, SFrame::new(frame, kind, nr));
                Transition::Up(Up::Negotiating(self), out)
            }
            Body::U { kind: Unnumbered::Xid, .. }
                if frame.command_response() == CommandResponse::Response =>
            {
                negotiated(self.on_xid_response(ctx, frame))
            }
            Body::U { kind, .. } => {
                let retry_count = self.retry_count;
                let stay = move |inner| Up::Negotiating(Negotiating { inner, retry_count });
                unnumbered_on(self.inner, xid, ctx, frame, kind, stay)
            }
        }
    }
}

fn up_without_a_route(connected: Connected, ctx: &LinkContext) -> Transition {
    let (next, out) = connected.leave(ctx, Indication::NoRoute);
    Transition::Disconnected(next, out)
}

fn negotiated(negotiated: Negotiated) -> Transition {
    match negotiated {
        Negotiated::Over(connected, out) => Transition::Up(Up::Connected(connected), out),
        Negotiated::Asking(negotiating, out) => Transition::Up(Up::Negotiating(negotiating), out),
    }
}

/// The link the answer to its enquiry leaves: Connected where nothing
/// is left unacknowledged, still recovering where something is.
fn answered(answer: Answered) -> Transition {
    match answer {
        Answered::Recovered(connected, out) => Transition::Up(Up::Connected(connected), out),
        Answered::Recovering(tr, out) => Transition::Up(Up::TimerRecovery(tr), out),
    }
}

/// An unnumbered frame on a link that is up, Connected or recovering,
/// which both answer alike: where the link stays up, it stays as `stay`
/// has it.
fn unnumbered_on(
    mut connected: Connected,
    xid: Option<NegotiatedParams>,
    ctx: &mut LinkContext,
    frame: &Frame,
    kind: Unnumbered,
    stay: impl FnOnce(Connected) -> Up,
) -> Transition {
    match kind {
        Unnumbered::Disc => {
            let (next, out) = connected.on_disc(ctx, frame);
            Transition::Disconnected(next, out)
        }
        Unnumbered::Frmr => Transition::Asked(connected.establish_again(ctx, ErrorCode::K)),
        Unnumbered::Dm => {
            let (next, out) = connected.on_peer_dm(ctx);
            Transition::Disconnected(next, out)
        }
        Unnumbered::Sabme if !ctx.version.speaks_v22() => {
            let (next, out) = connected.refuse_connection(ctx, frame);
            Transition::Disconnected(next, out)
        }
        Unnumbered::Sabm | Unnumbered::Sabme => {
            sabm_on(connected, xid, ctx, frame, kind.into(), stay)
        }
        Unnumbered::Xid if frame.command_response() == CommandResponse::Command => {
            // The peer's proposal on a live link, answered.
            let out = connected.on_xid_command(ctx, frame);
            Transition::Up(stay(connected), out)
        }
        // A UA on a link that is already the answer to a
        // request: error C, "unexpected UA in states 3, 4 or
        // 5", which is reported and nothing else.  A
        // packet-switched network duplicates and reorders,
        // so the link is not renumbered and no connection is
        // established that is established already -- acting
        // on the duplicate is what takes JNOS2 into the
        // firestorm its own lapb.c describes.  What a
        // repeated UA cannot show is a material difference,
        // since it says nothing but yes; the difference that
        // matters shows up as the first frame that will not
        // read at this modulus, which is error J.
        Unnumbered::Ua => Transition::Up(stay(connected), unexpected_ua()),
        _ => Transition::Up(stay(connected), WindowEffects::NONE),
    }
}

/// A SABM(E) of `kind` on a link that is up.  A copy of the one that
/// brought it up, which the medium can still deliver, is answered again
/// and the link stays as `stay` has it; any other starts
/// the link over, as 6.3.1 says.
fn sabm_on(
    mut connected: Connected,
    xid: Option<NegotiatedParams>,
    ctx: &mut LinkContext,
    frame: &Frame,
    kind: UnnumberedKind,
    stay: impl FnOnce(Connected) -> Up,
) -> Transition {
    if connected.repeats(kind) {
        connected.answer_again(ctx, frame);
        return Transition::Up(stay(connected), WindowEffects::NONE);
    }
    let (next, out) = connected.on_sabm_after(xid, ctx, frame);
    Transition::Up(Up::Connected(next), out)
}

/// Error C: an unexpected UA in states 3, 4 or 5, reported and
/// nothing else.
fn unexpected_ua() -> WindowEffects {
    WindowEffects {
        indications: vec![Indication::Error { code: ErrorCode::C }],
        ..WindowEffects::NONE
    }
}

/// An event a state has no answer for: the state stays as it is, and
/// a piece it was handed goes back to the caller.
fn unanswered(link: Link, event: Event) -> (Link, Effects) {
    match event {
        Event::DataRequest(pid, data) => (link, handed_back(pid, data).into()),
        _ => (link, Effects::EMPTY),
    }
}

/// A piece this state cannot take, handed back to the caller to offer
/// again: the link is not up, or its window is full or
/// the peer busy.
fn handed_back(pid: urf_protocol::ax25::Pid, data: Bytes) -> WindowEffects {
    WindowEffects {
        indications: vec![Indication::DataRequestRejected { pid, data }],
        ..WindowEffects::NONE
    }
}

/// A state's answer to T1 as the link: the state `again` wraps, or
/// disconnected.
fn retried<S>(retry: Retry<S>, again: fn(S) -> Link) -> (Link, Effects) {
    match retry {
        Retry::Again(next, out) => (again(next), out),
        Retry::GiveUp(next, out) => (Link::Disconnected(next), out),
    }
}

fn enquired(retry: Retry<TimerRecovery, WindowEffects>) -> Transition {
    match retry {
        Retry::Again(next, out) => Transition::Up(Up::TimerRecovery(next), out),
        Retry::GiveUp(next, out) => Transition::Disconnected(next, out),
    }
}

#[cfg(test)]
mod negotiating_tests;
#[cfg(test)]
mod opening_tests;
#[cfg(test)]
mod retry_tests;
#[cfg(test)]
mod settling_tests;
#[cfg(test)]
mod srej_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod ui_tests;

//! Runtime dispatch envelope for the AX.25 data-link state machine.
//!
//! The protocol crate's state types use the typestate pattern — each state is
//! a distinct Rust type with compile-time safe transitions.  This module wraps
//! them in a `Link` enum for runtime dispatch by the port thread.
//!
//! Design: [architecture](../../../docs/design/ax25-netrom-architecture.md)

use super::state::{
    AwaitingRelease, ConnectRequestResult, Connected, Dama, Disconnected, Effects, ErrorCode,
    Indication, LinkContext, Retry, RoundTrip, SabmSent, SabmeSent, TimerId, TimerRecovery, Timers,
    Windows, XidSent, XidSentT1Result,
};
use super::{CommandResponse, ControlField, Frame, SupervisoryKind, UnnumberedKind};
use bytes::Bytes;

/// The link a DAMA master stopped polling: it is gone, as one whose
/// peer fell silent through N2 tries is.
fn gone() -> (Link, Effects) {
    let effects = Effects {
        indications: vec![Indication::Error { code: ErrorCode::T }],
        ..Effects::EMPTY
    };
    (Link::Disconnected(Disconnected), effects)
}

/// What a connect request, or a negotiation that ended one way or
/// another, put on the air.
fn asked(result: ConnectRequestResult) -> (Link, Effects) {
    match result {
        ConnectRequestResult::Xid(next, out) => (Link::XidSent(next), out),
        ConnectRequestResult::Sabm(next, out) => (Link::SabmSent(next), out),
        ConnectRequestResult::Sabme(next, out) => (Link::SabmeSent(next), out),
    }
}

/// Runtime state of an AX.25 data link.
#[derive(strum::Display)]
pub enum Link {
    /// No link.
    Disconnected(Disconnected),
    /// Our XID sent, awaiting the peer's answer.
    XidSent(XidSent),
    /// Our SABM sent, awaiting UA.
    SabmSent(SabmSent),
    /// Our SABME sent, awaiting UA.
    SabmeSent(SabmeSent),
    /// Our DISC sent, awaiting UA.
    AwaitingRelease(AwaitingRelease),
    /// Connected.
    Connected(Connected),
    /// Connected, with the peer being asked to acknowledge.
    TimerRecovery(TimerRecovery),
}

/// Events that can be delivered to a data link.
#[derive(strum::Display)]
pub enum Event {
    /// Upper layer requests a connection.
    ConnectRequest,
    /// Upper layer requests disconnect.
    DisconnectRequest,
    /// Upper layer wants to send data with the given PID.
    DataRequest(super::Pid, Bytes),
    /// A frame was received from the radio port.
    FrameReceived(Frame),
    /// T1 timer expired.
    T1Expired,
    /// T2 timer expired (delayed acknowledgment).
    T2Expired,
    /// T3 timer expired (idle link supervision).
    T3Expired,
    /// The frame lifetime timer expired.
    LifetimeExpired,
    /// The port was polled by a DAMA master, on this link or on
    /// another of the port's links: what this one holds may go
    /// (ukza-aqi.23).
    Polled,
}

impl Link {
    /// The connected state: in Connected, or in recovery, which is
    /// Connected with the peer being asked; none in any other state.
    pub fn connected(&self) -> Option<&Connected> {
        match self {
            Self::Connected(connected) => Some(connected),
            Self::TimerRecovery(recovering) => Some(&recovering.inner),
            Self::Disconnected(_)
            | Self::XidSent(_)
            | Self::SabmSent(_)
            | Self::SabmeSent(_)
            | Self::AwaitingRelease(_) => None,
        }
    }

    /// The connected state, mutably: see [`Self::connected`].
    pub fn connected_mut(&mut self) -> Option<&mut Connected> {
        match self {
            Self::Connected(connected) => Some(connected),
            Self::TimerRecovery(recovering) => Some(&mut recovering.inner),
            Self::Disconnected(_)
            | Self::XidSent(_)
            | Self::SabmSent(_)
            | Self::SabmeSent(_)
            | Self::AwaitingRelease(_) => None,
        }
    }

    /// Drain the transmit window, returning all queued frames.
    ///
    /// A link that is not up has no window and nothing queued.
    pub fn take_frames(&mut self) -> Vec<Frame> {
        self.windows_mut()
            .map_or_else(Vec::new, |w| w.tx.take_frames())
    }

    /// I frames sent and not yet acknowledged by the peer, which a
    /// DISC would discard.
    ///
    /// A link that is not up has no window and nothing outstanding.
    pub fn outstanding(&self) -> u8 {
        self.windows().map_or(0, Windows::outstanding)
    }

    /// The windows of a link that has them, which is one that is up.
    ///
    /// Every other state is one where nothing has been sent that could
    /// be unacknowledged and nothing received that could be waiting.
    fn windows(&self) -> Option<&Windows> {
        match self {
            Self::Connected(s) => Some(&s.windows),
            Self::TimerRecovery(s) => Some(&s.inner.windows),
            Self::Disconnected(_)
            | Self::XidSent(_)
            | Self::SabmSent(_)
            | Self::SabmeSent(_)
            | Self::AwaitingRelease(_) => None,
        }
    }

    /// The windows of a link that has them, for writing.
    fn windows_mut(&mut self) -> Option<&mut Windows> {
        match self {
            Self::Connected(s) => Some(&mut s.windows),
            Self::TimerRecovery(s) => Some(&mut s.inner.windows),
            Self::Disconnected(_)
            | Self::XidSent(_)
            | Self::SabmSent(_)
            | Self::SabmeSent(_)
            | Self::AwaitingRelease(_) => None,
        }
    }

    /// Dispatch on a port that is a DAMA slave: the master says when
    /// the link may transmit (ukza-aqi.23).
    ///
    /// A link holds what it would send until the master polls it, on
    /// this link or another of the port's; the turn takes the answer
    /// first, then the data, then what the master has not
    /// acknowledged.  Its own T1 and T2 say nothing while a master
    /// polls, and T3 expiring means the master is gone.
    fn under_dama(self, ctx: &mut LinkContext, event: Event) -> (Link, Effects) {
        if matches!(&event, Event::FrameReceived(frame) if frame.from_dama_master())
            && ctx.dama == Dama::Slave
        {
            ctx.dama = Dama::UnderMaster { unanswered: 0 };
        }
        let Dama::UnderMaster { unanswered } = ctx.dama else {
            // No master has spoken on this link: standard AX.25, and a
            // poll heard elsewhere is not this link's business.
            return match event {
                Event::Polled => (self, Effects::EMPTY),
                event => self.dispatched(ctx, event),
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
            Event::T1Expired => return (self, Effects::EMPTY),
            // No master has polled for as long as a link may be idle:
            // it is gone, and the link with it.
            Event::T3Expired => return gone(),
            _ => {}
        }
        let (link, mut effects) = match event {
            // A master polled another link of the port: this one sends
            // what it holds, and its idle timer starts over, a master
            // having spoken.
            Event::Polled => (
                self,
                Effects {
                    timers: Timers::start(TimerId::T3, ctx.params.idle_timeout),
                    ..Effects::EMPTY
                },
            ),
            event => self.dispatch(ctx, event),
        };
        // T1 says nothing under a master, so nothing is timed for it.
        effects.round_trip = RoundTrip::None;
        let mut link = link;
        let Some(w) = link.windows_mut() else {
            // Not up: nothing is held, and what was composed in hand
            // goes as it is.
            return (link, effects);
        };
        // A frame composed in hand goes in the window with the rest:
        // under a master nothing leaves until the turn comes.
        for frame in std::mem::take(&mut effects.transmit) {
            w.tx.push(frame);
        }
        if !polled {
            // Whatever it would have said waits for the master's turn.
            // Nothing to transmit is not the same as nothing to send:
            // `Link::holding` is what says the window is owed one.
            return (link, effects);
        }
        let again =
            w.tx.resend_unacknowledged(ctx.local_id, ctx.remote_id, w.rx.vr());
        let acknowledged = w.tx.va() == w.tx.vs();
        w.tx.answer_first();
        let turn = w.tx.take_frames();
        if again > 0 {
            let unanswered = unanswered.saturating_add(1);
            ctx.dama = Dama::UnderMaster { unanswered };
            if unanswered >= ctx.params.max_retries {
                // The master is not hearing us and the link goes.  The
                // turn's frames go with it, but what the master sent
                // that the session has not taken is handed out rather
                // than dropped with the state (ukza-6tc.6).
                let undelivered = link.undelivered();
                let (next, mut end) = gone();
                end.indications.splice(..0, undelivered);
                return (next, end);
            }
        } else if acknowledged {
            ctx.dama = Dama::UnderMaster { unanswered: 0 };
        }
        effects.transmit = turn;
        (link, effects)
    }

    /// What a station with no link to the sender answers `frame` with.
    ///
    /// A SABM or SABME here is one the station will not take, and is
    /// refused the way the Disconnected state refuses; anything else
    /// gets the Disconnected state's own handling.  No machine is kept:
    /// the effects are the whole answer.
    pub fn answer_disconnected(ctx: &mut LinkContext, frame: Frame) -> Effects {
        if let ControlField::U {
            kind: UnnumberedKind::Sabm | UnnumberedKind::Sabme,
            ..
        } = frame.control
        {
            return Disconnected.refuse_connection(ctx, &frame).1;
        }
        Link::Disconnected(Disconnected)
            .handle(ctx, Event::FrameReceived(frame))
            .1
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
    /// are told apart here rather than in the effects (ukza-6tc.3).
    pub fn holding(&self) -> bool {
        self.windows().is_some_and(|w| w.tx.holding())
    }

    /// What the session has not taken, as the indications a teardown
    /// hands out.  Empty on a link that is not up.
    fn undelivered(&mut self) -> Vec<Indication> {
        match self {
            Self::Connected(s) => s.undelivered(),
            Self::TimerRecovery(s) => s.inner.undelivered(),
            _ => Vec::new(),
        }
    }

    /// Dispatch an event to the current state, returning the new state
    /// and any effects.  Each state answers for itself; an event a
    /// state has no answer for is [`unanswered`].
    fn dispatch(self, ctx: &mut LinkContext, event: Event) -> (Link, Effects) {
        match self {
            Link::Disconnected(s) => s.dispatch(ctx, event),
            Link::SabmSent(s) => s.dispatch(ctx, event),
            Link::SabmeSent(s) => s.dispatch(ctx, event),
            Link::XidSent(s) => s.dispatch(ctx, event),
            Link::AwaitingRelease(s) => s.dispatch(ctx, event),
            Link::Connected(s) => s.dispatch(ctx, event),
            Link::TimerRecovery(tr) => tr.dispatch(ctx, event),
        }
    }
}
impl Disconnected {
    fn dispatch(self, ctx: &mut LinkContext, event: Event) -> (Link, Effects) {
        let s = self;
        match event {
            Event::ConnectRequest => asked(s.on_connect_request(ctx)),
            Event::FrameReceived(frame) => match frame.control {
                ControlField::U {
                    kind: UnnumberedKind::Sabm,
                    ..
                } => {
                    let (next, out) = s.on_sabm(ctx, &frame);
                    (Link::Connected(next), out)
                }
                ControlField::U {
                    kind: UnnumberedKind::Sabme,
                    ..
                } if !ctx.version.speaks_v22() => {
                    let (next, out) = s.refuse_connection(ctx, &frame);
                    (Link::Disconnected(next), out)
                }
                ControlField::U {
                    kind: UnnumberedKind::Sabme,
                    ..
                } => {
                    let (next, out) = s.on_sabme(ctx, &frame);
                    (Link::Connected(next), out)
                }
                ControlField::U {
                    kind: UnnumberedKind::Ui,
                    ..
                } => {
                    let (next, out) = s.on_ui(ctx, &frame);
                    (Link::Disconnected(next), out)
                }
                ControlField::U {
                    kind: UnnumberedKind::Xid,
                    ..
                } if matches!(frame.command_response(), CommandResponse::Command) => {
                    let (next, out) = s.on_xid_command(ctx, &frame);
                    (Link::Disconnected(next), out)
                }
                ControlField::U {
                    kind: UnnumberedKind::Disc,
                    ..
                }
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

impl SabmSent {
    fn dispatch(self, ctx: &mut LinkContext, event: Event) -> (Link, Effects) {
        let s = self;
        match event {
            Event::FrameReceived(frame) => match frame.control {
                ControlField::U {
                    kind: UnnumberedKind::Ua,
                    ..
                } => {
                    let (next, out) = s.on_ua(ctx, &frame);
                    (Link::Connected(next), out)
                }
                // Both called at once, and asked for the same thing:
                // the request we answer is the link (6.3.6.2).
                ControlField::U {
                    kind: UnnumberedKind::Sabm,
                    ..
                } => {
                    let (next, out) = s.on_peer_same(ctx, &frame);
                    (Link::Connected(next), out)
                }
                // Different things: both ends start over (6.3.6.2).
                ControlField::U {
                    kind: UnnumberedKind::Sabme,
                    ..
                } => {
                    let (next, out) = s.on_peer_other(ctx, &frame);
                    (Link::Disconnected(next), out)
                }
                ControlField::U {
                    kind: UnnumberedKind::Dm,
                    ..
                } => {
                    let (next, out) = s.on_dm(ctx, &frame);
                    (Link::Disconnected(next), out)
                }
                // A peer refusing what it cannot read: the same answer
                // as DM, from an implementation that says it that way.
                ControlField::U {
                    kind: UnnumberedKind::Frmr,
                    ..
                } => {
                    let (next, out) = s.on_frmr(ctx, &frame);
                    (Link::Disconnected(next), out)
                }
                _ => (Link::SabmSent(s), Effects::EMPTY),
            },
            Event::T1Expired => retried(s.on_t1_expired(ctx), Link::SabmSent),
            event => unanswered(Link::SabmSent(s), event),
        }
    }
}

impl SabmeSent {
    fn dispatch(self, ctx: &mut LinkContext, event: Event) -> (Link, Effects) {
        let s = self;
        match event {
            Event::FrameReceived(frame) => match frame.control {
                ControlField::U {
                    kind: UnnumberedKind::Ua,
                    ..
                } => {
                    let (next, out) = s.on_ua(ctx, &frame);
                    (Link::Connected(next), out)
                }
                ControlField::U {
                    kind: UnnumberedKind::Sabme,
                    ..
                } => {
                    let (next, out) = s.on_peer_same(ctx, &frame);
                    (Link::Connected(next), out)
                }
                ControlField::U {
                    kind: UnnumberedKind::Sabm,
                    ..
                } => {
                    let (next, out) = s.on_peer_other(ctx, &frame);
                    (Link::Disconnected(next), out)
                }
                ControlField::U {
                    kind: UnnumberedKind::Dm,
                    ..
                } => {
                    let (next, out) = s.on_dm(ctx, &frame);
                    (Link::Disconnected(next), out)
                }
                ControlField::U {
                    kind: UnnumberedKind::Frmr,
                    ..
                } => {
                    let (next, out) = s.on_frmr(ctx, &frame);
                    (Link::Disconnected(next), out)
                }
                _ => (Link::SabmeSent(s), Effects::EMPTY),
            },
            Event::T1Expired => retried(s.on_t1_expired(ctx), Link::SabmeSent),
            event => unanswered(Link::SabmeSent(s), event),
        }
    }
}

impl XidSent {
    /// Negotiating, with nothing yet committed to.
    fn dispatch(self, ctx: &mut LinkContext, event: Event) -> (Link, Effects) {
        let s = self;
        match event {
            Event::FrameReceived(frame) => match frame.control {
                ControlField::U {
                    kind: UnnumberedKind::Xid,
                    ..
                } if matches!(frame.command_response(), CommandResponse::Response) => {
                    asked(s.on_xid_response(ctx, &frame))
                }
                // Both asked at once: the answer says what we would
                // bring, and ours is still out.
                ControlField::U {
                    kind: UnnumberedKind::Xid,
                    ..
                } => {
                    let out = s.on_xid_command(ctx, &frame);
                    (Link::XidSent(s), out)
                }
                ControlField::U {
                    kind: UnnumberedKind::Frmr,
                    ..
                } => asked(s.on_frmr(ctx, &frame)),
                ControlField::U {
                    kind: UnnumberedKind::Dm,
                    ..
                } => asked(s.on_dm(ctx, &frame)),
                // The peer opened a link while we were still asking.
                ControlField::U {
                    kind: UnnumberedKind::Sabm,
                    ..
                } => {
                    let (next, out) = s.on_peer_sabm(ctx, &frame);
                    (Link::Connected(next), out)
                }
                ControlField::U {
                    kind: UnnumberedKind::Sabme,
                    ..
                } if ctx.version.speaks_v22() => {
                    let (next, out) = s.on_peer_sabme(ctx, &frame);
                    (Link::Connected(next), out)
                }
                _ => (Link::XidSent(s), Effects::EMPTY),
            },
            Event::T1Expired => match s.on_t1_expired(ctx) {
                XidSentT1Result::Retry(next, out) => (Link::XidSent(next), out),
                XidSentT1Result::Asked(result) => asked(result),
                XidSentT1Result::GiveUp(next, out) => (Link::Disconnected(next), out),
            },
            event => unanswered(Link::XidSent(s), event),
        }
    }
}

impl AwaitingRelease {
    fn dispatch(self, ctx: &mut LinkContext, event: Event) -> (Link, Effects) {
        let s = self;
        match event {
            Event::FrameReceived(frame) => match frame.control {
                ControlField::U {
                    kind: UnnumberedKind::Ua,
                    ..
                } => {
                    let (next, out) = s.on_ua(ctx, &frame);
                    (Link::Disconnected(next), out)
                }
                ControlField::U {
                    kind: UnnumberedKind::Dm,
                    ..
                } => {
                    let (next, out) = s.on_dm(ctx, &frame);
                    (Link::Disconnected(next), out)
                }
                _ => (Link::AwaitingRelease(s), Effects::EMPTY),
            },
            Event::T1Expired => retried(s.on_t1_expired(ctx), Link::AwaitingRelease),
            event => unanswered(Link::AwaitingRelease(s), event),
        }
    }
}

impl Connected {
    fn dispatch(self, ctx: &mut LinkContext, event: Event) -> (Link, Effects) {
        let mut s = self;
        match event {
            Event::FrameReceived(frame) => match frame.control {
                ControlField::I { .. } => {
                    let out = s.on_i_frame(ctx, &frame);
                    (Link::Connected(s), out)
                }
                ControlField::S { .. } => {
                    let out = s.on_s_frame(ctx, &frame);
                    (Link::Connected(s), out)
                }
                ControlField::U {
                    kind: UnnumberedKind::Disc,
                    ..
                } => {
                    let (next, out) = s.on_disc(ctx, &frame);
                    (Link::Disconnected(next), out)
                }
                ControlField::U {
                    kind: UnnumberedKind::Dm,
                    ..
                } => {
                    let (next, out) = s.on_peer_dm(ctx);
                    (Link::Disconnected(next), out)
                }
                ControlField::U {
                    kind: UnnumberedKind::Sabme,
                    ..
                } if !ctx.version.speaks_v22() => {
                    let (next, out) = s.refuse_connection(ctx, &frame);
                    (Link::Disconnected(next), out)
                }
                ControlField::U {
                    kind: kind @ (UnnumberedKind::Sabm | UnnumberedKind::Sabme),
                    ..
                } => sabm_on(s, ctx, &frame, kind, Link::Connected),
                ControlField::U {
                    kind: UnnumberedKind::Xid,
                    ..
                } if frame.command_response() == CommandResponse::Command => {
                    // The peer's proposal on a live link, answered.
                    // Nothing of ours is ever out here: 6.3.2 has
                    // the negotiation happen before the connection
                    // is made, and XidSent is where it happens.
                    let out = s.on_xid_command(ctx, &frame);
                    (Link::Connected(s), out)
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
                ControlField::U {
                    kind: UnnumberedKind::Ua,
                    ..
                } => (Link::Connected(s), unexpected_ua()),
                _ => (Link::Connected(s), Effects::EMPTY),
            },
            Event::DataRequest(pid, data) => match s.on_data_request(ctx, pid, data) {
                Ok(out) => (Link::Connected(s), out),
                Err(data) => (Link::Connected(s), handed_back(pid, data)),
            },
            Event::DisconnectRequest => {
                let (next, out) = s.on_disconnect_request(ctx);
                (Link::AwaitingRelease(next), out)
            }
            // T1 on a live link is an unanswered I-frame or poll:
            // recovery.  There is no other kind here, the negotiation
            // being over before the link was made.
            Event::T1Expired => {
                let tr = TimerRecovery { inner: s };
                retried(tr.on_first_t1_expired(ctx), Link::TimerRecovery)
            }
            Event::T2Expired => {
                let out = s.on_t2_expired(ctx);
                (Link::Connected(s), out)
            }
            Event::LifetimeExpired => {
                let out = s.on_lifetime_expired(ctx);
                (Link::Connected(s), out)
            }
            Event::T3Expired => {
                let (tr, out) = s.on_t3_expired(ctx);
                (Link::TimerRecovery(tr), out)
            }
            Event::ConnectRequest | Event::Polled => (Link::Connected(s), Effects::EMPTY),
        }
    }
}

impl TimerRecovery {
    fn dispatch(self, ctx: &mut LinkContext, event: Event) -> (Link, Effects) {
        let mut tr = self;
        match event {
            Event::FrameReceived(frame) => match frame.control {
                ControlField::I { .. } => {
                    let out = tr.on_i_frame(ctx, &frame);
                    (Link::TimerRecovery(tr), out)
                }
                ControlField::S { poll_final, .. }
                    if poll_final.is_set()
                        && frame.command_response() == CommandResponse::Response =>
                {
                    // F=1 response — recovery complete.
                    let (connected, out) = tr.on_final_response(ctx, &frame);
                    (Link::Connected(connected), out)
                }
                ControlField::S { .. } => {
                    // Any other S-frame during recovery: process the
                    // ack, and answer it if it is the peer's enquiry.
                    let out = tr.on_s_frame(ctx, &frame);
                    (Link::TimerRecovery(tr), out)
                }
                ControlField::U {
                    kind: UnnumberedKind::Disc,
                    ..
                } => {
                    let (next, out) = tr.inner.on_disc(ctx, &frame);
                    (Link::Disconnected(next), out)
                }
                ControlField::U {
                    kind: UnnumberedKind::Dm,
                    ..
                } => {
                    let (next, out) = tr.inner.on_peer_dm(ctx);
                    (Link::Disconnected(next), out)
                }
                ControlField::U {
                    kind: UnnumberedKind::Sabme,
                    ..
                } if !ctx.version.speaks_v22() => {
                    let (next, out) = tr.inner.refuse_connection(ctx, &frame);
                    (Link::Disconnected(next), out)
                }
                // A reset while recovering is a reset, unless it is a
                // copy of the SABM(E) that brought the link up.
                ControlField::U {
                    kind: kind @ (UnnumberedKind::Sabm | UnnumberedKind::Sabme),
                    ..
                } => sabm_on(tr.inner, ctx, &frame, kind, recovering),
                // XID is answered while recovering as when connected.
                ControlField::U {
                    kind: UnnumberedKind::Xid,
                    ..
                } => {
                    let out = tr.inner.on_xid_command(ctx, &frame);
                    (Link::TimerRecovery(tr), out)
                }
                // As in Connected, and state 4 is named in the same
                // error: reported, and nothing acted on.
                ControlField::U {
                    kind: UnnumberedKind::Ua,
                    ..
                } => (Link::TimerRecovery(tr), unexpected_ua()),
                _ => (Link::TimerRecovery(tr), Effects::EMPTY),
            },
            // A session that hangs up while the link is recovering
            // still hangs up: DISC goes as from Connected.
            Event::DisconnectRequest => {
                let (next, out) = tr.inner.on_disconnect_request(ctx);
                (Link::AwaitingRelease(next), out)
            }
            Event::T1Expired => retried(tr.on_t1_expired(ctx), Link::TimerRecovery),
            Event::LifetimeExpired => {
                let out = tr.inner.on_lifetime_expired(ctx);
                (Link::TimerRecovery(tr), out)
            }
            event => unanswered(Link::TimerRecovery(tr), event),
        }
    }
}

/// A link in timer recovery, as it was.
fn recovering(inner: Connected) -> Link {
    Link::TimerRecovery(TimerRecovery { inner })
}

/// A SABM(E) of `kind` on a link that is up.  A copy of the one that
/// brought it up, which the medium can still deliver, is answered again
/// and the link stays as `stay` has it (ukza-831.49); any other starts
/// the link over, as 6.3.1 says.
fn sabm_on(
    mut connected: Connected,
    ctx: &mut LinkContext,
    frame: &Frame,
    kind: UnnumberedKind,
    stay: fn(Connected) -> Link,
) -> (Link, Effects) {
    if connected.repeats(kind) {
        let out = connected.answer_again(ctx, frame);
        return (stay(connected), out);
    }
    let reset = connected.on_sabm_while_connected(ctx, frame);
    let (next, out) = crate::ax25::state::answering(reset, ctx, ctx.params.modulus);
    (Link::Connected(next), out)
}

/// Error C: an unexpected UA in states 3, 4 or 5, reported and
/// nothing else.
fn unexpected_ua() -> Effects {
    Effects {
        indications: vec![Indication::Error { code: ErrorCode::C }],
        ..Effects::EMPTY
    }
}

/// An event a state has no answer for: the state stays as it is, and
/// a piece it was handed goes back to the caller.
fn unanswered(link: Link, event: Event) -> (Link, Effects) {
    match event {
        Event::DataRequest(pid, data) => (link, handed_back(pid, data)),
        _ => (link, Effects::EMPTY),
    }
}

/// A piece this state cannot take, handed back to the caller to offer
/// again: the link is not up or is recovering, or its window is full or
/// the peer busy.
fn handed_back(pid: super::Pid, data: Bytes) -> Effects {
    Effects {
        indications: vec![Indication::DataRequestRejected { pid, data }],
        ..Effects::EMPTY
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

#[cfg(test)]
mod tests;

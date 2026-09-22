//! Runtime dispatch envelope for the AX.25 data-link state machine.
//!
//! The protocol crate's state types use the typestate pattern — each state is
//! a distinct Rust type with compile-time safe transitions.  This module wraps
//! them in a `Link` enum for runtime dispatch by the port thread.
//!
//! Design: [architecture](../../../docs/design/ax25-netrom-architecture.md)

use std::fmt;

use super::state::{
    AwaitingRelease, ConnectRequestResult, Connected, Dama, Disconnected, Effects, ErrorCode,
    Indication, LinkContext, Retry, RoundTrip, SabmSent, SabmeSent, TimerControl, TimerId,
    TimerRecovery, Timers, Windows, XidSent, XidSentT1Result,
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

impl fmt::Display for Link {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Disconnected(_) => f.write_str("Disconnected"),
            Self::XidSent(_) => f.write_str("XidSent"),
            Self::SabmSent(_) => f.write_str("SabmSent"),
            Self::SabmeSent(_) => f.write_str("SabmeSent"),
            Self::AwaitingRelease(_) => f.write_str("AwaitingRelease"),
            Self::Connected(_) => f.write_str("Connected"),
            Self::TimerRecovery(_) => f.write_str("TimerRecovery"),
        }
    }
}

impl fmt::Display for Event {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ConnectRequest => f.write_str("ConnectRequest"),
            Self::DisconnectRequest => f.write_str("DisconnectRequest"),
            Self::DataRequest(..) => f.write_str("DataRequest"),
            Self::FrameReceived(_) => f.write_str("FrameReceived"),
            Self::T1Expired => f.write_str("T1Expired"),
            Self::T2Expired => f.write_str("T2Expired"),
            Self::T3Expired => f.write_str("T3Expired"),
            Self::LifetimeExpired => f.write_str("LifetimeExpired"),
            Self::Polled => f.write_str("Polled"),
        }
    }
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
                    timers: Timers::One(TimerControl::Start(TimerId::T3, ctx.params.idle_timeout)),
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
    /// state has no answer for leaves it as it is.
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
            _ => (Link::Disconnected(s), Effects::EMPTY),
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
            _ => (Link::SabmSent(s), Effects::EMPTY),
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
            _ => (Link::SabmeSent(s), Effects::EMPTY),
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
            _ => (Link::XidSent(s), Effects::EMPTY),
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
            _ => (Link::AwaitingRelease(s), Effects::EMPTY),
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
                    kind: UnnumberedKind::Sabm | UnnumberedKind::Sabme,
                    ..
                } => {
                    let (next, out) = s.on_sabm_while_connected(ctx, &frame);
                    (Link::Connected(next), out)
                }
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
                Err(data) => (
                    Link::Connected(s),
                    Effects {
                        indications: vec![Indication::DataRequestRejected { pid, data }],
                        ..Effects::EMPTY
                    },
                ),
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
                    let out = tr.inner.on_s_frame(ctx, &frame);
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
                // A reset while recovering is a reset.
                ControlField::U {
                    kind: UnnumberedKind::Sabm | UnnumberedKind::Sabme,
                    ..
                } => {
                    let (next, out) = tr.inner.on_sabm_while_connected(ctx, &frame);
                    (Link::Connected(next), out)
                }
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
            _ => (Link::TimerRecovery(tr), Effects::EMPTY),
        }
    }
}

/// Error C: an unexpected UA in states 3, 4 or 5, reported and
/// nothing else.
fn unexpected_ua() -> Effects {
    Effects {
        indications: vec![Indication::Error { code: ErrorCode::C }],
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
mod tests {
    use std::num::NonZeroU32;
    use std::time::Duration;

    use super::super::Modulus;
    use super::super::state::{
        Effects, Indication, NegotiatedParams, RoundTrip, TimerControl, TimerId, Timers, Version,
    };
    use super::super::{
        ControlField, Final, Poll, PollFinal, Seq, SupervisoryKind, UnnumberedKind,
    };
    use super::*;
    use crate::station;

    // Test station IDs: peer sends to us.
    const LOCAL: &str = "NJ7P";
    const REMOTE: &str = "N7LEM";

    fn local_id() -> station::Id {
        station::Id::try_from(LOCAL).unwrap()
    }
    fn remote_id() -> station::Id {
        station::Id::try_from(REMOTE).unwrap()
    }

    /// Build a command U-frame from the remote peer to us.
    fn inbound_command(kind: UnnumberedKind) -> Frame {
        Frame::command_u(local_id(), remote_id(), kind, Poll::Poll)
    }

    /// Build a response U-frame from the remote peer to us.
    fn inbound_response(kind: UnnumberedKind, f: Final) -> Frame {
        Frame::response_u(local_id(), remote_id(), kind, f)
    }

    fn test_ctx() -> LinkContext {
        LinkContext::new(
            local_id(),
            remote_id(),
            NegotiatedParams::v2_0_defaults(),
            NonZeroU32::new(1200).unwrap(),
        )
    }

    /// A peer's XID response agreeing to everything we can do, which
    /// is what takes a call from XidSent to SabmeSent.
    fn xid_response(ctx: &LinkContext) -> Frame {
        let peer = super::super::xid::XidParams::capabilities(&ctx.params, true);
        let mut frame =
            Frame::response_u(local_id(), remote_id(), UnnumberedKind::Xid, Final::Final);
        frame.info = Bytes::from(peer.encode());
        frame
    }

    fn ua_response() -> Frame {
        inbound_response(UnnumberedKind::Ua, Final::Final)
    }

    fn disc_command() -> Frame {
        inbound_command(UnnumberedKind::Disc)
    }

    #[test]
    fn lifecycle_connect_send_disconnect() {
        let mut ctx = test_ctx();

        // 1. Start disconnected.
        let link = Link::Disconnected(Disconnected);

        // 2. Connect request → XidSent: negotiation comes first.
        let (link, effects) = link.handle(&mut ctx, Event::ConnectRequest);
        assert!(matches!(link, Link::XidSent(_)));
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

        // 2a. The answer says modulo 128, so the SABME follows it.
        let answer = xid_response(&ctx);
        let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(answer));
        assert!(matches!(link, Link::SabmeSent(_)));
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
            Timers::One(TimerControl::Start(TimerId::T1, ctx.timing.t1()))
        );

        // 3. UA received → Connected, and the link is up: there is
        // nothing left to ask, the negotiation being over.
        let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(ua_response()));
        assert!(matches!(link, Link::Connected(_)));
        assert!(effects.transmit.is_empty());
        assert_eq!(effects.indications, vec![Indication::ConnectConfirm]);

        // 4. Send data → I-frame transmitted via tx_window.
        let (link, effects) = link.handle(
            &mut ctx,
            Event::DataRequest(super::super::Pid::NoLayer3, Bytes::from_static(b"hello")),
        );
        assert!(matches!(link, Link::Connected(_)));
        let frames = effects.transmit;
        assert_eq!(frames.len(), 1);
        let frame = &frames[0];
        assert!(matches!(
            frame.control,
            ControlField::I {
                poll: Poll::NoPoll,
                ..
            }
        ));

        // 5. DISC received → Disconnected, UA sent.
        let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(disc_command()));
        assert!(matches!(link, Link::Disconnected(_)));
        let [ref frame] = effects.transmit[..] else {
            panic!("expected Send");
        };
        assert_eq!(
            frame.control,
            ControlField::U {
                kind: UnnumberedKind::Ua,
                poll_final: PollFinal::Final(Final::Final),
            }
        );
        assert!(matches!(
            effects.indications[..],
            [Indication::Disconnect { .. }]
        ));

        // Verify final state.
        assert!(matches!(link, Link::Disconnected(_)));
    }

    // --- Helpers ---

    fn sabm_command() -> Frame {
        inbound_command(UnnumberedKind::Sabm)
    }

    /// Drive link from Disconnected to Connected (v2.0 mode, no XID).
    fn connected_link(ctx: &mut LinkContext) -> Link {
        ctx.params.modulus = super::super::Modulus::Mod8;
        let link = Link::Disconnected(Disconnected);
        let (link, _effects) = link.handle(ctx, Event::ConnectRequest);
        // The XID draws a DM, so the v2.0 connection is asked for.
        let dm = Frame::response_u(
            station::Id::try_from("NJ7P").unwrap(),
            station::Id::try_from("N7LEM").unwrap(),
            UnnumberedKind::Dm,
            Final::Final,
        );
        let (link, _effects) = link.handle(ctx, Event::FrameReceived(dm));
        // Now in SabmSent.  UA → Connected with v2.0 params.
        let (link, effects) = link.handle(ctx, Event::FrameReceived(ua_response()));
        assert!(matches!(link, Link::Connected(_)));
        // v2.0: ConnectConfirm emitted immediately (no XID).
        assert_eq!(effects.indications, vec![Indication::ConnectConfirm]);
        link
    }

    // --- What XID has no field for is the station's own (ukza-buu) ---

    /// T2 and T3 as a port might configure them: neither is v2.0's.
    const OWN_T2: Duration = Duration::from_millis(700);
    const OWN_T3: Duration = Duration::from_secs(45);

    fn with_own_timers(mut ctx: LinkContext) -> LinkContext {
        ctx.params.resp_delay = OWN_T2;
        ctx.params.idle_timeout = OWN_T3;
        ctx
    }

    fn own_timers(ctx: &LinkContext) -> (Duration, Duration) {
        (ctx.params.resp_delay, ctx.params.idle_timeout)
    }

    #[test]
    fn an_xid_answer_leaves_this_stations_t2_and_t3() {
        let mut ctx = with_own_timers(test_ctx());
        let (link, _effects) =
            Link::Disconnected(Disconnected).handle(&mut ctx, Event::ConnectRequest);
        let answer = xid_response(&ctx);

        let (link, _effects) = link.handle(&mut ctx, Event::FrameReceived(answer));

        assert!(matches!(link, Link::SabmeSent(_)), "{link}");
        assert_eq!(own_timers(&ctx), (OWN_T2, OWN_T3));
    }

    #[test]
    fn a_peer_that_does_no_xid_leaves_this_stations_t2_and_t3_and_the_default_set_stands() {
        let mut ctx = with_own_timers(test_ctx());
        let (link, _effects) =
            Link::Disconnected(Disconnected).handle(&mut ctx, Event::ConnectRequest);
        let dm = inbound_response(UnnumberedKind::Dm, Final::Final);

        let (link, _effects) = link.handle(&mut ctx, Event::FrameReceived(dm));

        assert!(matches!(link, Link::SabmSent(_)), "{link}");
        assert_eq!(own_timers(&ctx), (OWN_T2, OWN_T3));
        assert_eq!(
            (ctx.params.window_size.get(), ctx.params.max_info_len),
            (4, 256)
        );
    }

    #[test]
    fn a_peers_xid_on_a_link_that_is_up_leaves_this_stations_t2_and_t3() {
        let mut ctx = test_ctx();
        let link = connected_link(&mut ctx);
        ctx = with_own_timers(ctx);
        let peer = super::super::xid::XidParams::capabilities(&ctx.params, false);
        let mut xid = inbound_command(UnnumberedKind::Xid);
        xid.info = Bytes::from(peer.encode());

        let (link, _effects) = link.handle(&mut ctx, Event::FrameReceived(xid));

        assert!(matches!(link, Link::Connected(_)), "{link}");
        assert_eq!(own_timers(&ctx), (OWN_T2, OWN_T3));
    }

    #[test]
    fn a_peers_xid_on_a_link_that_is_up_leaves_the_sequence_numbers_alone() {
        // Applying negotiated parameters builds new windows, which
        // starts V(S) and V(R) over.  That is right for a link coming
        // up and wrong for one that is up: the peer goes on numbering
        // from where it was, and a receiver that has started over
        // rejects everything it is then sent (ukza-6tc.4).  The guard
        // that was here asked only whether our own frames were
        // acknowledged, which says nothing about what we have
        // received.
        let mut ctx = test_ctx();
        let link = connected_link(&mut ctx);
        let i_frame = Frame::command_i(
            local_id(),
            remote_id(),
            Seq::zero(Modulus::Mod8),
            Seq::zero(Modulus::Mod8),
            Poll::NoPoll,
            super::super::Pid::NoLayer3,
            Bytes::from_static(b"one"),
        );
        let (mut link, _effects) = link.handle(&mut ctx, Event::FrameReceived(i_frame));
        let Link::Connected(ref mut connected) = link else {
            panic!("expected Connected, got {link}");
        };
        let _ = connected.take_rx_data(&ctx).expect("the peer's frame");

        let peer = super::super::xid::XidParams::capabilities(&ctx.params, false);
        let mut xid = inbound_command(UnnumberedKind::Xid);
        xid.info = Bytes::from(peer.encode());
        let (link, _effects) = link.handle(&mut ctx, Event::FrameReceived(xid));

        // What we owe still names the frame we have: N(R) is 1.
        let (_link, effects) = link.handle(&mut ctx, Event::T2Expired);
        let frames = effects.transmit;
        assert_eq!(frames.len(), 1, "one acknowledgment: {frames:?}");
        let ControlField::S {
            kind: SupervisoryKind::Rr,
            nr,
            ..
        } = frames[0].control
        else {
            panic!("expected an RR, got {:?}", frames[0].control);
        };
        assert_eq!(
            nr,
            Seq::new(1, Modulus::Mod8).unwrap(),
            "the acknowledgment names what was received, which the XID did not undo"
        );
    }

    // --- The frame lifetime guard (ukza-ekp) ---

    /// A peer's RR acknowledging up to `nr`.
    fn rr(nr: u8) -> Frame {
        Frame::response_s(
            local_id(),
            remote_id(),
            SupervisoryKind::Rr,
            Seq::new(nr, Modulus::Mod8).unwrap(),
            Final::NotFinal,
        )
    }

    fn send(link: Link, ctx: &mut LinkContext) -> (Link, Effects) {
        let data = Event::DataRequest(super::super::Pid::NoLayer3, Bytes::from_static(b"line"));
        link.handle(ctx, data)
    }

    fn refused(effects: &Effects) -> bool {
        matches!(
            effects.indications[..],
            [Indication::DataRequestRejected { .. }]
        )
    }

    // --- T1 adapted to the round trips the link measures (ukza-1nl.10) ---

    fn rej(nr: u8) -> Frame {
        Frame::response_s(
            local_id(),
            remote_id(),
            SupervisoryKind::Rej,
            Seq::new(nr, Modulus::Mod8).unwrap(),
            Final::NotFinal,
        )
    }

    fn rr_final(nr: u8) -> Frame {
        Frame::response_s(
            local_id(),
            remote_id(),
            SupervisoryKind::Rr,
            Seq::new(nr, Modulus::Mod8).unwrap(),
            Final::Final,
        )
    }

    /// The first frame out starts T1 and the timing; its
    /// acknowledgment is the sample.  A frame sent while one is being
    /// timed joins it, and an acknowledgment of the later one alone
    /// is no sample: it was sent after the timing began.
    #[test]
    fn a_fresh_frames_round_trip_is_measured_by_its_acknowledgment() {
        let mut ctx = test_ctx();
        let link = connected_link(&mut ctx);

        let (link, effects) = send(link, &mut ctx);
        assert_eq!(effects.round_trip, RoundTrip::Begin);
        let (link, effects) = send(link, &mut ctx);
        assert_eq!(effects.round_trip, RoundTrip::None);

        let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(rr(1)));
        assert_eq!(
            effects.round_trip,
            RoundTrip::End {
                allowance: Duration::ZERO
            }
        );
        let (_link, effects) = link.handle(&mut ctx, Event::FrameReceived(rr(2)));
        assert_eq!(effects.round_trip, RoundTrip::None);
    }

    /// Karn's rule: a frame sent again is acknowledged once, and the
    /// acknowledgment could be for either copy.
    #[test]
    fn a_frame_sent_again_measures_nothing() {
        let mut ctx = test_ctx();
        let link = connected_link(&mut ctx);
        let (link, _effects) = send(link, &mut ctx);

        let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(rej(0)));
        assert_eq!(effects.round_trip, RoundTrip::Discard);
        let (_link, effects) = link.handle(&mut ctx, Event::FrameReceived(rr(1)));
        assert_eq!(effects.round_trip, RoundTrip::None);
    }

    /// An idle link's enquiry is timed too, and what it measures is
    /// short of what a data frame's acknowledgment would: 276 octets
    /// each way at 1200 baud, and the 500 ms the link allows a peer to
    /// answer data.
    #[test]
    fn an_enquiry_measures_the_channel_and_allows_for_a_data_frame() {
        let mut ctx = test_ctx();
        let link = connected_link(&mut ctx);

        let (link, effects) = link.handle(&mut ctx, Event::T3Expired);
        assert_eq!(effects.round_trip, RoundTrip::Begin);
        let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(rr_final(0)));
        assert!(matches!(link, Link::Connected(_)), "{link}");
        assert_eq!(
            effects.round_trip,
            RoundTrip::End {
                allowance: Duration::from_millis(4180)
            }
        );
    }

    /// The enquiry T1 running out sends is a fresh command and is
    /// timed; the next T1 sends it again, and an answer could be to
    /// either.
    #[test]
    fn an_enquiry_asked_again_measures_nothing() {
        let mut ctx = test_ctx();
        let link = connected_link(&mut ctx);
        let (link, _effects) = send(link, &mut ctx);

        let (link, effects) = link.handle(&mut ctx, Event::T1Expired);
        assert_eq!(effects.round_trip, RoundTrip::Begin);
        let (link, effects) = link.handle(&mut ctx, Event::T1Expired);
        assert_eq!(effects.round_trip, RoundTrip::Discard);
        let (_link, effects) = link.handle(&mut ctx, Event::FrameReceived(rr_final(0)));
        assert_eq!(effects.round_trip, RoundTrip::None);
    }

    #[test]
    fn the_first_frame_on_a_port_with_a_frame_lifetime_starts_its_timer() {
        let lifetime = Duration::from_millis(200);
        let mut ctx = test_ctx().with_frame_lifetime(lifetime);
        let link = connected_link(&mut ctx);

        let (link, effects) = send(link, &mut ctx);
        assert_eq!(
            effects.timers,
            Timers::Two(
                TimerControl::Start(TimerId::T1, ctx.timing.t1()),
                TimerControl::Start(TimerId::Lifetime, lifetime),
            )
        );
        let (_, effects) = send(link, &mut ctx);
        assert_eq!(effects.timers, Timers::None, "running already");
    }

    #[test]
    fn a_new_frame_waits_while_those_acknowledged_within_a_lifetime_would_wrap_the_window() {
        // Mod 8, window 4.  Seven acknowledged within a lifetime and
        // one more new frame make eight: a stale RR from the first of
        // them could then fall inside the window, so the frame waits
        // until two epochs have forgotten them.
        let lifetime = Duration::from_millis(200);
        let mut ctx = test_ctx().with_frame_lifetime(lifetime);
        let mut link = connected_link(&mut ctx);
        for _ in 0..4 {
            let (next, effects) = send(link, &mut ctx);
            assert!(!refused(&effects));
            link = next;
        }
        let (mut link, _effects) = link.handle(&mut ctx, Event::FrameReceived(rr(4)));
        for _ in 0..3 {
            let (next, effects) = send(link, &mut ctx);
            assert!(!refused(&effects));
            link = next;
        }
        let (link, _effects) = link.handle(&mut ctx, Event::FrameReceived(rr(7)));

        let (link, effects) = send(link, &mut ctx);
        assert!(
            refused(&effects),
            "0 outstanding + 1 + 7 acknowledged is the modulus"
        );

        let (link, effects) = link.handle(&mut ctx, Event::LifetimeExpired);
        assert_eq!(
            effects.timers,
            Timers::One(TimerControl::Start(TimerId::Lifetime, lifetime))
        );
        let (link, effects) = send(link, &mut ctx);
        assert!(
            refused(&effects),
            "one epoch on, the seven are still counted"
        );

        let (link, effects) = link.handle(&mut ctx, Event::LifetimeExpired);
        assert_eq!(
            effects.timers,
            Timers::None,
            "nothing outstanding or counted"
        );
        let (_, effects) = send(link, &mut ctx);
        assert!(!refused(&effects), "two epochs on, they are forgotten");
    }

    #[test]
    fn the_lifetime_timer_runs_on_while_a_frame_is_outstanding() {
        // An acknowledgment can only come for a frame that is out, so
        // the timer that forgets it must still be running when it does.
        let lifetime = Duration::from_millis(200);
        let mut ctx = test_ctx().with_frame_lifetime(lifetime);
        let link = connected_link(&mut ctx);
        let (link, _) = send(link, &mut ctx);
        let restart = Timers::One(TimerControl::Start(TimerId::Lifetime, lifetime));

        let (link, effects) = link.handle(&mut ctx, Event::LifetimeExpired);
        assert_eq!(effects.timers, restart);
        let (link, effects) = link.handle(&mut ctx, Event::LifetimeExpired);
        assert_eq!(effects.timers, restart);

        let (link, _effects) = link.handle(&mut ctx, Event::FrameReceived(rr(1)));
        let (link, effects) = link.handle(&mut ctx, Event::LifetimeExpired);
        assert_eq!(
            effects.timers, restart,
            "the acknowledgment is counted a lifetime more"
        );
        let (_, effects) = link.handle(&mut ctx, Event::LifetimeExpired);
        assert_eq!(effects.timers, Timers::None);
    }

    #[test]
    fn without_a_frame_lifetime_nothing_waits_for_acknowledgments_to_age() {
        let mut ctx = test_ctx();
        let mut link = connected_link(&mut ctx);
        for _ in 0..4 {
            link = send(link, &mut ctx).0;
        }
        let (mut link, _effects) = link.handle(&mut ctx, Event::FrameReceived(rr(4)));
        for _ in 0..3 {
            link = send(link, &mut ctx).0;
        }
        let (link, _effects) = link.handle(&mut ctx, Event::FrameReceived(rr(7)));

        let (_, effects) = send(link, &mut ctx);
        assert!(!refused(&effects));
        assert_eq!(
            effects.timers,
            Timers::One(TimerControl::Start(TimerId::T1, ctx.timing.t1()))
        );
    }

    // --- SabmeSent: T1 expired → retry ---

    #[test]
    fn a_t1_with_the_sabme_out_asks_again() {
        let mut ctx = test_ctx();
        ctx.version = Version::V20Plus;
        let link = Link::Disconnected(Disconnected);
        let (link, _effects) = link.handle(&mut ctx, Event::ConnectRequest);
        assert!(matches!(link, Link::SabmeSent(_)));

        // T1 expired with retries remaining → the SABME again.
        let (link, effects) = link.handle(&mut ctx, Event::T1Expired);
        assert!(matches!(link, Link::SabmeSent(_)));
        let [ref frame] = effects.transmit[..] else {
            panic!("expected Send");
        };
        // Retransmits the SABME.
        assert!(matches!(
            frame.control,
            ControlField::U {
                kind: UnnumberedKind::Sabme | UnnumberedKind::Sabm,
                poll_final: PollFinal::Poll(Poll::Poll),
            }
        ));
        assert_eq!(
            effects.timers,
            Timers::One(TimerControl::Start(TimerId::T1, ctx.timing.t1()))
        );
    }

    // --- AwaitingRelease: T1 expired → retry ---

    #[test]
    fn awaiting_release_t1_expired_retry() {
        let mut ctx = test_ctx();
        let link = connected_link(&mut ctx);

        // Disconnect → AwaitingRelease.
        let (link, _effects) = link.handle(&mut ctx, Event::DisconnectRequest);
        assert!(matches!(link, Link::AwaitingRelease(_)));

        // T1 expired → retry, stays in AwaitingRelease.
        let (link, effects) = link.handle(&mut ctx, Event::T1Expired);
        assert!(matches!(link, Link::AwaitingRelease(_)));
        let [ref frame] = effects.transmit[..] else {
            panic!("expected Send");
        };
        assert_eq!(
            frame.control,
            ControlField::U {
                kind: UnnumberedKind::Disc,
                poll_final: PollFinal::Poll(Poll::Poll),
            }
        );
        assert_eq!(
            effects.timers,
            Timers::One(TimerControl::Start(TimerId::T1, ctx.timing.t1()))
        );
    }

    // --- Connected: T1 expired → TimerRecovery ---

    #[test]
    fn connected_t1_expired_enters_timer_recovery() {
        let mut ctx = test_ctx();
        let link = connected_link(&mut ctx);

        // T1 expired in Connected → enters TimerRecovery.
        let (link, effects) = link.handle(&mut ctx, Event::T1Expired);
        assert!(matches!(link, Link::TimerRecovery(_)));
        // Enquiry RR P=1 sent.
        let [ref frame] = effects.transmit[..] else {
            panic!("expected Send");
        };
        assert!(matches!(
            frame.control,
            ControlField::S {
                kind: SupervisoryKind::Rr,
                poll_final: PollFinal::Poll(Poll::Poll),
                ..
            }
        ));
        assert_eq!(
            effects.timers,
            Timers::One(TimerControl::Start(TimerId::T1, ctx.timing.t1()))
        );
    }

    // --- Connected: T2 expired → sends RR if ack pending ---

    #[test]
    fn connected_t2_expired_sends_rr_when_ack_pending() {
        let mut ctx = test_ctx();
        let link = connected_link(&mut ctx);

        // Receive an I-frame to set ack_pending = true.
        let i_frame = Frame::command_i(
            station::Id::try_from("NJ7P").unwrap(),
            station::Id::try_from("N7LEM").unwrap(),
            super::super::Seq::zero(super::super::Modulus::Mod8),
            super::super::Seq::zero(super::super::Modulus::Mod8),
            Poll::NoPoll,
            super::super::Pid::NoLayer3,
            Bytes::from_static(b"data"),
        );
        let (mut link, _effects) = link.handle(&mut ctx, Event::FrameReceived(i_frame));
        // Taken by the session is what makes it acknowledged.
        let Link::Connected(ref mut connected) = link else {
            panic!("expected Connected");
        };
        let _ = connected.take_rx_data(&ctx).expect("the frame");

        // T2 expired → sends RR with pending ack.
        let (link, effects) = link.handle(&mut ctx, Event::T2Expired);
        assert!(matches!(link, Link::Connected(_)));
        let frames = effects.transmit;
        assert_eq!(frames.len(), 1);
        let frame = &frames[0];
        assert!(matches!(
            frame.control,
            ControlField::S {
                kind: SupervisoryKind::Rr,
                ..
            }
        ));
    }

    // --- Connected: T3 expired → enters TimerRecovery ---

    #[test]
    fn connected_t3_expired_enters_timer_recovery() {
        let mut ctx = test_ctx();
        let link = connected_link(&mut ctx);

        // T3 expired → enters TimerRecovery, RR P=1 enquiry sent.
        let (link, effects) = link.handle(&mut ctx, Event::T3Expired);
        assert!(matches!(link, Link::TimerRecovery(_)));
        let frames = effects.transmit;
        assert_eq!(frames.len(), 1);
        let frame = &frames[0];
        assert!(matches!(
            frame.control,
            ControlField::S {
                kind: SupervisoryKind::Rr,
                poll_final: PollFinal::Poll(Poll::Poll),
                ..
            }
        ));
        // T3 stopped, T1 started.
        assert_eq!(
            effects.timers,
            Timers::Two(
                TimerControl::Stop(TimerId::T3),
                TimerControl::Start(TimerId::T1, ctx.timing.t1()),
            )
        );
    }

    // --- Connected: DISC received → Disconnected ---

    #[test]
    fn connected_disc_received_disconnects() {
        let mut ctx = test_ctx();
        let link = connected_link(&mut ctx);

        let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(disc_command()));
        assert!(matches!(link, Link::Disconnected(_)));
        // UA sent.
        let [ref frame] = effects.transmit[..] else {
            panic!("expected Send");
        };
        assert_eq!(
            frame.control,
            ControlField::U {
                kind: UnnumberedKind::Ua,
                poll_final: PollFinal::Final(Final::Final),
            }
        );
        // Disconnect indication.
        assert!(matches!(
            effects.indications[..],
            [Indication::Disconnect { .. }]
        ));
    }

    // --- Connected: SABM received → link reset ---

    #[test]
    fn connected_sabm_resets_link() {
        let mut ctx = test_ctx();
        let link = connected_link(&mut ctx);

        // Send data to advance state.
        let (link, _effects) = link.handle(
            &mut ctx,
            Event::DataRequest(super::super::Pid::NoLayer3, Bytes::from_static(b"before")),
        );
        assert!(matches!(link, Link::Connected(_)));

        // SABM received → stays Connected but resets (error F).
        let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(sabm_command()));
        assert!(matches!(link, Link::Connected(_)));
        // Error F indication.
        assert_eq!(
            effects.indications,
            vec![Indication::Error {
                code: super::super::state::ErrorCode::F,
            }]
        );
        // UA response sent via tx_window.
        let frames = effects.transmit;
        assert_eq!(frames.len(), 1);
        let frame = &frames[0];
        assert_eq!(
            frame.control,
            ControlField::U {
                kind: UnnumberedKind::Ua,
                poll_final: PollFinal::Final(Final::Final),
            }
        );
    }

    // --- DataRequest when not Connected → no-op ---

    #[test]
    fn data_request_when_disconnected_is_noop() {
        let mut ctx = test_ctx();
        let link = Link::Disconnected(Disconnected);
        let (link, effects) = link.handle(
            &mut ctx,
            Event::DataRequest(super::super::Pid::NoLayer3, Bytes::from_static(b"ignored")),
        );
        assert!(matches!(link, Link::Disconnected(_)));
        assert_eq!(effects, Effects::EMPTY);
    }

    // --- A command with no link to act on (SDL state 0) ---

    fn stray(frame: Frame) -> Effects {
        let mut ctx = test_ctx();
        Link::answer_disconnected(&mut ctx, frame)
    }

    fn dm_with(f: Final) -> Vec<Frame> {
        vec![Frame::response_u(
            remote_id(),
            local_id(),
            UnnumberedKind::Dm,
            f,
        )]
    }

    fn stray_s(kind: SupervisoryKind, poll: Poll) -> Frame {
        Frame::command_s(
            local_id(),
            remote_id(),
            kind,
            Seq::zero(Modulus::Mod8),
            poll,
        )
    }

    #[test]
    fn a_stray_rr_command_is_answered_dm_with_f_copied_from_p() {
        let effects = stray(stray_s(SupervisoryKind::Rr, Poll::Poll));
        assert_eq!(effects.transmit, dm_with(Final::Final));
        assert!(effects.indications.is_empty());
        let effects = stray(stray_s(SupervisoryKind::Rr, Poll::NoPoll));
        assert_eq!(effects.transmit, dm_with(Final::NotFinal));
    }

    #[test]
    fn stray_rnr_and_rej_commands_are_answered_dm_too() {
        for kind in [SupervisoryKind::Rnr, SupervisoryKind::Rej] {
            let effects = stray(stray_s(kind, Poll::Poll));
            assert_eq!(effects.transmit, dm_with(Final::Final), "{kind:?}");
        }
    }

    #[test]
    fn a_stray_i_frame_is_answered_dm_with_f_copied_from_p() {
        let i_frame = Frame::command_i(
            local_id(),
            remote_id(),
            Seq::zero(Modulus::Mod8),
            Seq::zero(Modulus::Mod8),
            Poll::NoPoll,
            super::super::Pid::NoLayer3,
            Bytes::from_static(b"lost"),
        );
        let effects = stray(i_frame);
        assert_eq!(effects.transmit, dm_with(Final::NotFinal));
        assert!(
            effects.indications.is_empty(),
            "nothing is delivered from a link that does not exist"
        );
    }

    #[test]
    fn a_stray_response_or_srej_gets_no_answer() {
        assert_eq!(stray(rr_response(Final::Final)), Effects::EMPTY);
        assert_eq!(stray(ua_response()), Effects::EMPTY);
        assert_eq!(stray(dm_response()), Effects::EMPTY);
        assert_eq!(
            stray(stray_s(SupervisoryKind::Srej, Poll::Poll)),
            Effects::EMPTY,
            "an SREJ's P bit is not a poll"
        );
    }

    #[test]
    fn unhandled_frame_while_a_sabme_is_out_is_noop() {
        let mut ctx = test_ctx();
        ctx.version = Version::V20Plus;
        let link = Link::Disconnected(Disconnected);
        let (link, _effects) = link.handle(&mut ctx, Event::ConnectRequest);
        assert!(matches!(link, Link::SabmeSent(_)));

        // An I-frame with no link → catch-all no-op.
        let i_frame = Frame::command_i(
            station::Id::try_from("NJ7P").unwrap(),
            station::Id::try_from("N7LEM").unwrap(),
            super::super::Seq::zero(super::super::Modulus::Mod8),
            super::super::Seq::zero(super::super::Modulus::Mod8),
            Poll::NoPoll,
            super::super::Pid::NoLayer3,
            Bytes::from_static(b"stray"),
        );
        let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(i_frame));
        assert!(matches!(link, Link::SabmeSent(_)));
        assert_eq!(effects, Effects::EMPTY);
    }

    // --- Helpers for new tests ---

    fn sabme_command() -> Frame {
        inbound_command(UnnumberedKind::Sabme)
    }

    /// The DM that refuses a SABME: a response to the peer, F echoing P.
    fn dm_refusing() -> Frame {
        Frame::response_u(remote_id(), local_id(), UnnumberedKind::Dm, Final::Final)
    }

    /// A context for a link that speaks v2.0 only.
    fn v20_only_ctx() -> LinkContext {
        test_ctx().with_version(Version::V20)
    }

    /// Drive a v2.0-only link from Disconnected to Connected: SABM, UA.
    fn connected_v20_link(ctx: &mut LinkContext) -> Link {
        let link = Link::Disconnected(Disconnected);
        let (link, _effects) = link.handle(ctx, Event::ConnectRequest);
        let (link, effects) = link.handle(ctx, Event::FrameReceived(ua_response()));
        assert!(matches!(link, Link::Connected(_)));
        assert_eq!(effects.indications, vec![Indication::ConnectConfirm]);
        link
    }

    // --- A frame for a station with no link ---

    #[test]
    fn a_sabm_nobody_will_take_is_refused_with_f_copied_from_p() {
        let mut ctx = test_ctx();
        let sabm = Frame::command_u(local_id(), remote_id(), UnnumberedKind::Sabm, Poll::NoPoll);
        let effects = Link::answer_disconnected(&mut ctx, sabm);
        assert_eq!(
            effects.transmit,
            vec![Frame::response_u(
                remote_id(),
                local_id(),
                UnnumberedKind::Dm,
                Final::NotFinal
            )]
        );
        assert_eq!(effects.indications, vec![Indication::ConnectRefused]);
    }

    #[test]
    fn a_disc_with_no_link_is_answered_dm_with_f_copied_from_p() {
        let mut ctx = test_ctx();
        let effects = Link::answer_disconnected(&mut ctx, inbound_command(UnnumberedKind::Disc));
        assert_eq!(effects.transmit, vec![dm_refusing()]);
        assert!(effects.indications.is_empty());
    }

    #[test]
    fn a_ui_frame_with_no_link_is_delivered_and_its_poll_answered() {
        let mut ctx = test_ctx();
        let mut ui = inbound_command(UnnumberedKind::Ui);
        ui.pid = Some(super::super::Pid::NoLayer3);
        ui.info = bytes::Bytes::from_static(b"hello");
        let effects = Link::answer_disconnected(&mut ctx, ui);
        assert_eq!(effects.transmit, vec![dm_refusing()]);
        assert_eq!(
            effects.indications,
            vec![Indication::UnitData {
                data: bytes::Bytes::from_static(b"hello")
            }]
        );
    }

    // --- A SABME the link will not take ---

    #[test]
    fn a_v20_only_link_refuses_a_sabme_while_disconnected_and_says_so() {
        let mut ctx = v20_only_ctx();
        let link = Link::Disconnected(Disconnected);
        let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(sabme_command()));
        assert!(matches!(link, Link::Disconnected(_)));
        assert_eq!(effects.transmit, vec![dm_refusing()]);
        assert_eq!(effects.timers, Timers::None);
        assert_eq!(
            effects.indications,
            vec![Indication::ConnectRefused],
            "the daemon must hear that the call was refused"
        );
        assert_eq!(
            ctx.params.modulus,
            Modulus::Mod8,
            "and nothing was renegotiated"
        );
    }

    #[test]
    fn a_v20_only_link_refuses_a_sabme_while_connected_and_comes_down() {
        let mut ctx = v20_only_ctx();
        let link = connected_v20_link(&mut ctx);
        let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(sabme_command()));
        assert!(
            matches!(link, Link::Disconnected(_)),
            "a reset to a version we cannot speak ends the link"
        );
        assert_eq!(effects.transmit, vec![dm_refusing()]);
        assert_eq!(
            effects.timers,
            Timers::Two(
                TimerControl::Stop(TimerId::T1),
                TimerControl::Stop(TimerId::T3)
            )
        );
        assert_eq!(
            effects.indications,
            vec![Indication::ConnectRefused],
            "the daemon must hear that the link was refused a reset"
        );
        assert_eq!(ctx.params.modulus, Modulus::Mod8);
    }

    #[test]
    fn a_v20_only_link_refuses_a_sabme_while_recovering_and_comes_down() {
        let mut ctx = v20_only_ctx();
        let link = connected_v20_link(&mut ctx);
        let (link, _effects) = link.handle(&mut ctx, Event::T3Expired);
        assert!(matches!(link, Link::TimerRecovery(_)));
        let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(sabme_command()));
        assert!(matches!(link, Link::Disconnected(_)));
        assert_eq!(effects.transmit, vec![dm_refusing()]);
        assert_eq!(
            effects.timers,
            Timers::Two(
                TimerControl::Stop(TimerId::T1),
                TimerControl::Stop(TimerId::T3)
            )
        );
        assert_eq!(effects.indications, vec![Indication::ConnectRefused]);
        assert_eq!(ctx.params.modulus, Modulus::Mod8);
    }

    fn dm_response() -> Frame {
        inbound_response(UnnumberedKind::Dm, Final::Final)
    }

    fn ui_frame(info: &[u8], poll: Poll) -> Frame {
        let mut frame = Frame::command_u(local_id(), remote_id(), UnnumberedKind::Ui, poll);
        frame.info = Bytes::copy_from_slice(info);
        frame
    }

    fn rr_response(final_bit: Final) -> Frame {
        Frame::response_s(
            local_id(),
            remote_id(),
            super::super::SupervisoryKind::Rr,
            super::super::Seq::zero(super::super::Modulus::Mod8),
            final_bit,
        )
    }

    fn rr_command() -> Frame {
        Frame::command_s(
            local_id(),
            remote_id(),
            super::super::SupervisoryKind::Rr,
            super::super::Seq::zero(super::super::Modulus::Mod8),
            Poll::NoPoll,
        )
    }

    /// Drive link into AwaitingRelease via connected_link → DisconnectRequest.
    fn awaiting_release_link(ctx: &mut LinkContext) -> Link {
        let link = connected_link(ctx);
        let (link, _effects) = link.handle(ctx, Event::DisconnectRequest);
        assert!(matches!(link, Link::AwaitingRelease(_)));
        link
    }

    /// Drive link into TimerRecovery via connected_link → T1Expired.
    fn timer_recovery_link(ctx: &mut LinkContext) -> Link {
        let link = connected_link(ctx);
        let (link, _effects) = link.handle(ctx, Event::T1Expired);
        assert!(matches!(link, Link::TimerRecovery(_)));
        link
    }

    // --- Disconnected + XID: what this station can do ---

    #[test]
    fn an_xid_command_with_no_link_is_answered_with_what_this_station_can_do() {
        // LinBPQ opens a link to a node it has heard by asking with
        // XID before any SABM, which is what AX.25 2.2 has XID for.
        // Ignoring it left LinBPQ asking to its retry limit and no
        // link was ever made.
        let mut ctx = test_ctx();
        let link = Link::Disconnected(Disconnected);

        let (link, effects) = link.handle(
            &mut ctx,
            Event::FrameReceived(inbound_command(UnnumberedKind::Xid)),
        );
        assert!(matches!(link, Link::Disconnected(_)), "no link is made");
        let [answer] = &effects.transmit[..] else {
            panic!("an XID response, got {:?}", effects.transmit);
        };
        assert_eq!(
            answer.control,
            ControlField::U {
                kind: UnnumberedKind::Xid,
                poll_final: PollFinal::Final(Final::Final),
            }
        );
        assert_eq!(answer.command_response(), CommandResponse::Response);

        // What it says is what we would bring to a link, not what the
        // port's defaults happen to run at: this station opens with
        // SABME, so it says modulo 128.
        let said = super::super::xid::XidParams::parse(&answer.info).expect("our own XID");
        assert!(said.supports_mod128(), "we would take a v2.2 link");
        assert_eq!(said.window_size_rx, ctx.params.window_size.get());
        assert_eq!(said.i_field_length_rx, ctx.params.max_info_len);

        // And nothing is settled by it: the modulus is still what the
        // SABM(E) that follows will say.
        assert_eq!(ctx.params.modulus, Modulus::Mod8);
        assert!(effects.indications.is_empty());
    }

    #[test]
    fn an_xid_command_with_no_link_says_v2_0_where_that_is_all_we_speak() {
        let mut ctx = v20_only_ctx();
        let link = Link::Disconnected(Disconnected);

        let (_link, effects) = link.handle(
            &mut ctx,
            Event::FrameReceived(inbound_command(UnnumberedKind::Xid)),
        );
        let [answer] = &effects.transmit[..] else {
            panic!("an XID response, got {:?}", effects.transmit);
        };
        let said = super::super::xid::XidParams::parse(&answer.info).expect("our own XID");
        assert!(
            !said.supports_mod128(),
            "a peer we speak v2.0 to is not offered v2.2"
        );
    }

    #[test]
    fn an_xid_response_with_no_link_is_answered_with_nothing() {
        // Nothing asked for it, so there is nothing to say.
        let mut ctx = test_ctx();
        let link = Link::Disconnected(Disconnected);

        let (link, effects) = link.handle(
            &mut ctx,
            Event::FrameReceived(inbound_response(UnnumberedKind::Xid, Final::Final)),
        );
        assert!(matches!(link, Link::Disconnected(_)));
        assert_eq!(effects, Effects::EMPTY);
    }

    /// A UA that arrives on a link it is already the answer to is
    /// reported as error C, "unexpected UA in states 3, 4 or 5", and
    /// nothing else happens: the numbers stand, nothing is sent, and no
    /// connection is established that is established already.  A
    /// packet-switched network duplicates and reorders, and JNOS2's own
    /// lapb.c records what acting on the duplicate costs.
    #[test]
    fn a_second_ua_on_a_link_that_is_up_is_reported_and_changes_nothing() {
        fn numbers(link: &Link) -> (u8, u8) {
            match link {
                Link::Connected(c) => (c.vs().value(), c.va().value()),
                _ => panic!("expected a link that is up"),
            }
        }

        let mut ctx = test_ctx();
        let link = connected_link(&mut ctx);
        let before = numbers(&link);

        let (link, effects) = link.handle(
            &mut ctx,
            Event::FrameReceived(inbound_response(UnnumberedKind::Ua, Final::Final)),
        );
        assert!(matches!(link, Link::Connected(_)), "still the same link");
        assert_eq!(
            effects,
            Effects {
                indications: vec![Indication::Error { code: ErrorCode::C }],
                ..Effects::EMPTY
            },
            "reported, and nothing sent"
        );
        assert_eq!(numbers(&link), before, "and nothing renumbered");
        assert!(effects.transmit.is_empty(), "and nothing asked again");

        // The same during timer recovery, where a duplicate is likeliest.
        let link = timer_recovery_link(&mut ctx);
        let (link, effects) = link.handle(
            &mut ctx,
            Event::FrameReceived(inbound_response(UnnumberedKind::Ua, Final::Final)),
        );
        assert!(matches!(link, Link::TimerRecovery(_)));
        assert_eq!(
            effects,
            Effects {
                indications: vec![Indication::Error { code: ErrorCode::C }],
                ..Effects::EMPTY
            }
        );
    }

    // --- Arm 1: Disconnected + SABME received → Connected ---

    #[test]
    fn disconnected_sabme_received_connects() {
        let mut ctx = test_ctx();
        let link = Link::Disconnected(Disconnected);

        let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(sabme_command()));
        assert!(matches!(link, Link::Connected(_)));
        // The UA, and nothing else: the station that answered a SABME
        // asks nothing, 4.3.3.2 making its UA the acceptance of modulo
        // 128 and the defaults standing for the rest.
        assert!(!effects.transmit.is_empty());
        let frames = effects.transmit;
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
                remote: station::Id::try_from("N7LEM").unwrap(),
            }]
        );
        // T3 started for idle supervision.
        assert_eq!(
            effects.timers,
            Timers::One(TimerControl::Start(TimerId::T3, ctx.params.idle_timeout))
        );
    }

    /// A SABM is answered with the UA and nothing else.
    #[test]
    fn disconnected_sabm_received_sends_only_the_ua() {
        let mut ctx = test_ctx();
        let link = Link::Disconnected(Disconnected);

        let (_link, effects) = link.handle(
            &mut ctx,
            Event::FrameReceived(inbound_command(UnnumberedKind::Sabm)),
        );
        let frames = effects.transmit;
        assert_eq!(frames.len(), 1);
        assert_eq!(
            frames[0].control,
            ControlField::U {
                kind: UnnumberedKind::Ua,
                poll_final: PollFinal::Final(Final::Final),
            }
        );
    }

    // --- Arm 2: Disconnected + DISC received → stays Disconnected, DM sent ---

    #[test]
    fn disconnected_disc_received_sends_dm() {
        let mut ctx = test_ctx();
        let link = Link::Disconnected(Disconnected);

        let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(disc_command()));
        assert!(matches!(link, Link::Disconnected(_)));
        // DM response sent.
        let [ref frame] = effects.transmit[..] else {
            panic!("expected Send");
        };
        assert_eq!(
            frame.control,
            ControlField::U {
                kind: UnnumberedKind::Dm,
                poll_final: PollFinal::Final(Final::Final),
            }
        );
        // No indication — peer sent DISC but we were already disconnected.
        assert!(effects.indications.is_empty());
    }

    // --- Arm 3: Disconnected + UI received → stays Disconnected, UnitData indication ---

    #[test]
    fn disconnected_ui_received_delivers_unit_data() {
        let mut ctx = test_ctx();
        let link = Link::Disconnected(Disconnected);

        let frame = ui_frame(b"beacon", Poll::NoPoll);
        let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(frame));
        assert!(matches!(link, Link::Disconnected(_)));
        assert_eq!(
            effects.indications,
            vec![Indication::UnitData {
                data: Bytes::from_static(b"beacon"),
            }]
        );
        // No P bit → no DM response.
        assert!(effects.transmit.is_empty());
    }

    #[test]
    fn disconnected_ui_with_poll_sends_dm_response() {
        let mut ctx = test_ctx();
        let link = Link::Disconnected(Disconnected);

        let frame = ui_frame(b"poll-beacon", Poll::Poll);
        let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(frame));
        assert!(matches!(link, Link::Disconnected(_)));
        // P=1 → DM response sent.
        let [ref frame] = effects.transmit[..] else {
            panic!("expected Send");
        };
        assert_eq!(
            frame.control,
            ControlField::U {
                kind: UnnumberedKind::Dm,
                poll_final: PollFinal::Final(Final::Final),
            }
        );
        assert_eq!(
            effects.indications,
            vec![Indication::UnitData {
                data: Bytes::from_static(b"poll-beacon"),
            }]
        );
    }

    // --- Arm 4: a DM to the SABME falls back, and a DM to the SABM refuses ---

    #[test]
    fn awaiting_connection_dm_mod8_disconnects() {
        let mut ctx = test_ctx();
        let link = Link::Disconnected(Disconnected);
        // ConnectRequest → the SABME.
        let (link, _effects) = link.handle(&mut ctx, Event::ConnectRequest);
        // DM → falls back to the SABM.
        let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(dm_response()));
        assert!(matches!(link, Link::SabmSent(_)));
        // SABM fallback command sent.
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
        // Second DM when already in Mod8: the peer has refused, and
        // that is a disconnect the peer began.
        let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(dm_response()));
        assert!(matches!(link, Link::Disconnected(_)));
        assert_eq!(
            effects.indications,
            vec![Indication::Disconnect {
                remote: remote_id()
            }]
        );
    }

    // --- Arm 5: T1 to the retry limit → GiveUp ---

    #[test]
    fn a_silent_peer_costs_xid_commands_and_then_sabms_and_then_gives_up() {
        let mut ctx = test_ctx();
        let link = Link::Disconnected(Disconnected);
        let (mut link, _effects) = link.handle(&mut ctx, Event::ConnectRequest);
        assert!(matches!(link, Link::XidSent(_)));

        // Phase 1: the XID, asked xid_max_retries times over.
        for _ in 0..ctx.params.xid_max_retries {
            let (next, _effects) = link.handle(&mut ctx, Event::T1Expired);
            assert!(matches!(next, Link::XidSent(_)));
            link = next;
        }
        // Silence is not refusal: the next expiry asks with SABM.
        let (next, _effects) = link.handle(&mut ctx, Event::T1Expired);
        assert!(matches!(next, Link::SabmSent(_)));
        link = next;

        // Phase 2: SABM retries until max_retries.
        for _ in 0..ctx.params.max_retries {
            let (next, _effects) = link.handle(&mut ctx, Event::T1Expired);
            assert!(matches!(next, Link::SabmSent(_)));
            link = next;
        }

        // One more T1 → give up.
        let (link, effects) = link.handle(&mut ctx, Event::T1Expired);
        assert!(matches!(link, Link::Disconnected(_)));
        assert_eq!(
            effects.indications,
            vec![Indication::Error {
                code: super::super::state::ErrorCode::G,
            }]
        );
    }

    // --- Arm 6: AwaitingRelease + UA received → Disconnected ---

    #[test]
    fn awaiting_release_ua_received_disconnects() {
        let mut ctx = test_ctx();
        let link = awaiting_release_link(&mut ctx);

        let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(ua_response()));
        assert!(matches!(link, Link::Disconnected(_)));
        assert_eq!(effects.indications, vec![Indication::DisconnectConfirm]);
        assert_eq!(effects.timers, Timers::One(TimerControl::Stop(TimerId::T1)));
    }

    // --- Arm 7: AwaitingRelease + DM received → Disconnected ---

    #[test]
    fn awaiting_release_dm_received_disconnects() {
        let mut ctx = test_ctx();
        let link = awaiting_release_link(&mut ctx);

        let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(dm_response()));
        assert!(matches!(link, Link::Disconnected(_)));
        assert_eq!(effects.indications, vec![Indication::DisconnectConfirm]);
        assert_eq!(effects.timers, Timers::One(TimerControl::Stop(TimerId::T1)));
    }

    // --- Arm 8: AwaitingRelease + unhandled frame → no-op ---

    #[test]
    fn awaiting_release_unhandled_frame_is_noop() {
        let mut ctx = test_ctx();
        let link = awaiting_release_link(&mut ctx);

        // An I-frame in AwaitingRelease is not handled → stays, empty effects.
        let i_frame = Frame::command_i(
            station::Id::try_from("NJ7P").unwrap(),
            station::Id::try_from("N7LEM").unwrap(),
            super::super::Seq::zero(super::super::Modulus::Mod8),
            super::super::Seq::zero(super::super::Modulus::Mod8),
            Poll::NoPoll,
            super::super::Pid::NoLayer3,
            Bytes::from_static(b"stray"),
        );
        let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(i_frame));
        assert!(matches!(link, Link::AwaitingRelease(_)));
        assert_eq!(effects, Effects::EMPTY);
    }

    // --- Arm 9: AwaitingRelease + T1 → GiveUp ---

    #[test]
    fn awaiting_release_t1_expired_gives_up_after_max_retries() {
        let mut ctx = test_ctx();
        let mut link = awaiting_release_link(&mut ctx);

        // Exhaust all retries (max_retries = 10).
        for _ in 0..ctx.params.max_retries {
            let (next, _effects) = link.handle(&mut ctx, Event::T1Expired);
            assert!(matches!(next, Link::AwaitingRelease(_)));
            link = next;
        }

        // One more T1 → give up.
        let (link, effects) = link.handle(&mut ctx, Event::T1Expired);
        assert!(matches!(link, Link::Disconnected(_)));
        assert_eq!(
            effects.indications,
            vec![Indication::Error {
                code: super::super::state::ErrorCode::H,
            }]
        );
    }

    // --- Arm 10: Connected + S-frame dispatch ---

    #[test]
    fn connected_s_frame_rr_processes_ack() {
        let mut ctx = test_ctx();
        let link = connected_link(&mut ctx);

        // Send data to have an outstanding I-frame.
        let (link, _effects) = link.handle(
            &mut ctx,
            Event::DataRequest(super::super::Pid::NoLayer3, Bytes::from_static(b"test")),
        );
        assert!(matches!(link, Link::Connected(_)));

        // RR acknowledging our frame — stays Connected, stops T1.
        let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(rr_command()));
        assert!(matches!(link, Link::Connected(_)));
        // No error indication.
        assert!(effects.indications.is_empty());
    }

    // --- Arm 11: Connected + unhandled frame (e.g. DM) ---

    #[test]
    fn connected_unhandled_u_frame_is_noop() {
        let mut ctx = test_ctx();
        let link = connected_link(&mut ctx);

        // A TEST response in Connected is not handled by any specific
        // arm and reaches the catch-all.  A UA does not: it is error C
        // (see a_second_ua_on_a_link_that_is_up_is_reported_and_changes_nothing).
        let (link, effects) = link.handle(
            &mut ctx,
            Event::FrameReceived(inbound_response(UnnumberedKind::Test, Final::NotFinal)),
        );
        assert!(matches!(link, Link::Connected(_)));
        assert_eq!(effects, Effects::EMPTY);
    }

    // --- Arm 12: Connected + DataRequest rejected (peer busy / xid pending) ---

    #[test]
    fn connected_data_request_rejected_when_peer_busy() {
        let mut ctx = test_ctx();
        let link = connected_link(&mut ctx);

        // Receive RNR to set peer_busy.
        let rnr = Frame::command_s(
            station::Id::try_from("NJ7P").unwrap(),
            station::Id::try_from("N7LEM").unwrap(),
            super::super::SupervisoryKind::Rnr,
            super::super::Seq::zero(super::super::Modulus::Mod8),
            Poll::NoPoll,
        );
        let (link, _effects) = link.handle(&mut ctx, Event::FrameReceived(rnr));
        assert!(matches!(link, Link::Connected(_)));

        // DataRequest when peer is busy → rejected.
        let (link, effects) = link.handle(
            &mut ctx,
            Event::DataRequest(super::super::Pid::NoLayer3, Bytes::from_static(b"rejected")),
        );
        assert!(matches!(link, Link::Connected(_)));
        assert_eq!(
            effects.indications,
            vec![Indication::DataRequestRejected {
                pid: super::super::Pid::NoLayer3,
                data: Bytes::from_static(b"rejected"),
            }]
        );
        assert!(effects.transmit.is_empty());
    }

    // --- Arm 13: TimerRecovery + FrameReceived dispatch ---

    #[test]
    fn timer_recovery_i_frame_received() {
        let mut ctx = test_ctx();
        let link = timer_recovery_link(&mut ctx);

        // I-frame during recovery → processed, stays in TimerRecovery.
        let i_frame = Frame::command_i(
            station::Id::try_from("NJ7P").unwrap(),
            station::Id::try_from("N7LEM").unwrap(),
            super::super::Seq::zero(super::super::Modulus::Mod8),
            super::super::Seq::zero(super::super::Modulus::Mod8),
            Poll::NoPoll,
            super::super::Pid::NoLayer3,
            Bytes::from_static(b"recovery-data"),
        );
        let (mut link, _effects) = link.handle(&mut ctx, Event::FrameReceived(i_frame));
        assert!(matches!(link, Link::TimerRecovery(_)));
        // Data is in the receive window, where the session reads it.
        assert_eq!(
            link.windows_mut()
                .expect("a link that is up")
                .rx
                .occupancy(),
            1
        );
    }

    #[test]
    fn timer_recovery_s_frame_f1_completes_recovery() {
        let mut ctx = test_ctx();
        let link = timer_recovery_link(&mut ctx);

        // RR F=1 → recovery complete, back to Connected.
        let (link, effects) =
            link.handle(&mut ctx, Event::FrameReceived(rr_response(Final::Final)));
        assert!(matches!(link, Link::Connected(_)));
        // T3 restarted for idle supervision.
        let idle = ctx.params.idle_timeout;
        match effects.timers {
            Timers::One(TimerControl::Start(TimerId::T3, dur)) => {
                assert_eq!(dur, idle);
            }
            Timers::Two(TimerControl::Stop(TimerId::T1), TimerControl::Start(TimerId::T3, dur)) => {
                assert_eq!(dur, idle);
            }
            other => panic!("expected T3 start, got {:?}", other),
        }
    }

    #[test]
    fn timer_recovery_s_frame_no_f_stays_in_recovery() {
        let mut ctx = test_ctx();
        let link = timer_recovery_link(&mut ctx);

        // S-frame without F=1 → stays in TimerRecovery, ack processed.
        let (link, effects) =
            link.handle(&mut ctx, Event::FrameReceived(rr_response(Final::NotFinal)));
        assert!(matches!(link, Link::TimerRecovery(_)));
        // No error.
        assert!(effects.indications.is_empty());
    }

    #[test]
    fn timer_recovery_answers_the_peers_poll_without_ending_its_own() {
        let mut ctx = test_ctx();
        let link = timer_recovery_link(&mut ctx);

        let mut poll = rr_command();
        poll.control = ControlField::S {
            kind: super::super::SupervisoryKind::Rr,
            nr: super::super::Seq::zero(super::super::Modulus::Mod8),
            poll_final: super::super::PollFinal::Poll(Poll::Poll),
        };
        let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(poll));
        assert!(matches!(link, Link::TimerRecovery(_)));
        assert!(!effects.transmit.is_empty());
        let answer = Frame::response_s(
            remote_id(),
            local_id(),
            super::super::SupervisoryKind::Rr,
            super::super::Seq::zero(super::super::Modulus::Mod8),
            Final::Final,
        );
        assert_eq!(effects.transmit, vec![answer]);
    }

    #[test]
    fn a_disconnect_request_while_recovering_sends_disc_as_from_connected() {
        let mut ctx = test_ctx();
        let link = timer_recovery_link(&mut ctx);
        let (link, effects) = link.handle(&mut ctx, Event::DisconnectRequest);
        assert!(matches!(link, Link::AwaitingRelease(_)));
        let [ref frame] = effects.transmit[..] else {
            panic!("expected Send");
        };
        assert_eq!(
            frame.control,
            ControlField::U {
                kind: UnnumberedKind::Disc,
                poll_final: PollFinal::Poll(Poll::Poll),
            }
        );
    }

    #[test]
    fn a_dm_while_connected_or_recovering_brings_the_link_down() {
        for (name, make) in [
            ("connected", connected_link as fn(&mut LinkContext) -> Link),
            ("recovering", timer_recovery_link),
        ] {
            let mut ctx = test_ctx();
            let link = make(&mut ctx);
            let dm = Frame::response_u(local_id(), remote_id(), UnnumberedKind::Dm, Final::Final);
            let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(dm));
            assert!(matches!(link, Link::Disconnected(_)), "{name}");
            assert!(effects.transmit.is_empty(), "{name}: nobody to answer");
            assert_eq!(
                effects.timers,
                Timers::Two(
                    TimerControl::Stop(TimerId::T1),
                    TimerControl::Stop(TimerId::T3)
                ),
                "{name}"
            );
            assert_eq!(
                effects.indications,
                vec![Indication::Disconnect {
                    remote: remote_id()
                }],
                "{name}"
            );
        }
    }

    #[test]
    fn timer_recovery_disc_received_disconnects() {
        let mut ctx = test_ctx();
        let link = timer_recovery_link(&mut ctx);

        let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(disc_command()));
        assert!(matches!(link, Link::Disconnected(_)));
        let [ref frame] = effects.transmit[..] else {
            panic!("expected Send");
        };
        assert_eq!(
            frame.control,
            ControlField::U {
                kind: UnnumberedKind::Ua,
                poll_final: PollFinal::Final(Final::Final),
            }
        );
        assert!(matches!(
            effects.indications[..],
            [Indication::Disconnect { .. }]
        ));
    }

    #[test]
    fn timer_recovery_unhandled_frame_is_noop() {
        let mut ctx = test_ctx();
        let link = timer_recovery_link(&mut ctx);

        // TEST in TimerRecovery reaches the catch-all; a UA is error C.
        let (link, effects) = link.handle(
            &mut ctx,
            Event::FrameReceived(inbound_response(UnnumberedKind::Test, Final::NotFinal)),
        );
        assert!(matches!(link, Link::TimerRecovery(_)));
        assert_eq!(effects, Effects::EMPTY);
    }

    #[test]
    fn timer_recovery_t1_expired_retry() {
        let mut ctx = test_ctx();
        let link = timer_recovery_link(&mut ctx);

        // T1 expired with retries remaining → stays in TimerRecovery.
        let (link, effects) = link.handle(&mut ctx, Event::T1Expired);
        assert!(matches!(link, Link::TimerRecovery(_)));
        let [ref frame] = effects.transmit[..] else {
            panic!("expected Send");
        };
        assert!(matches!(
            frame.control,
            ControlField::S {
                kind: SupervisoryKind::Rr,
                poll_final: PollFinal::Poll(Poll::Poll),
                ..
            }
        ));
        assert_eq!(
            effects.timers,
            Timers::One(TimerControl::Start(TimerId::T1, ctx.timing.t1()))
        );
    }

    // --- Display impls ---

    #[test]
    fn link_display_shows_state_name() {
        assert_eq!(Link::Disconnected(Disconnected).to_string(), "Disconnected");
    }

    #[test]
    fn event_display_shows_variant() {
        assert_eq!(Event::ConnectRequest.to_string(), "ConnectRequest");
        assert_eq!(Event::T1Expired.to_string(), "T1Expired");
        assert_eq!(
            Event::DataRequest(super::super::Pid::NoLayer3, Bytes::from_static(b"x")).to_string(),
            "DataRequest"
        );
    }

    #[test]
    fn timer_recovery_t1_expired_gives_up_after_max_retries() {
        let mut ctx = test_ctx();
        let mut link = timer_recovery_link(&mut ctx);

        // Entering TimerRecovery via Connected::T1Expired already consumed
        // one retry (retry_count = 1).  Exhaust the remaining retries.
        for _ in 1..ctx.params.max_retries {
            let (next, _effects) = link.handle(&mut ctx, Event::T1Expired);
            assert!(matches!(next, Link::TimerRecovery(_)));
            link = next;
        }

        // One more T1 → give up (retry_count == max_retries).
        let (link, effects) = link.handle(&mut ctx, Event::T1Expired);
        assert!(matches!(link, Link::Disconnected(_)));
        assert_eq!(
            effects.indications,
            vec![Indication::Error {
                code: super::super::state::ErrorCode::T,
            }]
        );
    }

    // --- DAMA slave (ukza-aqi.23) ---

    /// The same frame, as a DAMA master sends it: the low reserved bit
    /// of its source address clear.
    fn as_master(mut frame: Frame) -> Frame {
        frame.path.src.reserved = 0b10;
        frame
    }

    /// The master's poll: an RR command with P set, acknowledging `nr`.
    fn poll(nr: u8) -> Frame {
        as_master(Frame::command_s(
            local_id(),
            remote_id(),
            SupervisoryKind::Rr,
            Seq::new(nr, Modulus::Mod8).unwrap(),
            Poll::Poll,
        ))
    }

    /// A link on a port that is a DAMA slave, connected by a master's
    /// SABM, which is a poll and so is answered at once.
    fn under_master() -> (Link, LinkContext) {
        let mut ctx = test_ctx().with_dama_slave();
        let (link, effects) = Link::Disconnected(Disconnected).handle(
            &mut ctx,
            Event::FrameReceived(as_master(inbound_command(UnnumberedKind::Sabm))),
        );
        assert!(matches!(link, Link::Connected(_)));
        assert!(
            !effects.transmit.is_empty(),
            "the UA answers the poll in the same turn"
        );
        assert_eq!(
            said(&effects.transmit),
            vec![(
                ControlField::U {
                    kind: UnnumberedKind::Ua,
                    poll_final: PollFinal::Final(Final::Final),
                },
                vec![]
            )],
            "the UA, and nothing else held"
        );
        (link, ctx)
    }

    /// What each frame says: its control field and its information.
    fn said(frames: &[Frame]) -> Vec<(ControlField, Vec<u8>)> {
        frames
            .iter()
            .map(|f| (f.control, f.info.to_vec()))
            .collect()
    }

    fn data(text: &'static [u8]) -> Event {
        Event::DataRequest(super::super::Pid::NoLayer3, Bytes::from_static(text))
    }

    #[test]
    fn a_link_under_a_dama_master_holds_what_it_sends_until_a_poll() {
        let (link, mut ctx) = under_master();
        let (link, effects) = link.handle(&mut ctx, data(b"one"));
        assert!(
            effects.transmit.is_empty() && link.holding(),
            "nothing goes unpolled, and the link says it is holding rather than that it has nothing"
        );
        let (link, effects) = link.handle(&mut ctx, data(b"two"));
        assert!(effects.transmit.is_empty() && link.holding());
        // What is held is in the window, and the link thread drains it
        // only when the effects say so.

        let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(poll(0)));
        assert!(!effects.transmit.is_empty());
        assert_eq!(
            said(&effects.transmit),
            vec![
                (
                    ControlField::S {
                        kind: SupervisoryKind::Rr,
                        nr: Seq::new(0, Modulus::Mod8).unwrap(),
                        poll_final: PollFinal::Final(Final::Final),
                    },
                    vec![]
                ),
                (
                    ControlField::I {
                        ns: Seq::new(0, Modulus::Mod8).unwrap(),
                        nr: Seq::new(0, Modulus::Mod8).unwrap(),
                        poll: Poll::NoPoll,
                    },
                    b"one".to_vec()
                ),
                (
                    ControlField::I {
                        ns: Seq::new(1, Modulus::Mod8).unwrap(),
                        nr: Seq::new(0, Modulus::Mod8).unwrap(),
                        poll: Poll::NoPoll,
                    },
                    b"two".to_vec()
                ),
            ],
            "the poll is answered first, then the turn is used"
        );

        // The turn is over: what comes after waits for the next poll.
        let (link, effects) = link.handle(&mut ctx, data(b"three"));
        assert!(effects.transmit.is_empty() && link.holding());
    }

    #[test]
    fn a_link_under_a_master_sends_when_another_link_of_the_port_is_polled() {
        let (link, mut ctx) = under_master();
        let (link, _effects) = link.handle(&mut ctx, data(b"held"));
        let (_link, effects) = link.handle(&mut ctx, Event::Polled);
        assert!(!effects.transmit.is_empty());
        assert_eq!(
            said(&effects.transmit)
                .into_iter()
                .map(|(_, info)| info)
                .collect::<Vec<_>>(),
            vec![b"held".to_vec()]
        );
    }

    #[test]
    fn a_link_under_a_master_lets_its_own_timers_lie_and_ends_when_the_master_stops() {
        let (link, mut ctx) = under_master();
        let (mut link, _effects) = link.handle(&mut ctx, data(b"held"));
        // T1 says nothing: the poll is what sends again what the
        // master has not acknowledged.
        let (next, effects) = link.handle(&mut ctx, Event::T1Expired);
        assert!(effects.transmit.is_empty(), "a poll is what sends");
        assert_eq!(effects.timers, Timers::None);
        assert!(effects.indications.is_empty());
        assert!(matches!(next, Link::Connected(_)));
        link = next;

        // T2 builds the acknowledgment it owes, which waits for a turn
        // like everything else.
        let (next, effects) = link.handle(&mut ctx, Event::T2Expired);
        assert!(effects.transmit.is_empty() && next.holding());
        link = next;

        // T3 says no master has polled: the link is gone.
        let (link, effects) = link.handle(&mut ctx, Event::T3Expired);
        assert!(matches!(link, Link::Disconnected(_)));
        assert_eq!(
            effects.indications,
            vec![Indication::Error {
                code: super::super::state::ErrorCode::T
            }]
        );
    }

    #[test]
    fn a_poll_that_acknowledges_nothing_sends_the_frames_again_and_gives_up_at_n2() {
        let (link, mut ctx) = under_master();
        let (mut link, _effects) = link.handle(&mut ctx, data(b"one"));
        let (next, effects) = link.handle(&mut ctx, Event::FrameReceived(poll(0)));
        link = next;
        assert_eq!(effects.transmit.len(), 2, "the answer and the frame");

        // Polled again with nothing acknowledged: the frame goes again.
        for _ in 1..ctx.params.max_retries {
            let (next, effects) = link.handle(&mut ctx, Event::FrameReceived(poll(0)));
            link = next;
            assert!(!effects.transmit.is_empty());
            assert_eq!(
                said(&effects.transmit)
                    .into_iter()
                    .map(|(_, info)| info)
                    .collect::<Vec<_>>(),
                vec![vec![], b"one".to_vec()],
                "the answer, and the frame the master did not acknowledge"
            );
        }

        // The last poll that acknowledges nothing: the master is not
        // hearing us, and the link goes.
        let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(poll(0)));
        assert!(matches!(link, Link::Disconnected(_)));
        assert_eq!(
            effects.indications,
            vec![Indication::Error {
                code: super::super::state::ErrorCode::T
            }]
        );
    }

    #[test]
    fn a_dama_port_answers_a_station_it_has_no_link_to() {
        // No link means no windows, and a DAMA port holds what it
        // sends in the window.  So the answer to a station we have no
        // link to must be in the effects themselves, where the switch
        // reads it: a window that is never drained would lose it, and
        // holding makes no sense for a link that does not exist
        // (ukza-xhr).
        let mut ctx = test_ctx().with_dama_slave();

        // A master's SABM this station will not take.
        let refused =
            Link::answer_disconnected(&mut ctx, as_master(inbound_command(UnnumberedKind::Sabm)));
        let [ref dm] = refused.transmit[..] else {
            panic!(
                "the refusal must be in hand, not held: {:?}",
                refused.transmit
            );
        };
        assert!(
            matches!(
                dm.control,
                ControlField::U {
                    kind: UnnumberedKind::Dm,
                    ..
                }
            ),
            "a DM refuses it: {:?}",
            dm.control
        );

        // And a master's frame for a link that has already gone.
        let stale =
            Link::answer_disconnected(&mut ctx, as_master(inbound_command(UnnumberedKind::Disc)));
        assert!(
            stale.transmit.len() == 1,
            "the answer to a stale frame is in hand too: {:?}",
            stale.transmit
        );
    }

    #[test]
    fn a_peers_disc_does_not_drop_what_it_sent_first() {
        // The receive window goes with the state the teardown
        // consumes, so a peer that sends and then hangs up before the
        // session has read loses what it sent (ukza-6tc.6).
        let mut ctx = test_ctx();
        let link = connected_link(&mut ctx);
        let i_frame = Frame::command_i(
            local_id(),
            remote_id(),
            Seq::zero(Modulus::Mod8),
            Seq::zero(Modulus::Mod8),
            Poll::NoPoll,
            super::super::Pid::NoLayer3,
            Bytes::from_static(b"the last thing said"),
        );
        // Received, and not taken by the session.
        let (link, _) = link.handle(&mut ctx, Event::FrameReceived(i_frame));

        let (link, effects) = link.handle(
            &mut ctx,
            Event::FrameReceived(inbound_command(UnnumberedKind::Disc)),
        );
        assert!(matches!(link, Link::Disconnected(_)), "{link}");
        assert_eq!(
            effects.indications,
            vec![
                Indication::Data {
                    pid: super::super::Pid::NoLayer3,
                    data: Bytes::from_static(b"the last thing said"),
                },
                Indication::Disconnect {
                    remote: ctx.remote_id,
                },
            ],
            "what the peer sent comes out before the link is reported gone"
        );
    }

    #[test]
    fn a_link_that_gives_up_hands_out_what_the_master_sent() {
        let (link, mut ctx) = under_master();
        let (mut link, _) = link.handle(&mut ctx, data(b"one"));
        let (next, _) = link.handle(&mut ctx, Event::FrameReceived(poll(0)));
        link = next;
        for _ in 1..ctx.params.max_retries {
            let (next, _) = link.handle(&mut ctx, Event::FrameReceived(poll(0)));
            link = next;
        }
        // The last poll is an I-frame: it polls and delivers at once,
        // and the link gives up in the same event.
        let last = as_master(Frame::command_i(
            local_id(),
            remote_id(),
            Seq::zero(Modulus::Mod8),
            Seq::zero(Modulus::Mod8),
            Poll::Poll,
            super::super::Pid::NoLayer3,
            Bytes::from_static(b"last word"),
        ));
        let (link, effects) = link.handle(&mut ctx, Event::FrameReceived(last));
        assert!(matches!(link, Link::Disconnected(_)), "{link}");
        assert_eq!(
            effects.indications,
            vec![
                Indication::Data {
                    pid: super::super::Pid::NoLayer3,
                    data: Bytes::from_static(b"last word"),
                },
                Indication::Error {
                    code: super::super::state::ErrorCode::T,
                },
            ],
            "the master's last frame is handed over, then the link is reported gone"
        );
    }

    #[test]
    fn a_link_on_a_dama_slave_port_is_standard_ax25_until_a_master_speaks() {
        let mut ctx = test_ctx().with_dama_slave();
        // A station that is no master: its SABM is answered and its
        // link sends without waiting to be polled.
        let (link, effects) = Link::Disconnected(Disconnected).handle(
            &mut ctx,
            Event::FrameReceived(inbound_command(UnnumberedKind::Sabm)),
        );
        assert_eq!(effects.transmit.len(), 1, "the UA");
        let (_link, effects) = link.handle(&mut ctx, data(b"at once"));
        assert!(!effects.transmit.is_empty());
        assert_eq!(
            said(&effects.transmit)
                .into_iter()
                .map(|(_, info)| info)
                .collect::<Vec<_>>(),
            vec![b"at once".to_vec()]
        );
    }
}

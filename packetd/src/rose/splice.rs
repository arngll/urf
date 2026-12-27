// SPDX-License-Identifier: ISC

//! A user's AX.25 link spliced to a ROSE call: what one side says goes
//! to the other, in order, while the other takes it, and a side that
//! ends ends the other once everything it said has gone (W2VY, "The
//! ROSE X.25 Packet Switch", 1989, Addressing, USERPORT;
//! `docs/packetd/formal/rose_splice.tla`).
//!
//! Each side is a session's end, as a client holds one: the user's
//! link's from the switch, and the call's from the ROSE thread's own
//! serving of it.  So a slow side is slowed the way a slow client is,
//! the call's far end told RNR and the user's link its receiver busy.
//! A call put through to a user is held unanswered until the link to
//! the user is up, and cleared if it never comes up.
//!
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md), rose.

use bytes::Bytes;
use protocol::rose::qualified::{Carried, Qualified};
use tracing::debug;
use urf::rose::codec::packet::{Cause, ResetCause};
use urf::station;
use urf_protocol::ax25::Pid;

use super::{CallKey, Setting};
use crate::served::Held;
use crate::session::{self, NotTaken, Received, Request};

/// One side of a splice: its session, what it said that the other side
/// has not yet taken, whether it has said it is up, and why it ended,
/// once it has.
struct End {
    reader: session::Reader,
    writer: session::Writer,
    held: Option<Request>,
    up: bool,
    placed_to: Option<station::Id>,
    ended: Option<session::Closed>,
    let_go: bool,
    resets_the_other: bool,
}

impl End {
    fn new(session: session::Session) -> Self {
        let (reader, writer) = session.split();
        Self {
            reader,
            writer,
            held: None,
            up: false,
            placed_to: None,
            ended: None,
            let_go: false,
            resets_the_other: true,
        }
    }

    fn hands_on(&mut self, to: &Self) -> bool {
        let Some(request) = self.held.take() else { return true };
        if let Err(NotTaken::Full(request)) = to.writer.try_ask(request) {
            self.held = Some(request);
        }
        self.held.is_none()
    }

    fn hears(&mut self, said: Received) {
        match said {
            Received::Connected(_) => self.up = true,
            Received::Closed(why) => {
                self.ended = Some(why);
                let unplaced = self.placed_to.filter(|_| !self.up);
                self.held = unplaced.zip(reason(why)).map(|(called, why)| failure(called, why));
            }
            Received::Reset(_) | Received::Lost(_) | Received::Dropped { .. }
                if !self.resets_the_other =>
            {
                debug!(
                    ?said,
                    "ROSE: a call was reset; its user's link is left as it is (user-link-resets #false)"
                );
            }
            said => self.held = asked_of_the_other(said),
        }
    }
}

/// A user's link and a ROSE call, spliced.
pub(super) struct Splice {
    call: End,
    user: End,
    /// The call held unanswered until the user's link is up.
    holding: Option<Unanswered>,
}

pub(super) enum Unanswered {
    Call(CallKey),
    Here(Held<Setting>),
}

/// What became of a call held for a user's link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Answer {
    /// The link is up: the call is accepted.
    Answered,
    /// The user refused the link.
    Refused,
    /// The user never answered, or the link failed first.
    Absent,
}

impl Splice {
    /// Splice the call's session end `call` to the user's link's `user`.
    pub(super) fn new(
        call: session::Session,
        user: session::Session,
        called: station::Id,
        resets_link: bool,
    ) -> Self {
        let call = End { placed_to: Some(called), resets_the_other: resets_link, ..End::new(call) };
        Self { call, user: End::new(user), holding: None }
    }

    /// Splice them, the call held unanswered until the user's link is
    /// up.
    pub(super) fn holding(
        call: session::Session,
        user: session::Session,
        unanswered: Unanswered,
        resets_link: bool,
    ) -> Self {
        let call = End { resets_the_other: resets_link, ..End::new(call) };
        Self { call, user: End::new(user), holding: Some(unanswered) }
    }

    /// Pass what each side has said to the other, as far as it takes
    /// it.  Whether the splice is over: both sides have ended.
    pub(super) fn pump(&mut self) -> bool {
        pass(&mut self.call, &self.user);
        pass(&mut self.user, &self.call);
        self.call.ended.is_some() && self.user.ended.is_some()
    }

    /// The held call and what became of it, once the user's link is up
    /// or has ended, whether or not it came up first.
    pub(super) fn answered(&mut self) -> Option<(Unanswered, Answer)> {
        if self.call.ended.is_some() {
            return None;
        }
        // A link that came up and ended before this look has ended:
        // accepting the call then would leave it with no link to splice
        // it to.
        let answer = match self.user.ended {
            Some(session::Closed::Timeout | session::Closed::LinkFailure) => Answer::Absent,
            Some(_) => Answer::Refused,
            None if self.user.up => Answer::Answered,
            None => return None,
        };
        self.holding.take().map(|unanswered| (unanswered, answer))
    }
}

fn asked_of_the_other(said: Received) -> Option<Request> {
    match said {
        Received::Data { pid, data } => Some(across(pid, data)),
        Received::Qualified(data) => carried(data),
        Received::Reset(why) => Some(reset(why)),
        Received::Lost(_) | Received::Dropped { .. } => Some(reset_for_a_loss()),
        Received::Interrupt(data) => {
            debug!(?data, "ROSE: an interrupt for a user, whose link has none; dropped");
            None
        }
        Received::Progress(_) | Received::Connected(_) | Received::Closed(_) => None,
    }
}

fn reset(why: session::Reset) -> Request {
    match why {
        session::Reset::Rose { cause, diagnostic } => Request::Reset { cause, diagnostic },
        session::Reset::Remote => {
            Request::Reset { cause: ResetCause::DteOriginated, diagnostic: 0 }
        }
        session::Reset::FrameReject => reset_for_a_loss(),
    }
}

fn reset_for_a_loss() -> Request {
    Request::Reset { cause: ResetCause::RemoteProcedure, diagnostic: 0 }
}

fn across(pid: Pid, data: Bytes) -> Request {
    match pid {
        Pid::NoLayer3 => Request::Data { pid, data },
        _ => Request::Qualified(Carried { pid, data }.encode()),
    }
}

fn carried(data: Bytes) -> Option<Request> {
    match Qualified::parse(data) {
        Qualified::Carried(Carried { pid, data }) => Some(Request::Data { pid, data }),
        Qualified::Other(data) => {
            debug!(
                len = data.len(),
                "ROSE: Qualified data for a user that carries no PID; dropped"
            );
            None
        }
    }
}

/// What `from` says goes to `to` while `to` takes it, and once `from`
/// ends and everything it said has gone, `to` is asked to end.
fn pass(from: &mut End, to: &End) {
    while from.hands_on(to) {
        if from.ended.is_some() {
            if !std::mem::replace(&mut from.let_go, true) {
                let _ = to.writer.disconnect();
            }
            return;
        }
        // A session gone without saying why went as a failed link does.
        let said =
            from.reader.try_recv().unwrap_or(Some(Received::Closed(session::Closed::LinkFailure)));
        let Some(said) = said else { return };
        from.hears(said);
    }
}

fn reason(why: session::Closed) -> Option<String> {
    use session::Closed;
    let cause = match why {
        Closed::Timeout => return Some("timed out".to_owned()),
        Closed::NoRoute => Cause::NotObtainable,
        Closed::LinkFailure => Cause::OutOfOrder,
        Closed::Busy | Closed::NoRoom => Cause::NetworkCongestion,
        Closed::Cleared { cause, local, .. } if !local || cause == Cause::OutOfOrder => cause,
        Closed::Normal
        | Closed::Local
        | Closed::NoLink
        | Closed::Cleared { .. }
        | Closed::Reset
        | Closed::FrameReject
        | Closed::Idle
        | Closed::DaemonShutdown
        | Closed::InternodeLink
        | Closed::AlreadyLinked => return None,
    };
    Some(cause.to_string())
}

/// The line a user whose call through this switch was not put through
/// is told before its link comes down, naming the station it called
/// and why, as a node tells a connect that failed (LinBPQ's "*** Failure
/// with").
fn failure(called: station::Id, why: impl std::fmt::Display) -> Request {
    let line = Bytes::from(format!("*** Failure with {called}: {why}\r"));
    Request::Data { pid: Pid::NoLayer3, data: line }
}

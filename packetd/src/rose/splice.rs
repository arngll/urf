// SPDX-License-Identifier: ISC

//! A user's AX.25 link spliced to a ROSE call: what one side says goes
//! to the other, in order, while the other takes it, and a side that
//! ends ends the other once everything it said has gone (W2VY, "The
//! ROSE X.25 Packet Switch", 1989, Addressing, USERPORT;
//! `docs/formal/rose_splice.tla`).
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
use urf_protocol::ax25::Pid;

use super::{CallKey, Setting};
use crate::served::Held;
use crate::session::{self, NotTaken, Received};

/// One side of a splice: its session, what it said that the other side
/// has not yet taken, whether it has said it is up, and why it ended,
/// once it has.
struct End {
    reader: session::Reader,
    writer: session::Writer,
    held: Option<Bytes>,
    up: bool,
    ended: Option<session::Closed>,
}

impl End {
    fn new(session: session::Session) -> Self {
        let (reader, writer) = session.split();
        Self { reader, writer, held: None, up: false, ended: None }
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
    pub(super) fn new(call: session::Session, user: session::Session) -> Self {
        Self { call: End::new(call), user: End::new(user), holding: None }
    }

    /// Splice them, the call held unanswered until the user's link is
    /// up.
    pub(super) fn holding(
        call: session::Session,
        user: session::Session,
        unanswered: Unanswered,
    ) -> Self {
        Self { holding: Some(unanswered), ..Self::new(call, user) }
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

/// What `from` says goes to `to` while `to` takes it, and once `from`
/// ends and everything it said has gone, `to` is asked to end.
fn pass(from: &mut End, to: &End) {
    loop {
        if let Some(data) = from.held.take() {
            match to.writer.try_send(Pid::NoLayer3, data) {
                Ok(()) | Err(NotTaken::Gone) => {}
                Err(NotTaken::Full(data)) => {
                    from.held = Some(data);
                    return;
                }
            }
        }
        if from.ended.is_some() {
            return;
        }
        // A session gone without saying why went as a failed link does.
        let said =
            from.reader.try_recv().unwrap_or(Some(Received::Closed(session::Closed::LinkFailure)));
        match said {
            Some(Received::Data { data, .. } | Received::Qualified(data)) => from.held = Some(data),
            Some(Received::Connected(_)) => from.up = true,
            Some(Received::Progress(_) | Received::Reset(_) | Received::Lost(_)) => {}
            Some(Received::Closed(why)) => {
                from.ended = Some(why);
                let _ = to.writer.disconnect();
                return;
            }
            None => return,
        }
    }
}

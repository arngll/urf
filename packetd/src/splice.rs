// SPDX-License-Identifier: ISC

//! Two sessions spliced: what one side says goes to the other, in order,
//! while the other takes it, and a side that ends ends the other once
//! everything it said has gone.
//!
//! Each side is a session's end, as a client holds one.  So a slow side
//! is slowed the way a slow client is.

use crate::session::{self, NotTaken, Received, Request};

pub(crate) trait Side {
    fn asks(&self, said: Received) -> Option<Request>;

    fn last_words(&self, why: session::Closed, was_up: bool) -> Option<Request>;
}

/// One side of a splice: its session, what it said that the other side
/// has not yet taken, whether it has said it is up, and why it ended,
/// once it has.
struct End<S> {
    reader: session::Reader,
    writer: session::Writer,
    held: Option<Request>,
    up: bool,
    ended: Option<session::Closed>,
    let_go: bool,
    side: S,
}

impl<S: Side> End<S> {
    fn new(side: S, session: session::Session) -> Self {
        let (reader, writer) = session.split();
        Self { reader, writer, held: None, up: false, ended: None, let_go: false, side }
    }

    fn hands_on<T>(&mut self, to: &End<T>) -> bool {
        let Some(request) = self.held.take() else { return true };
        if let Err(NotTaken::Full(request)) = to.writer.try_ask(request) {
            self.held = Some(request);
        }
        self.held.is_none()
    }

    fn hears(&mut self, said: Received) {
        self.held = match said {
            Received::Connected(_) => {
                self.up = true;
                None
            }
            Received::Closed(why) => {
                self.ended = Some(why);
                self.side.last_words(why, self.up)
            }
            said => self.side.asks(said),
        }
    }
}

/// A call and a link, spliced.
pub(crate) struct Splice<C, L, H> {
    call: End<C>,
    link: End<L>,
    /// The call held unanswered until the link is up.
    holding: Option<H>,
}

/// What became of a call held for a link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Answer {
    /// The link is up: the call is accepted.
    Answered,
    /// The station called refused the link.
    Refused,
    /// The station called never answered, or the link failed first.
    Absent,
}

impl<C: Side, L: Side, H> Splice<C, L, H> {
    pub(crate) fn new(call: (C, session::Session), link: (L, session::Session)) -> Self {
        Self { call: End::new(call.0, call.1), link: End::new(link.0, link.1), holding: None }
    }

    /// Splice them, the call held unanswered until the link is up.
    pub(crate) fn holding(
        call: (C, session::Session),
        link: (L, session::Session),
        unanswered: H,
    ) -> Self {
        Self { holding: Some(unanswered), ..Self::new(call, link) }
    }

    pub(crate) fn given_up(&mut self, gone: impl FnOnce(&mut H) -> bool) -> Option<H> {
        self.holding.take_if(gone)
    }

    /// Pass what each side has said to the other, as far as it takes
    /// it.  Whether the splice is over: both sides have ended.
    pub(crate) fn pump(&mut self) -> bool {
        pass(&mut self.call, &self.link);
        pass(&mut self.link, &self.call);
        self.call.ended.is_some() && self.link.ended.is_some()
    }

    /// The held call and what became of it, once the link is up
    /// or has ended, whether or not it came up first.
    pub(crate) fn answered(&mut self) -> Option<(H, Answer)> {
        if self.call.ended.is_some() {
            return None;
        }
        // A link that came up and ended before this look has ended:
        // accepting the call then would leave it with no link to splice
        // it to.
        let answer = match self.link.ended {
            Some(
                session::Closed::Timeout | session::Closed::NoRoute | session::Closed::LinkFailure,
            ) => Answer::Absent,
            Some(_) => Answer::Refused,
            None if self.link.up => Answer::Answered,
            None => return None,
        };
        self.holding.take().map(|unanswered| (unanswered, answer))
    }
}

/// What `from` says goes to `to` while `to` takes it, and once `from`
/// ends and everything it said has gone, `to` is asked to end.
fn pass<S: Side, T>(from: &mut End<S>, to: &End<T>) {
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

// SPDX-License-Identifier: MIT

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
//!
//! Design: [architecture](../../docs/design/ax25-netrom-architecture.md), rose.

use bytes::Bytes;
use protocol::ax25::Pid;

use crate::session::{self, NotTaken, Received};

/// One side of a splice: its session, what it said that the other side
/// has not yet taken, and whether it has ended.
struct End {
    reader: session::Reader,
    writer: session::Writer,
    held: Option<Bytes>,
    ended: bool,
}

impl End {
    fn new(session: session::Session) -> Self {
        let (reader, writer) = session.split();
        Self {
            reader,
            writer,
            held: None,
            ended: false,
        }
    }
}

/// A user's link and a ROSE call, spliced.
pub(super) struct Splice {
    call: End,
    user: End,
}

impl Splice {
    /// Splice the call's session end `call` to the user's link's `user`.
    pub(super) fn new(call: session::Session, user: session::Session) -> Self {
        Self {
            call: End::new(call),
            user: End::new(user),
        }
    }

    /// Pass what each side has said to the other, as far as it takes
    /// it.  Whether the splice is over: both sides have ended.
    pub(super) fn pump(&mut self) -> bool {
        pass(&mut self.call, &self.user);
        pass(&mut self.user, &self.call);
        self.call.ended && self.user.ended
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
        if from.ended {
            return;
        }
        match from.reader.try_recv() {
            Ok(Some(Received::Data { data, .. })) => from.held = Some(data),
            Ok(Some(Received::Connected | Received::Reset(_) | Received::Lost(_))) => {}
            Ok(Some(Received::Closed(_))) | Err(session::Gone) => {
                from.ended = true;
                let _ = to.writer.disconnect();
                return;
            }
            Ok(None) => return,
        }
    }
}

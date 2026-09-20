// SPDX-License-Identifier: MIT

//! A session attached to a circuit, and what the circuit delivered
//! while the session had no room.
//!
//! The router and the ROSE thread both serve sessions this way, and
//! both had their own copy of it.  ROSE's had lost the ordering
//! guard, so data that arrived while something was already kept went
//! to the session in front of it (ukza-6tc.8).  Written once, in
//! order, here.

use std::collections::VecDeque;

use bytes::Bytes;
use protocol::ax25::Pid;

use crate::session::{self, Attachment, Received};

/// What became of something handed to a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Handed {
    /// It went to the session.
    Sent,
    /// The session had no room for it.  What each caller does then is
    /// its own: [`deliver`](Served::deliver) keeps the data, in
    /// order, and the far end is owed a choke; [`tell`](Served::tell)
    /// drops what it was telling, there being nowhere for it to wait.
    NoRoom,
    /// The session let go: the circuit has nobody to serve.
    Gone,
}

/// A circuit's session, and what is waiting for it.
pub(crate) struct Served {
    attachment: Attachment,
    /// What the circuit delivered while the session had no room.
    pending: VecDeque<Bytes>,
}

impl Served {
    pub(crate) fn new(attachment: Attachment) -> Self {
        Self {
            attachment,
            pending: VecDeque::new(),
        }
    }

    /// The attachment, for reading what the session asks of its
    /// circuit.
    pub(crate) fn attachment(&self) -> &Attachment {
        &self.attachment
    }

    /// Drop what was kept: there is no longer anyone to take it.
    pub(crate) fn discard(&mut self) {
        self.pending.clear();
    }

    /// Tell the session its circuit is gone.
    ///
    /// Consumes it: nothing is delivered after, and what was kept for
    /// a session that is being closed has nowhere to go.
    pub(crate) fn send_closed(self, why: session::Closed) {
        self.attachment.send_closed(why);
    }

    /// Whether anything is waiting for the session to make room.
    pub(crate) fn waiting(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Tell the session something that is not data.
    ///
    /// Nothing is kept: an indication is about now, and the data it
    /// concerns is ordered by [`deliver`](Self::deliver).
    pub(crate) fn tell(&mut self, what: Received) -> Handed {
        match self.attachment.room() {
            Ok(Some(slot)) => {
                slot.send(what);
                Handed::Sent
            }
            Ok(None) => Handed::NoRoom,
            Err(session::Gone) => Handed::Gone,
        }
    }

    /// Data the circuit delivered: to the session while it has room,
    /// and kept while it has none.
    ///
    /// Anything already kept goes first.  A session that made room
    /// between one delivery and the next would otherwise be handed
    /// what arrived last.
    pub(crate) fn deliver(&mut self, data: Bytes) -> Handed {
        if self.waiting() {
            self.pending.push_back(data);
            return Handed::NoRoom;
        }
        match self.attachment.room() {
            Ok(Some(slot)) => {
                slot.send(Received::Data {
                    pid: Pid::NoLayer3,
                    data,
                });
                Handed::Sent
            }
            Ok(None) => {
                self.pending.push_back(data);
                Handed::NoRoom
            }
            Err(session::Gone) => Handed::Gone,
        }
    }

    /// What was kept, as far as the session will take it.
    ///
    /// `Sent` says it is empty, and the far end may be let go again;
    /// `NoRoom` that some is still waiting.
    pub(crate) fn drain(&mut self) -> Handed {
        while let Some(data) = self.pending.pop_front() {
            match self.attachment.room() {
                Ok(Some(slot)) => {
                    slot.send(Received::Data {
                        pid: Pid::NoLayer3,
                        data,
                    });
                }
                Ok(None) => {
                    self.pending.push_front(data);
                    return Handed::NoRoom;
                }
                Err(session::Gone) => {
                    self.pending.push_front(data);
                    return Handed::Gone;
                }
            }
        }
        Handed::Sent
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deliver until the session's channel will take no more; what
    /// was sent, in order.
    fn fill(served: &mut Served) -> Vec<Bytes> {
        let mut sent = Vec::new();
        loop {
            let data = Bytes::from(format!("{}", sent.len()));
            match served.deliver(data.clone()) {
                Handed::Sent => sent.push(data),
                Handed::NoRoom => return sent,
                Handed::Gone => panic!("the session is here"),
            }
            assert!(sent.len() < 1000, "the channel should fill");
        }
    }

    #[tokio::test]
    async fn what_is_kept_goes_before_what_comes_after_it() {
        let (attachment, session) = crate::session::attach();
        let mut served = Served::new(attachment);
        let sent = fill(&mut served);
        assert!(served.waiting(), "the one that did not fit is kept");

        // The session reads one, so there is room again.
        let (mut reader, _writer) = session.split();
        assert!(matches!(reader.recv().await, Some(Received::Data { .. })));

        assert_eq!(
            served.deliver(Bytes::from_static(b"after")),
            Handed::NoRoom,
            "what arrives while something is kept goes behind it"
        );

        // Everything the session takes is in the order the circuit
        // delivered it: what was sent, then what was kept, then what
        // arrived after that.
        let mut wanted: Vec<Bytes> = sent[1..].to_vec();
        wanted.push(Bytes::from(format!("{}", sent.len())));
        wanted.push(Bytes::from_static(b"after"));

        let mut read = Vec::new();
        while read.len() < wanted.len() {
            served.drain();
            match reader.recv().await {
                Some(Received::Data { data, .. }) => read.push(data),
                other => panic!("the session should still be reading: {other:?}"),
            }
        }
        assert_eq!(read, wanted);
    }

    #[tokio::test]
    async fn a_session_that_let_go_is_said_to_be_gone() {
        let (attachment, session) = crate::session::attach();
        let mut served = Served::new(attachment);
        drop(session);
        assert_eq!(served.deliver(Bytes::from_static(b"nobody")), Handed::Gone);
        assert_eq!(served.tell(Received::Connected), Handed::Gone);
    }

    #[tokio::test]
    async fn nothing_kept_is_drained_at_once() {
        let (attachment, _session) = crate::session::attach();
        let mut served = Served::new(attachment);
        assert!(!served.waiting());
        assert_eq!(served.drain(), Handed::Sent);
    }
}

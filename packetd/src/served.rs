// SPDX-License-Identifier: MIT

//! Serving a session over a circuit: what it has not taken yet, and
//! waiting for whichever of them speaks first.
//!
//! The router and the ROSE thread both serve sessions this way, and
//! both had their own copy of it.  ROSE's had lost the ordering
//! guard, so data that arrived while something was already kept went
//! to the session in front of it (ukza-6tc.8).  Written once, in
//! order, here.

use std::collections::VecDeque;
use std::time::Duration;

use bytes::Bytes;
use crossbeam_channel::Receiver;
use protocol::ax25::Pid;

use crate::session::{self, Attachment, Received, Request};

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

/// Serving sessions over what a thread drives -- circuits, calls --
/// keyed by `K`: what is said to a session, what is delivered to it
/// and kept while it has no room, and what becomes of the circuit
/// when the session cannot take more or has gone.
///
/// The router and ROSE both did this, the same way, around
/// [`Served`]; what differs between them is below the line, and the
/// rest is written once above it (ukza-1nl.21).
pub(crate) trait Serving<K: Copy> {
    /// What is served on `key`, while anything is.
    fn served_mut(&mut self, key: K) -> Option<&mut Served>;

    /// The keys with something kept for their session.
    fn waiting(&self) -> Vec<K>;

    /// Tell the circuit at `key` whether its session has room.
    fn room(&mut self, key: K, has_room: bool);

    /// The session let go of `key`: the circuit comes down after it.
    fn session_gone(&mut self, key: K);

    /// The session at `key` was not reading, so what it was told is
    /// lost.
    fn not_told(&self, key: K);

    /// Say something to a circuit's session, if it has room to hear.
    fn tell(&mut self, key: K, what: Received) {
        let handed = match self.served_mut(key) {
            Some(served) => served.tell(what),
            None => return,
        };
        match handed {
            Handed::Sent => {}
            Handed::NoRoom => self.not_told(key),
            Handed::Gone => self.session_gone(key),
        }
    }

    /// Data the circuit delivered: to the session while it has room,
    /// and kept, with the circuit told so, while it has none.
    fn deliver(&mut self, key: K, data: Bytes) {
        let handed = match self.served_mut(key) {
            Some(served) => served.deliver(data),
            None => return,
        };
        match handed {
            Handed::Sent => {}
            // Held back while the session catches up.  Saying so again
            // for what queues behind the first costs nothing: a
            // circuit already choked produces no effects.
            Handed::NoRoom => self.room(key, false),
            Handed::Gone => self.session_gone(key),
        }
    }

    /// What was kept goes on as the sessions make room, and a circuit
    /// whose session caught up is told it has room again.
    fn deliver_pending(&mut self) {
        for key in self.waiting() {
            let handed = match self.served_mut(key) {
                Some(served) => served.drain(),
                None => continue,
            };
            match handed {
                Handed::Sent => self.room(key, true),
                Handed::NoRoom => {}
                Handed::Gone => self.session_gone(key),
            }
        }
    }
}

/// What a driver's loop woke for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Picked<K> {
    /// A frame off the switch.
    Tap,
    /// A command from the session server.
    Command,
    /// This session asked something of its circuit.
    Session(K),
    /// The timeout expired first.
    Nothing,
}

/// Wait for the tap, a command, or one of the sessions, whichever
/// speaks first.
///
/// The index arithmetic is the reason this is one function: the
/// router and the ROSE thread both register the tap, then the
/// commands, then a receiver per session, and both recover the key
/// by subtracting the first session's index.  Getting that wrong
/// wakes the wrong circuit, quietly.
pub(crate) fn pick<T, C, K: Copy>(
    tap: &Receiver<T>,
    commands: &Receiver<C>,
    requests: &[(K, Receiver<Request>)],
    timeout: Duration,
) -> Picked<K> {
    let mut select = crossbeam_channel::Select::new();
    let tap = select.recv(tap);
    let commands = select.recv(commands);
    let first = requests
        .first()
        .map(|(_, rx)| select.recv(rx))
        .unwrap_or(usize::MAX);
    for (_, rx) in requests.iter().skip(1) {
        select.recv(rx);
    }
    match select.ready_timeout(timeout) {
        Ok(i) if i == tap => Picked::Tap,
        Ok(i) if i == commands => Picked::Command,
        Ok(i) => Picked::Session(requests[i - first].0),
        Err(_) => Picked::Nothing,
    }
}

#[cfg(test)]
mod picking {
    use super::*;

    fn request() -> Request {
        Request::Data {
            pid: Pid::NoLayer3,
            data: Bytes::from_static(b"x"),
        }
    }

    #[test]
    fn the_session_that_spoke_is_the_one_named() {
        let (_tap_tx, tap) = crossbeam_channel::unbounded::<u8>();
        let (_cmd_tx, commands) = crossbeam_channel::unbounded::<u8>();
        let (one_tx, one) = crossbeam_channel::unbounded();
        let (two_tx, two) = crossbeam_channel::unbounded();
        let (three_tx, three) = crossbeam_channel::unbounded();
        let requests = std::vec![("one", one), ("two", two), ("three", three)];

        let wait = Duration::from_millis(50);
        assert_eq!(pick(&tap, &commands, &requests, wait), Picked::Nothing);

        two_tx.send(request()).unwrap();
        assert_eq!(
            pick(&tap, &commands, &requests, wait),
            Picked::Session("two"),
            "the second session, not the first"
        );
        requests[1].1.recv().unwrap();

        three_tx.send(request()).unwrap();
        assert_eq!(
            pick(&tap, &commands, &requests, wait),
            Picked::Session("three")
        );
        requests[2].1.recv().unwrap();

        one_tx.send(request()).unwrap();
        assert_eq!(
            pick(&tap, &commands, &requests, wait),
            Picked::Session("one")
        );
    }

    #[test]
    fn the_tap_and_the_commands_are_told_apart_with_no_sessions() {
        let (tap_tx, tap) = crossbeam_channel::unbounded::<u8>();
        let (cmd_tx, commands) = crossbeam_channel::unbounded::<u8>();
        let none: std::vec::Vec<(u8, Receiver<Request>)> = std::vec::Vec::new();
        let wait = Duration::from_millis(50);

        tap_tx.send(1).unwrap();
        assert_eq!(pick(&tap, &commands, &none, wait), Picked::Tap);
        tap.recv().unwrap();

        cmd_tx.send(1).unwrap();
        assert_eq!(pick(&tap, &commands, &none, wait), Picked::Command);
    }
}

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

    /// The least a thread serving sessions is: a table of them.
    struct Table {
        served: std::collections::BTreeMap<u8, Served>,
    }

    impl Serving<u8> for Table {
        fn served_mut(&mut self, key: u8) -> Option<&mut Served> {
            self.served.get_mut(&key)
        }
        fn served_all(&self) -> impl Iterator<Item = (u8, &Served)> {
            self.served.iter().map(|(k, s)| (*k, s))
        }
        fn served_remove(&mut self, key: u8) -> Option<Served> {
            self.served.remove(&key)
        }
        fn room(&mut self, _: u8, _: bool) {}
        fn session_gone(&mut self, _: u8) {}
        fn not_told(&self, _: u8) {}
    }

    #[tokio::test]
    async fn a_closed_circuit_tells_its_session_why_and_serves_it_no_more() {
        let (attachment, mut session) = crate::session::attach();
        let mut table = Table {
            served: [(7, Served::new(attachment))].into_iter().collect(),
        };
        table.session_closed(7, session::Closed::LinkFailure);
        assert_eq!(
            session.try_recv(),
            Some(Received::Closed(session::Closed::LinkFailure))
        );
        assert_eq!(table.served_all().count(), 0);
        table.session_closed(7, session::Closed::Normal);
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

    /// Everything served, by key.
    fn served_all(&self) -> impl Iterator<Item = (K, &Served)>;

    /// Stop serving `key`: what was served, for the caller to close.
    fn served_remove(&mut self, key: K) -> Option<Served>;

    /// The keys with something kept for their session.
    fn waiting(&self) -> Vec<K> {
        self.served_all()
            .filter(|(_, served)| served.waiting())
            .map(|(key, _)| key)
            .collect()
    }

    /// The requests of every served session `admitted` says to hear
    /// from: what a driver's loop waits on beside its tap and its
    /// commands.
    fn requests(
        &self,
        admitted: impl Fn(K) -> bool,
    ) -> Vec<(K, crossbeam_channel::Receiver<Request>)> {
        self.served_all()
            .filter(|(key, _)| admitted(*key))
            .map(|(key, served)| (key, served.attachment().requests().clone()))
            .collect()
    }

    /// Tell the circuit at `key` whether its session has room.
    fn room(&mut self, key: K, has_room: bool);

    /// The session let go of `key`: the circuit comes down after it.
    fn session_gone(&mut self, key: K);

    /// The session at `key` was not reading, so what it was told is
    /// lost.
    fn not_told(&self, key: K);

    /// The circuit at `key` is over, `why`: its session is told and
    /// served no more.  Its timers are the thread's own to cancel.
    fn session_closed(&mut self, key: K, why: session::Closed) {
        if let Some(served) = self.served_remove(key) {
            served.send_closed(why);
        }
    }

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

/// What a driver's loop woke for, with what woke it.
#[derive(Debug)]
pub(crate) enum Picked<T, C, K> {
    /// A frame off the switch.
    Tap(T),
    /// The switch is gone.
    TapGone,
    /// A command from the session server.
    Command(C),
    /// The session server is gone.
    CommandsGone,
    /// This session asked something of its circuit, or let go of it.
    Session(K, Result<Request, session::Gone>),
    /// The timeout expired first.
    Nothing,
}

/// Wait for the tap, a command, or one of the sessions, whichever
/// speaks first, and take what it said.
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
) -> Picked<T, C, K> {
    let mut select = crossbeam_channel::Select::new();
    let tap_at = select.recv(tap);
    let commands_at = select.recv(commands);
    let first = requests
        .first()
        .map_or(usize::MAX, |(_, rx)| select.recv(rx));
    for (_, rx) in requests.iter().skip(1) {
        select.recv(rx);
    }
    let Ok(ready) = select.select_timeout(timeout) else {
        return Picked::Nothing;
    };
    let at = ready.index();
    if at == tap_at {
        return ready.recv(tap).map_or(Picked::TapGone, Picked::Tap);
    }
    if at == commands_at {
        return ready
            .recv(commands)
            .map_or(Picked::CommandsGone, Picked::Command);
    }
    let (key, rx) = &requests[at - first];
    Picked::Session(*key, ready.recv(rx).map_err(|_| session::Gone))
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
    fn the_session_that_spoke_is_the_one_named_and_what_it_said_comes_too() {
        let (_tap_tx, tap) = crossbeam_channel::unbounded::<u8>();
        let (_cmd_tx, commands) = crossbeam_channel::unbounded::<u8>();
        let (one_tx, one) = crossbeam_channel::unbounded();
        let (two_tx, two) = crossbeam_channel::unbounded();
        let (three_tx, three) = crossbeam_channel::unbounded();
        let requests = std::vec![("one", one), ("two", two), ("three", three)];

        let wait = Duration::from_millis(50);
        assert!(matches!(
            pick(&tap, &commands, &requests, wait),
            Picked::Nothing
        ));

        two_tx.send(request()).unwrap();
        assert!(
            matches!(
                pick(&tap, &commands, &requests, wait),
                Picked::Session("two", Ok(Request::Data { .. }))
            ),
            "the second session, not the first, and taken"
        );
        assert!(requests[1].1.is_empty(), "taken, not left to be read again");

        three_tx.send(Request::Disconnect).unwrap();
        assert!(matches!(
            pick(&tap, &commands, &requests, wait),
            Picked::Session("three", Ok(Request::Disconnect))
        ));

        drop(one_tx);
        assert!(
            matches!(
                pick(&tap, &commands, &requests, wait),
                Picked::Session("one", Err(session::Gone))
            ),
            "a session that let go is said to have"
        );
    }

    #[test]
    fn the_tap_and_the_commands_are_told_apart_with_no_sessions() {
        let (tap_tx, tap) = crossbeam_channel::unbounded::<u8>();
        let (cmd_tx, commands) = crossbeam_channel::unbounded::<u8>();
        let none: std::vec::Vec<(u8, Receiver<Request>)> = std::vec::Vec::new();
        let wait = Duration::from_millis(50);

        tap_tx.send(1).unwrap();
        assert!(matches!(pick(&tap, &commands, &none, wait), Picked::Tap(1)));

        cmd_tx.send(2).unwrap();
        assert!(matches!(
            pick(&tap, &commands, &none, wait),
            Picked::Command(2)
        ));

        // A channel gone is picked as gone every time until the caller
        // drops it from the set, as the loops do by stopping; so each
        // is seen gone on its own here.
        drop(tap_tx);
        assert!(matches!(
            pick(&tap, &commands, &none, wait),
            Picked::TapGone
        ));
        drop(cmd_tx);
        assert!(matches!(
            pick(&tap, &commands, &none, wait),
            Picked::TapGone | Picked::CommandsGone
        ));
    }

    #[test]
    fn the_commands_gone_is_said_while_the_tap_is_still_there() {
        let (_tap_tx, tap) = crossbeam_channel::unbounded::<u8>();
        let (cmd_tx, commands) = crossbeam_channel::unbounded::<u8>();
        let none: std::vec::Vec<(u8, Receiver<Request>)> = std::vec::Vec::new();
        drop(cmd_tx);
        assert!(matches!(
            pick(&tap, &commands, &none, Duration::from_millis(50)),
            Picked::CommandsGone
        ));
    }
}

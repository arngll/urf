// SPDX-License-Identifier: ISC

//! Serving a session over a circuit: what it has not taken yet, and
//! waiting for whichever of them speaks first.
//!
//! The router and the ROSE thread both serve sessions this way, and
//! both had their own copy of it.  ROSE's had lost the ordering
//! guard, so data that arrived while something was already kept went
//! to the session in front of it (ukza-6tc.8).  Written once, in
//! order, here.

use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

use bytes::Bytes;
use crossbeam_channel::Receiver;
use urf_protocol::ax25::Pid;

use urf::wire::Settings;

use crate::session::{self, Attachment, Clear, Received, Request, Session};

/// How often the links are polled when nothing else happens.
pub(crate) const POLL: Duration = Duration::from_millis(200);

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
        Self { attachment, pending: VecDeque::new() }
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

    pub(crate) fn progress(&self, progress: session::Progress) {
        self.attachment.progress(progress);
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
                slot.send(Received::Data { pid: Pid::NoLayer3, data });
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
                    slot.send(Received::Data { pid: Pid::NoLayer3, data });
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

pub(crate) const DRAIN_DEADLINE: Duration = Duration::from_secs(180);

struct Closing {
    served: Served,
    why: session::Closed,
    until: Instant,
}

#[derive(Default)]
pub(crate) struct Closings(Vec<Closing>);

impl Closings {
    fn park(&mut self, served: Served, why: session::Closed, until: Instant) {
        self.0.push(Closing { served, why, until });
    }

    fn drain(&mut self, now: Instant) {
        for mut closing in std::mem::take(&mut self.0) {
            match closing.served.drain() {
                Handed::NoRoom if now < closing.until => self.0.push(closing),
                Handed::Gone => {}
                Handed::Sent | Handed::NoRoom => closing.served.send_closed(closing.why),
            }
        }
    }

    pub(crate) fn close_all(&mut self) {
        for closing in std::mem::take(&mut self.0) {
            closing.served.send_closed(closing.why);
        }
    }
}

#[cfg(test)]
mod tests;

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

    fn closings(&mut self) -> &mut Closings;

    fn now(&self) -> Instant;

    /// The keys with something kept for their session.
    fn waiting(&self) -> Vec<K> {
        self.served_all().filter(|(_, served)| served.waiting()).map(|(key, _)| key).collect()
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
            let now = self.now();
            let closings = self.closings();
            closings.park(served, why, now + DRAIN_DEADLINE);
            closings.drain(now);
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
        let now = self.now();
        self.closings().drain(now);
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
    let first = requests.first().map_or(usize::MAX, |(_, rx)| select.recv(rx));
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
        return ready.recv(commands).map_or(Picked::CommandsGone, Picked::Command);
    }
    let (key, rx) = &requests[at - first];
    Picked::Session(*key, ready.recv(rx).map_err(|_| session::Gone))
}

#[cfg(test)]
mod picking_tests;

enum Answered<K, S> {
    Accept(K, u64, Reply, Settings<S>),
    Refuse(K, u64, Option<Clear>),
}

pub(crate) struct Reply(tokio::sync::oneshot::Sender<Option<Session>>);

impl Reply {
    pub(crate) fn send(self, session: Option<Session>) {
        let _ = self.0.send(session);
    }
}

pub(crate) enum Decision<S> {
    Accept(Reply, Settings<S>),
    Refuse(Option<Clear>),
}

type Answering<S> = Box<dyn FnOnce(Decision<S>) + Send>;

pub(crate) struct Held<S> {
    answering: Option<Answering<S>>,
    abandoned: tokio::sync::oneshot::Receiver<session::Closed>,
}

pub(crate) struct Abandoning(tokio::sync::oneshot::Sender<session::Closed>);

impl Abandoning {
    pub(crate) fn abandon(self, why: session::Closed) {
        let _ = self.0.send(why);
    }
}

impl<S: Send + 'static> Held<S> {
    pub(crate) fn new(answer: impl FnOnce(Decision<S>) + Send + 'static) -> (Self, Abandoning) {
        let (abandoning, abandoned) = tokio::sync::oneshot::channel();
        (Self { answering: Some(Box::new(answer)), abandoned }, Abandoning(abandoning))
    }

    #[cfg(test)]
    pub(crate) async fn abandoned(&mut self) -> session::Closed {
        (&mut self.abandoned).await.unwrap_or(session::Closed::DaemonShutdown)
    }

    pub(crate) async fn accept(
        mut self,
        settings: Settings<S>,
    ) -> Result<Session, session::Closed> {
        match self.accepted(settings).await {
            Ok(Some(session)) => Ok(session),
            Ok(None) | Err(_) => Err((&mut self.abandoned).await.unwrap_or(session::Closed::Busy)),
        }
    }

    #[cfg_attr(not(test), expect(dead_code))]
    pub(crate) fn refuse(mut self, clear: Option<Clear>) {
        if let Some(answer) = self.answering.take() {
            answer(Decision::Refuse(clear));
        }
    }

    #[cfg(test)]
    pub(crate) fn answer(mut self) -> tokio::sync::oneshot::Receiver<Option<Session>> {
        self.accepted(Settings::default())
    }

    pub(crate) fn without_settings(mut self) -> Held<()> {
        let answering = self.answering.take().map(|answer| -> Answering<()> {
            Box::new(move |decision| {
                answer(match decision {
                    Decision::Accept(reply, _) => Decision::Accept(reply, Settings::default()),
                    Decision::Refuse(clear) => Decision::Refuse(clear),
                });
            })
        });
        let (_, none) = tokio::sync::oneshot::channel();
        Held { answering, abandoned: std::mem::replace(&mut self.abandoned, none) }
    }

    fn accepted(
        &mut self,
        settings: Settings<S>,
    ) -> tokio::sync::oneshot::Receiver<Option<Session>> {
        let (reply, session) = tokio::sync::oneshot::channel();
        if let Some(answer) = self.answering.take() {
            answer(Decision::Accept(Reply(reply), settings));
        }
        session
    }
}

impl<S> Drop for Held<S> {
    fn drop(&mut self) {
        if let Some(answer) = self.answering.take() {
            answer(Decision::Refuse(None));
        }
    }
}

pub(crate) enum Answer<K, V, S> {
    Accept(K, V, Reply, #[expect(dead_code)] Settings<S>),
    Refuse(K, V, Option<Clear>),
}

type Channel<T> = (crossbeam_channel::Sender<T>, crossbeam_channel::Receiver<T>);

pub(crate) struct Holding<K: Copy, V, S> {
    answers: Channel<Answered<K, S>>,
    serial: u64,
    held: BTreeMap<K, (u64, V, Abandoning)>,
}

impl<K: Copy, V, S> Default for Holding<K, V, S> {
    fn default() -> Self {
        Self { answers: crossbeam_channel::unbounded(), serial: 0, held: BTreeMap::new() }
    }
}

impl<K: Copy + Ord + Send + 'static, V, S: Send + 'static> Holding<K, V, S> {
    pub(crate) fn hold(&mut self, key: K, value: V) -> Held<S> {
        self.serial += 1;
        let (answers, serial) = (self.answers.0.clone(), self.serial);
        let (held, abandoning) = Held::new(move |decision| {
            let _ = answers.send(match decision {
                Decision::Accept(reply, settings) => Answered::Accept(key, serial, reply, settings),
                Decision::Refuse(clear) => Answered::Refuse(key, serial, clear),
            });
        });
        self.held.insert(key, (serial, value, abandoning));
        held
    }

    pub(crate) fn abandon(&mut self, key: K, why: session::Closed) -> Option<V> {
        let (_, value, abandoning) = self.held.remove(&key)?;
        abandoning.abandon(why);
        Some(value)
    }

    pub(crate) fn release(&mut self, key: K) -> Option<V> {
        self.held.remove(&key).map(|(_, value, _)| value)
    }

    fn take(&mut self, key: K, serial: u64) -> Option<V> {
        if self.held.get(&key).is_none_or(|(held, ..)| *held != serial) {
            return None;
        }
        self.release(key)
    }

    pub(crate) fn next(&mut self) -> Option<Answer<K, V, S>> {
        while let Ok(answered) = self.answers.1.try_recv() {
            match answered {
                Answered::Accept(key, serial, reply, settings) => match self.take(key, serial) {
                    Some(value) => return Some(Answer::Accept(key, value, reply, settings)),
                    None => reply.send(None),
                },
                Answered::Refuse(key, serial, clear) => {
                    if let Some(value) = self.take(key, serial) {
                        return Some(Answer::Refuse(key, value, clear));
                    }
                }
            }
        }
        None
    }
}

pub(crate) trait Thread {
    type Tap;
    type Command;
    type Key;

    fn deadline(&self) -> Option<Instant>;

    fn pick(&self, timeout: Duration) -> Picked<Self::Tap, Self::Command, Self::Key>;

    fn step(&mut self, picked: Picked<Self::Tap, Self::Command, Self::Key>, now: Instant) -> bool;

    #[cfg(test)]
    fn poll(&self) -> Picked<Self::Tap, Self::Command, Self::Key> {
        self.pick(Duration::ZERO)
    }
}

pub(crate) fn run(thread: &mut impl Thread) {
    loop {
        let timeout = thread
            .deadline()
            .map_or(POLL, |at| at.saturating_duration_since(Instant::now()))
            .min(POLL);
        let picked = thread.pick(timeout);
        if !thread.step(picked, Instant::now()) {
            break;
        }
    }
}

pub(crate) fn spawn<H, T: Send + 'static>(
    name: &str,
    (handle, thread): (H, T),
    run: fn(T),
) -> std::io::Result<(H, std::thread::JoinHandle<()>)> {
    let thread = std::thread::Builder::new().name(name.into()).spawn(move || run(thread))?;
    Ok((handle, thread))
}

/// Join a thread that has been told to stop, and say whether it ended
/// on its own terms: a panic is logged here, once, and reported by
/// the process's exit status.
pub(crate) fn joined(what: &str, thread: std::thread::JoinHandle<()>) -> bool {
    match thread.join() {
        Ok(()) => true,
        Err(e) => {
            tracing::error!("{what} thread panicked: {e:?}");
            false
        }
    }
}

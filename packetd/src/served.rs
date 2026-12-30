// SPDX-License-Identifier: ISC

//! Serving a session over a circuit: what it has not taken yet, and
//! waiting for whichever of them speaks first.
//!
//! The router and the ROSE thread both serve sessions this way,
//! written once, in order, here.

use std::collections::{BTreeMap, VecDeque};
use std::num::NonZeroUsize;
use std::time::{Duration, Instant};

use crossbeam_channel::Receiver;

use urf::packet::wire::{Bounded, Settings};

use crate::session::{
    self, Asked, Attachment, Call, Clear, Figures, Received, Request, Sending, Session,
};
use crate::switch::LinkKey;

type Slot = tokio::sync::mpsc::OwnedPermit<Received>;

/// How often the links are polled when nothing else happens.
pub(crate) const POLL: Duration = Duration::from_millis(200);

/// What became of something handed to a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Handed {
    /// It went to the session.
    Sent,
    /// The session had no room for it.  It is kept, in order, and the
    /// far end is owed a choke.
    NoRoom,
    /// The session let go: the circuit has nobody to serve.
    Gone,
}

mod assembly;

use assembly::Assembly;
pub(crate) use assembly::LARGEST_PACKET;
pub(crate) use assembly::Piece;

/// A circuit's session, and what is waiting for it.
pub(crate) struct Served {
    attachment: Option<Attachment>,
    /// What the circuit delivered while the session had no room.
    pending: VecDeque<Received>,
    assembly: Assembly,
    figures: Figures,
}

impl Served {
    pub(crate) fn new(attachment: Attachment) -> Self {
        Self {
            attachment: Some(attachment),
            pending: VecDeque::new(),
            assembly: Assembly::default(),
            figures: Figures::default(),
        }
    }

    pub(crate) fn took(&mut self) {
        self.figures.taken += 1;
    }

    pub(crate) fn acknowledged(&mut self, writes: u64) {
        self.figures.acknowledged = writes;
    }

    pub(crate) fn heard(&mut self, at: Instant) {
        self.figures.frames.hear(at);
    }

    pub(crate) fn sent(&mut self, reject: bool) {
        self.figures.frames.send(reject);
    }

    pub(crate) fn was_reset(&mut self) {
        self.figures.resets += 1;
    }

    pub(crate) fn report(&mut self, sent_again: u64, sending: Sending) {
        self.figures.frames.again = sent_again;
        self.figures.sending = sending;
        self.report_frames();
    }

    pub(crate) fn report_call(&mut self, call: Option<Call>) {
        self.figures.call = call;
    }

    pub(crate) fn report_cut_size(&mut self, size: NonZeroUsize) {
        let size = u32::try_from(size.get()).ok().and_then(Bounded::new);
        if self.figures.effective_packet_size != size {
            self.figures.effective_packet_size = size;
            self.report_frames();
        }
    }

    pub(crate) fn report_through(&mut self, through: LinkKey) {
        if self.figures.through != Some(through) {
            self.figures.through = Some(through);
            self.report_frames();
        }
    }

    pub(crate) fn report_frames(&self) {
        if let Some(attachment) = &self.attachment {
            attachment.report_figures(self.figures);
        }
    }

    /// The attachment, for reading what the session asks of its
    /// circuit.
    pub(crate) fn attachment(&self) -> Option<&Attachment> {
        self.attachment.as_ref()
    }

    pub(crate) fn has_asked(&self) -> bool {
        self.attachment.as_ref().is_some_and(|attachment| !attachment.requests().is_empty())
    }

    /// Drop what was kept: there is no longer anyone to take it.
    pub(crate) fn let_go(&mut self) {
        self.attachment = None;
        self.pending.clear();
        self.assembly = Assembly::default();
    }

    /// Tell the session its circuit is gone, after what was kept for
    /// it.
    pub(crate) fn finish(&mut self, why: session::Closed) {
        self.pending.extend(self.assembly.cut_short());
        if let Some(attachment) = self.attachment.take() {
            attachment.finish(std::mem::take(&mut self.pending).into(), why);
        }
    }

    fn room(&self) -> Result<Option<Slot>, session::Gone> {
        self.attachment.as_ref().ok_or(session::Gone)?.room()
    }

    /// Whether anything is waiting for the session to make room.
    pub(crate) fn waiting(&self) -> bool {
        !self.pending.is_empty()
    }

    pub(crate) fn interrupt_waits(&self) -> bool {
        self.pending.iter().any(|what| matches!(what, Received::Interrupt(_)))
    }

    pub(crate) fn progress(&self, progress: session::Progress) {
        if let Some(attachment) = &self.attachment {
            attachment.progress(progress);
        }
    }

    pub(crate) fn drop_partial(&mut self) {
        self.assembly = Assembly::default();
    }

    /// Data the circuit delivered: to the session while it has room,
    /// and kept while it has none.
    ///
    /// Anything already kept goes first.  A session that made room
    /// between one delivery and the next would otherwise be handed
    /// what arrived last.
    pub(crate) fn deliver(&mut self, what: Received) -> Handed {
        self.deliver_all([what])
    }

    pub(crate) fn piece(&mut self, piece: Piece) -> Handed {
        let read = self.assembly.take(piece);
        self.deliver_all(read.into_iter().flatten())
    }

    pub(crate) fn reset(&mut self, why: session::Reset) -> Handed {
        let cut_short = self.assembly.cut_short();
        let handed = self.deliver_all(cut_short.into_iter().chain([Received::Reset(why)]));
        self.pending.retain(|what| !matches!(what, Received::Interrupt(_)));
        handed
    }

    fn deliver_all(&mut self, what: impl IntoIterator<Item = Received>) -> Handed {
        let behind = self.waiting();
        self.pending.extend(what);
        if behind { Handed::NoRoom } else { self.drain() }
    }

    /// What was kept, as far as the session will take it.
    ///
    /// `Sent` says it is empty, and the far end may be let go again;
    /// `NoRoom` that some is still waiting.
    pub(crate) fn drain(&mut self) -> Handed {
        while let Some(what) = self.pending.pop_front() {
            match self.room() {
                Ok(Some(slot)) => drop(slot.send(what)),
                Ok(None) => {
                    self.pending.push_front(what);
                    return Handed::NoRoom;
                }
                Err(session::Gone) => return Handed::Gone,
            }
        }
        Handed::Sent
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
/// rest is written once above it.
pub(crate) trait Serving<K: Copy> {
    /// What is served on `key`, while anything is.
    fn served_mut(&mut self, key: K) -> Option<&mut Served>;

    /// Everything served, by key.
    fn served_all(&self) -> impl Iterator<Item = (K, &Served)>;

    /// Stop serving `key`: what was served, for the caller to close.
    fn served_remove(&mut self, key: K) -> Option<Served>;

    /// The keys with something kept for their session.
    fn waiting(&self) -> Vec<K> {
        self.served_all().filter(|(_, served)| served.waiting()).map(|(key, _)| key).collect()
    }

    /// The requests of every served session that is leaving or that
    /// `admitted` says to hear from: what a driver's loop waits on
    /// beside its tap and its commands.
    fn requests(
        &self,
        admitted: impl Fn(K) -> bool,
    ) -> Vec<(K, crossbeam_channel::Receiver<Asked>)> {
        self.served_all()
            .filter_map(|(key, served)| Some((key, served.attachment()?)))
            .filter(|(key, attachment)| attachment.leaving() || admitted(*key))
            .map(|(key, attachment)| (key, attachment.requests().clone()))
            .collect()
    }

    fn aborts(&self) -> Vec<(K, Receiver<Option<Clear>>)> {
        self.served_all()
            .filter_map(|(key, served)| Some((key, served.attachment()?.aborts().clone())))
            .collect()
    }

    fn abort(&mut self, key: K, clear: Option<Clear>);

    fn aborted(&mut self, key: K, clear: Option<Clear>) {
        self.abort(key, clear);
        if let Some(served) = self.served_mut(key) {
            served.finish(session::Closed::Local);
        }
    }

    fn poll_aborts(&mut self) {
        for (key, aborts) in self.aborts() {
            if let Ok(clear) = aborts.try_recv() {
                self.aborted(key, clear);
            }
        }
    }

    /// Tell the circuit at `key` whether its session has room.
    fn room(&mut self, key: K, has_room: bool);

    /// The session let go of `key`: the circuit comes down after it.
    fn session_gone(&mut self, key: K);

    /// The circuit at `key` is over, `why`: its session is told and
    /// served no more.  Its timers are the thread's own to cancel.
    fn session_closed(&mut self, key: K, why: session::Closed) {
        if let Some(mut served) = self.served_remove(key) {
            served.finish(why);
        }
    }

    /// Data the circuit delivered: to the session while it has room,
    /// and kept, with the circuit told so, while it has none.
    fn deliver(&mut self, key: K, what: Received) {
        self.hand(key, |served| served.deliver(what));
    }

    fn hand(&mut self, key: K, over: impl FnOnce(&mut Served) -> Handed) {
        let handed = match self.served_mut(key) {
            Some(served) => over(served),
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
    Aborted(K, Option<Clear>),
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
/// commands, then two receivers per session, and both recover the key
/// by subtracting the first session's index.  Getting that wrong
/// wakes the wrong circuit, quietly.
pub(crate) fn pick<T, C, K: Copy>(
    tap: &Receiver<T>,
    commands: &Receiver<C>,
    aborts: &[(K, Receiver<Option<Clear>>)],
    requests: &[(K, Receiver<Asked>)],
    timeout: Duration,
) -> Picked<T, C, K> {
    let mut select = crossbeam_channel::Select::new();
    let tap_at = select.recv(tap);
    let commands_at = select.recv(commands);
    let first = commands_at + 1;
    for (_, rx) in aborts {
        select.recv(rx);
    }
    for (_, rx) in requests {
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
    if let Some((key, rx)) = aborts.get(at - first) {
        return ready.recv(rx).map_or(Picked::Nothing, |clear| Picked::Aborted(*key, clear));
    }
    let (key, rx) = &requests[at - first - aborts.len()];
    Picked::Session(*key, ready.recv(rx).map(Request::from).map_err(|_| session::Gone))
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
    pub(crate) fn new() -> (Self, tokio::sync::oneshot::Receiver<session::Closed>) {
        let (abandoning, abandoned) = tokio::sync::oneshot::channel();
        (Self(abandoning), abandoned)
    }

    pub(crate) fn abandon(self, why: session::Closed) {
        let _ = self.0.send(why);
    }
}

impl<S: Send + 'static> Held<S> {
    pub(crate) fn new(answer: impl FnOnce(Decision<S>) + Send + 'static) -> (Self, Abandoning) {
        let (abandoning, abandoned) = Abandoning::new();
        (Self::abandoned_by(abandoned, answer), abandoning)
    }

    pub(crate) fn abandoned_by(
        abandoned: tokio::sync::oneshot::Receiver<session::Closed>,
        answer: impl FnOnce(Decision<S>) + Send + 'static,
    ) -> Self {
        Self { answering: Some(Box::new(answer)), abandoned }
    }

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

    pub(crate) fn refuse(mut self, clear: Option<Clear>) {
        if let Some(answer) = self.answering.take() {
            answer(Decision::Refuse(clear));
        }
    }

    pub(crate) fn answer(mut self) -> tokio::sync::oneshot::Receiver<Option<Session>> {
        self.accepted(Settings::default())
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
    Accept(K, V, Reply, Settings<S>),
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

#[derive(Default)]
pub(crate) struct Quiescing {
    asked: bool,
    waiting: Vec<crossbeam_channel::Sender<()>>,
}

impl Quiescing {
    pub(crate) fn ask(&mut self, down: crossbeam_channel::Sender<()>) {
        self.asked = true;
        self.waiting.push(down);
    }

    pub(crate) fn is_asked(&self) -> bool {
        self.asked
    }

    pub(crate) fn finished(&mut self) {
        for down in self.waiting.drain(..) {
            let _ = down.send(());
        }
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

pub(crate) fn thread_for<T: Send + 'static>(
    name: String,
    served: T,
    run: impl FnOnce(T) + Send + 'static,
) -> Result<std::thread::JoinHandle<()>, (std::io::Error, T)> {
    let (hand, handed) = crossbeam_channel::bounded(1);
    let started = std::thread::Builder::new().name(name).spawn(move || {
        if let Ok(served) = handed.recv() {
            run(served);
        }
    });
    match started {
        Ok(thread) => {
            let _ = hand.send(served);
            Ok(thread)
        }
        Err(why) => Err((why, served)),
    }
}

pub(crate) async fn ask<C, T>(
    commands: &crossbeam_channel::Sender<C>,
    command: impl FnOnce(tokio::sync::oneshot::Sender<T>) -> C,
) -> Option<T> {
    let (reply, replied) = tokio::sync::oneshot::channel();
    commands.send(command(reply)).ok()?;
    replied.await.ok()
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

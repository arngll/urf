// SPDX-License-Identifier: ISC

//! What a link thread knows about the session using it.
//!
//! A session is the thing that reads and writes a link's data: a node
//! command interpreter, a BBS, a file transfer.  It lives in another
//! process, and this module is as much of it as the link thread sees —
//! two channels and nothing else.  Nothing here knows about gRPC,
//! listeners, or which program is on the far end.
//!
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md)
//!
//! # Backpressure
//!
//! [`UP_CAPACITY`] is the backpressure boundary, and it is small on
//! purpose.  The link thread drains the receive window only while the
//! session has room for what it would take.  When the session stops
//! reading, payloads stay in the receive window; the window fills; the
//! state machine sets `own_busy` and sends RNR; the peer stops.  A
//! large buffer here would defeat that by absorbing everything the
//! peer sends, which is why the link thread must never queue received
//! data anywhere else.
//!
//! The same holds in the other direction, for a different reason: the
//! link thread never blocks on either channel, because it also runs
//! the link's timers.  It asks for a slot and declines to take what it
//! cannot pass on.
//!
//! One message is owed whatever the session does: `Closed`, the last
//! thing a link says.

// The link thread is the only user until the session server lands
// (ukza-7fy); the Session half is exercised by tests meanwhile.

use std::collections::VecDeque;
use std::num::{NonZeroU8, NonZeroU16};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot};

use protocol::netrom::routing::Via;
use urf::codec::rose::facility::Failed;
use urf::codec::rose::packet::Lci;
use urf::types::station;
use urf::wire::{Bounded, Setting, ax25, netrom, rose};
use urf_protocol::ax25::{Modulus, Pid};

use crate::port;

/// How many messages a link may have in flight toward its session.
///
/// Small: see the module note on backpressure.  Enough to absorb the
/// jitter of a session that reads in bursts, not enough to hide a
/// session that has stopped reading.
pub(crate) const UP_CAPACITY: usize = 8;

/// How many requests a session may have in flight toward its link.
///
/// The link can only put one frame at a time into its transmit window,
/// so a deep queue here would buy nothing but latency.
pub(crate) const DOWN_CAPACITY: usize = 8;

/// What a session asks of its link.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Request {
    /// Put this on the wire.
    Data {
        pid: Pid,
        data: Bytes,
    },
    #[cfg_attr(not(test), expect(dead_code))]
    Qualified(Bytes),
    Ax25(Tuning<ax25::Setting>),
    #[cfg_attr(not(test), expect(dead_code))]
    Netrom(Tuning<netrom::Setting>),
    #[cfg_attr(not(test), expect(dead_code))]
    Rose(Tuning<rose::Setting>),
    /// Take the link down.
    Disconnect(Option<Clear>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Ask<S: Setting> {
    Set(S),
    #[cfg_attr(not(test), expect(dead_code))]
    Get(S::Name),
}

impl<S: Setting> Ask<S> {
    pub(crate) fn name(&self) -> S::Name {
        match self {
            Self::Set(setting) => setting.name(),
            Self::Get(name) => *name,
        }
    }
}

#[derive(Debug)]
pub(crate) struct Tuning<S: Setting> {
    pub(crate) ask: Ask<S>,
    reply: oneshot::Sender<Option<S>>,
}

impl<S: Setting> Tuning<S> {
    pub(crate) fn new(ask: Ask<S>) -> (Self, oneshot::Receiver<Option<S>>) {
        let (reply, replied) = oneshot::channel();
        (Self { ask, reply }, replied)
    }

    pub(crate) fn answer(self, value: Option<S>) {
        let _ = self.reply.send(value);
    }
}

#[cfg_attr(not(test), expect(dead_code))]
pub(crate) trait Tunes: Setting {
    fn request(tuning: Tuning<Self>) -> Request;
}

impl Tunes for ax25::Setting {
    fn request(tuning: Tuning<Self>) -> Request {
        Request::Ax25(tuning)
    }
}

impl Tunes for netrom::Setting {
    fn request(tuning: Tuning<Self>) -> Request {
        Request::Netrom(tuning)
    }
}

impl Tunes for rose::Setting {
    fn request(tuning: Tuning<Self>) -> Request {
        Request::Rose(tuning)
    }
}

impl<S: Setting + PartialEq> PartialEq for Tuning<S> {
    fn eq(&self, other: &Self) -> bool {
        self.ask == other.ask
    }
}

impl<S: Setting + Eq> Eq for Tuning<S> {}

/// What a link tells its session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Received {
    Progress(Progress),
    /// The link is up.  Sent once, before any data.
    Connected(Established),
    /// Data off the wire, under the PID it arrived with.
    Data {
        pid: Pid,
        data: Bytes,
    },
    Qualified(Bytes),
    /// The link started over under the session.  The session stays;
    /// whatever was in flight in either direction is gone, and
    /// nothing says which bytes those were.
    Reset(Reset),
    /// What the peer sent could not be read and is lost; the link
    /// stays up, and nothing says how many bytes those were.
    Lost(Loss),
    /// The link is down and nothing further will arrive.
    Closed(Closed),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Progress {
    Attempt { number: u16, of: u16 },
    Negotiated(Effective),
    RepeatedBy(station::Id),
    Linked(Via<port::Num>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Established {
    Ax25(Effective),
    Netrom { window: NonZeroU8, through: Option<Via<port::Num>> },
    Rose { lci: Lci, through: Via<port::Num> },
    Loopback,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Effective {
    pub(crate) modulus: Modulus,
    pub(crate) window: u8,
    pub(crate) n1: u16,
    pub(crate) compression: bool,
    pub(crate) largest_packet: usize,
}

/// Why a link started over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reset {
    /// The peer sent SABM(E) to a link that was up (AX.25 6.3.1).
    Remote,
    FrameReject,
    Rose(Clear),
}

/// Why what the peer sent could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Loss {
    /// A compressed batch did not inflate.
    Decompression,
    /// A compressed batch inflated, or piled up, past the bound.
    BoundExceeded,
    /// A compressed batch was cut off by a frame outside it.
    Interleaved,
    /// Segments that do not make a whole (AX.25 2.2 error Z).
    Reassembly,
}

/// Why a link went down.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Closed {
    /// Either end disconnected cleanly.
    Normal,
    Reset,
    FrameReject,
    /// Retries exhausted with no answer.
    Timeout,
    Idle,
    /// The link failed underneath us.
    LinkFailure,
    /// packetd is shutting down and took the link with it.
    DaemonShutdown,
    /// No way to the node: a circuit that could not be placed.
    NoRoute,
    /// NET/ROM or ROSE is on the link to that station.  LinBPQ keeps
    /// text off such a link, dropping what arrives on it, and nothing
    /// on the link would tell the far end a session had joined it.
    InternodeLink,
    /// The link already serves a session, and has room for one.
    AlreadyLinked,
    /// The far end is full: no free channel, a busy number, a
    /// congested network.
    Busy,
    Cleared {
        cause: u8,
        diagnostic: u8,
        failed_at: Option<Failed>,
        local: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Clear {
    pub(crate) cause: u8,
    pub(crate) diagnostic: u8,
}

impl From<Clear> for Closed {
    fn from(Clear { cause, diagnostic }: Clear) -> Self {
        Self::Cleared { cause, diagnostic, failed_at: None, local: false }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Outstanding {
    pub(crate) unsent: usize,
    pub(crate) unacked: u8,
    pub(crate) tries: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Frames {
    pub(crate) sent: u64,
    pub(crate) again: u64,
    pub(crate) received: u64,
    pub(crate) rejects: u64,
    pub(crate) heard: Option<Instant>,
}

impl Frames {
    pub(crate) fn send(&mut self, reject: bool) {
        self.sent += 1;
        self.rejects += u64::from(reject);
    }

    pub(crate) fn hear(&mut self, at: Instant) {
        self.received += 1;
        self.heard = Some(at);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Sending {
    pub(crate) round_trip: Option<Duration>,
    pub(crate) window: u8,
    pub(crate) unsent: usize,
    pub(crate) unacknowledged: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Figures {
    pub(crate) taken: u64,
    pub(crate) frames: Frames,
    pub(crate) sending: Sending,
}

/// The link thread's end of a session.
pub(crate) struct Attachment {
    /// Toward the session.  Bounded, and never blocked on: the link
    /// thread asks for a slot and leaves the rest in the receive
    /// window, which is what turns a slow session into RNR.
    up: tokio::sync::mpsc::Sender<Received>,
    last: oneshot::Sender<Vec<Received>>,
    /// From the session.  Crossbeam, because the link thread's
    /// `select!` must wake on it alongside frames and timers.
    down: crossbeam_channel::Receiver<Asked>,
    aborts: (crossbeam_channel::Sender<Option<Clear>>, crossbeam_channel::Receiver<Option<Clear>>),
    read: crossbeam_channel::Receiver<()>,
    outstanding: tokio::sync::watch::Sender<Outstanding>,
    figures: tokio::sync::watch::Sender<Figures>,
    _taking: Taking,
}

#[derive(Debug)]
struct Taking(Arc<Semaphore>);

impl Drop for Taking {
    fn drop(&mut self) {
        self.0.close();
    }
}

#[derive(Debug)]
pub(crate) struct Asked {
    request: Request,
    _room: Option<OwnedSemaphorePermit>,
}

impl From<Request> for Asked {
    fn from(request: Request) -> Self {
        Self { request, _room: None }
    }
}

impl From<Asked> for Request {
    fn from(asked: Asked) -> Self {
        asked.request
    }
}

/// The session's end of a link.
pub(crate) struct Session {
    reader: Reader,
    writer: Writer,
}

/// The reading half of a session.
pub(crate) struct Reader {
    up: tokio::sync::mpsc::Receiver<Received>,
    last: oneshot::Receiver<Vec<Received>>,
    rest: VecDeque<Received>,
    read: crossbeam_channel::Sender<()>,
    outstanding: tokio::sync::watch::Receiver<Outstanding>,
    figures: tokio::sync::watch::Receiver<Figures>,
}

/// The writing half of a session.
///
/// Separate from the reader because the two ends up in different
/// places: the reader is the response stream, the writer is the task
/// draining the request stream.
#[derive(Clone)]
pub(crate) struct Writer {
    down: crossbeam_channel::Sender<Asked>,
    aborts: crossbeam_channel::Sender<Option<Clear>>,
    room: Arc<Semaphore>,
}

pub(crate) struct Room {
    down: crossbeam_channel::Sender<Asked>,
    room: OwnedSemaphorePermit,
}

/// Connect a session to a link, returning an end for each.
pub(crate) fn attach() -> (Attachment, Session) {
    let (up, heard) = tokio::sync::mpsc::channel(UP_CAPACITY);
    let (last, rest) = oneshot::channel();
    let (asking, down) = crossbeam_channel::bounded(DOWN_CAPACITY);
    let aborts = crossbeam_channel::bounded(1);
    let (reading, read) = crossbeam_channel::bounded(1);
    let (reported, outstanding) = tokio::sync::watch::channel(Outstanding::default());
    let (figures, reported_figures) = tokio::sync::watch::channel(Figures::default());
    let room = Arc::new(Semaphore::new(DOWN_CAPACITY));
    let writer = Writer { down: asking, aborts: aborts.0.clone(), room: Arc::clone(&room) };
    let reader = Reader {
        up: heard,
        last: rest,
        rest: VecDeque::new(),
        read: reading,
        outstanding,
        figures: reported_figures,
    };
    (
        Attachment {
            up,
            last,
            down,
            aborts,
            read,
            outstanding: reported,
            figures,
            _taking: Taking(room),
        },
        Session { reader, writer },
    )
}

impl Attachment {
    /// A slot for the next message to the session, if it has one.
    ///
    /// The link thread asks before it takes anything from the receive
    /// window, so that what it cannot pass on stays where the
    /// flow-control machinery can see it.  `Ok(None)` is a session
    /// that has not read what it was given; `Err(Gone)` is a session
    /// that has gone, which ends the link.  Never waits.
    pub(crate) fn room(&self) -> Result<Option<tokio::sync::mpsc::OwnedPermit<Received>>, Gone> {
        use tokio::sync::mpsc::error::TrySendError;
        // Owned, so that the link thread can hold the slot while it
        // takes from the receive window: the clone is a reference
        // count.
        match self.up.clone().try_reserve_owned() {
            Ok(permit) => Ok(Some(permit)),
            Err(TrySendError::Full(_)) => Ok(None),
            Err(TrySendError::Closed(_)) => Err(Gone),
        }
    }

    pub(crate) fn progress(&self, progress: Progress) {
        if self.up.capacity() > 1 {
            let _ = self.up.try_send(Received::Progress(progress));
        }
    }

    /// Whether the session has gone: nothing sent up would be read.
    pub(crate) fn gone(&self) -> bool {
        self.up.is_closed()
    }

    /// Tell the session the link is gone.
    ///
    /// The last thing a link says, given with what the session had no
    /// room for: it neither waits for a session that has stopped
    /// reading nor goes missing behind what it has not read.
    /// A session that has already gone hears nothing, and there is
    /// nobody left to mind.
    pub(crate) fn finish(self, mut unread: Vec<Received>, why: Closed) {
        unread.push(Received::Closed(why));
        let _ = self.last.send(unread);
    }

    pub(crate) fn send_closed(self, why: Closed) {
        self.finish(Vec::new(), why);
    }

    /// The channel to select on for requests from the session.
    pub(crate) fn requests(&self) -> &crossbeam_channel::Receiver<Asked> {
        &self.down
    }

    pub(crate) fn aborts(&self) -> &crossbeam_channel::Receiver<Option<Clear>> {
        &self.aborts.1
    }

    pub(crate) fn read(&self) -> &crossbeam_channel::Receiver<()> {
        &self.read
    }

    pub(crate) fn report_figures(&self, figures: Figures) {
        self.figures.send_replace(figures);
    }

    pub(crate) fn report(&self, outstanding: Outstanding) {
        self.outstanding.send_if_modified(|reported| {
            let changed = *reported != outstanding;
            *reported = outstanding;
            changed
        });
    }
}

impl Session {
    /// Split into the halves that read and write.
    pub(crate) fn split(self) -> (Reader, Writer) {
        (self.reader, self.writer)
    }
}

#[cfg_attr(not(test), expect(dead_code))]
impl Session {
    pub(crate) async fn recv(&mut self) -> Option<Received> {
        self.reader.recv().await
    }

    pub(crate) async fn ended(&mut self) {
        self.reader.ended().await;
    }

    pub(crate) async fn tune<S: Tunes>(&self, ask: Ask<S>) -> Option<S> {
        self.writer.tune(ask).await
    }

    pub(crate) fn close(&mut self) {
        self.reader.close();
    }

    pub(crate) fn hang_up(self, clear: Option<Clear>) {
        let _ = self.writer.down.try_send(Request::Disconnect(clear).into());
    }

    pub(crate) fn read_now(&mut self) -> Option<Received> {
        self.reader.try_recv().ok().flatten()
    }
}

impl Reader {
    /// Wait for the next thing the link has to say.
    ///
    /// `None` once the link is gone.
    pub(crate) async fn recv(&mut self) -> Option<Received> {
        if let Some(received) = self.rest.pop_front() {
            return Some(received);
        }
        match self.up.recv().await {
            Some(received) => Some(self.took(received)),
            None => self.last(),
        }
    }

    fn took(&self, received: Received) -> Received {
        let _ = self.read.try_send(());
        received
    }

    fn last(&mut self) -> Option<Received> {
        self.rest = self.last.try_recv().unwrap_or_default().into();
        self.rest.pop_front()
    }

    #[cfg_attr(not(test), expect(dead_code))]
    pub(crate) async fn ended(&mut self) {
        while self.outstanding.changed().await.is_ok() {}
    }

    pub(crate) fn close(&mut self) {
        self.up.close();
    }

    #[cfg_attr(not(test), expect(dead_code))]
    pub(crate) fn figures(&self) -> Figures {
        *self.figures.borrow()
    }

    pub(crate) fn outstanding(&self) -> tokio::sync::watch::Receiver<Outstanding> {
        self.outstanding.clone()
    }

    /// Whatever the link has already said, without waiting: `Ok(None)`
    /// is nothing yet.  For a reader on a thread of its own, which
    /// polls between the things it waits on.
    pub(crate) fn try_recv(&mut self) -> Result<Option<Received>, Gone> {
        use tokio::sync::mpsc::error::TryRecvError;
        if let Some(received) = self.rest.pop_front() {
            return Ok(Some(received));
        }
        match self.up.try_recv() {
            Ok(received) => Ok(Some(self.took(received))),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => self.last().map(Some).ok_or(Gone),
        }
    }
}

impl Writer {
    /// Ask the link to put `data` on the wire.
    ///
    /// Blocks while the link is not ready for it -- that wait is the
    /// backpressure a writer should feel, and swallowing it would mean
    /// accepting data the radio cannot send.  Call it off the async
    /// runtime.
    pub(crate) fn send(&self, pid: Pid, data: Bytes) -> Result<(), Gone> {
        self.down.send(Request::Data { pid, data }.into()).map_err(|_| Gone)
    }

    pub(crate) fn cut_to(&self, paclen: Option<NonZeroU16>) -> Result<(), Gone> {
        let paclen = paclen.map_or(u32::from(u16::MAX), |paclen| u32::from(paclen.get()));
        let Some(paclen) = Bounded::new(paclen) else {
            return Ok(());
        };
        let (tuning, _) = Tuning::new(Ask::Set(ax25::Setting::Paclen(paclen)));
        self.down.send(Request::Ax25(tuning).into()).map_err(|_| Gone)
    }

    /// Ask the link to put `data` on the wire, or have it back at
    /// once when the link is not ready for it.  For a writer that
    /// must never wait on a link: a router with other links to serve.
    pub(crate) fn try_send(&self, pid: Pid, data: Bytes) -> Result<(), NotTaken> {
        use crossbeam_channel::TrySendError;
        match self.down.try_send(Request::Data { pid, data: data.clone() }.into()) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => Err(NotTaken::Full(data)),
            Err(TrySendError::Disconnected(_)) => Err(NotTaken::Gone),
        }
    }

    /// Ask the link to come down.
    pub(crate) fn disconnect(&self) -> Result<(), Gone> {
        self.down.send(Request::Disconnect(None).into()).map_err(|_| Gone)
    }

    #[cfg_attr(not(test), expect(dead_code))]
    pub(crate) async fn room(&self) -> Result<Room, Gone> {
        let room = Arc::clone(&self.room).acquire_owned().await.map_err(|_| Gone)?;
        Ok(Room { down: self.down.clone(), room })
    }

    #[cfg_attr(not(test), expect(dead_code))]
    pub(crate) async fn tune<S: Tunes>(&self, ask: Ask<S>) -> Option<S> {
        let (tuning, replied) = Tuning::new(ask);
        self.room().await.ok()?.ask(S::request(tuning)).ok()?;
        replied.await.ok().flatten()
    }

    #[cfg_attr(not(test), expect(dead_code))]
    pub(crate) fn gone(&self) -> bool {
        self.room.is_closed()
    }

    #[cfg_attr(not(test), expect(dead_code))]
    pub(crate) fn abort(&self, clear: Option<Clear>) {
        let _ = self.aborts.try_send(clear);
        let _ = self.down.try_send(Request::Disconnect(clear).into());
    }
}

#[cfg_attr(not(test), expect(dead_code))]
impl Room {
    pub(crate) fn ask(self, request: Request) -> Result<(), Gone> {
        self.down.try_send(Asked { request, _room: Some(self.room) }).map_err(|_| Gone)
    }
}

/// Why a write was not taken without waiting.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum NotTaken {
    /// The link has all it can hold; here is the data back.
    Full(Bytes),
    /// The link is gone.
    Gone,
}

/// The link is gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the link is gone")]
pub(crate) struct Gone;

#[cfg(test)]
mod tests;

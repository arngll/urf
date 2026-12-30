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

use std::collections::VecDeque;
use std::num::NonZeroU8;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use bytes::Bytes;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, oneshot};

use urf::packet::calls::SequenceNumbers;
use urf::packet::wire::{Bounded, ResetRefused, Setting, Settings};
use urf::rose::codec::facility::Failed;
use urf::rose::codec::packet::{Cause, InterruptData, Lci, ResetCause};
use urf::station;
use urf::{ax25, netrom, rose};
use urf_protocol::ax25::{Modulus, Pid};

use crate::pids::Carries;
use crate::switch::LinkKey;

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
    Qualified(Bytes),
    Flush,
    Ax25(Tuning<ax25::wire::Setting>),
    Netrom(Tuning<netrom::wire::Setting>),
    Rose(Tuning<rose::wire::Setting>),
    Interrupt(Interrupting),
    Reset(Resetting),
    /// Take the link down.
    Disconnect(Option<Clear>),
}

impl Request {
    pub(crate) fn reset(cause: ResetCause, diagnostic: u8) -> Self {
        Self::Reset(Resetting::new(cause, diagnostic).0)
    }
}

#[derive(Debug)]
pub(crate) struct Interrupting {
    pub(crate) data: InterruptData,
    reply: oneshot::Sender<Result<(), rose::wire::InterruptRefused>>,
}

impl Interrupting {
    pub(crate) fn new(
        data: InterruptData,
    ) -> (Self, oneshot::Receiver<Result<(), rose::wire::InterruptRefused>>) {
        let (reply, replied) = oneshot::channel();
        (Self { data, reply }, replied)
    }

    pub(crate) fn answer(self, answer: Result<(), rose::wire::InterruptRefused>) {
        let _ = self.reply.send(answer);
    }
}

impl PartialEq for Interrupting {
    fn eq(&self, other: &Self) -> bool {
        self.data == other.data
    }
}

impl Eq for Interrupting {}

#[derive(Debug)]
pub(crate) struct Resetting {
    pub(crate) cause: ResetCause,
    pub(crate) diagnostic: u8,
    reply: oneshot::Sender<Result<(), ResetRefused>>,
}

impl Resetting {
    pub(crate) fn new(
        cause: ResetCause,
        diagnostic: u8,
    ) -> (Self, oneshot::Receiver<Result<(), ResetRefused>>) {
        let (reply, replied) = oneshot::channel();
        (Self { cause, diagnostic, reply }, replied)
    }

    pub(crate) fn answer(self, answer: Result<(), ResetRefused>) {
        let _ = self.reply.send(answer);
    }
}

impl PartialEq for Resetting {
    fn eq(&self, other: &Self) -> bool {
        (self.cause, self.diagnostic) == (other.cause, other.diagnostic)
    }
}

impl Eq for Resetting {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Ask<S: Setting> {
    Set(S),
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

pub(crate) trait Tunes: Setting {
    fn request(tuning: Tuning<Self>) -> Request;
}

impl Tunes for ax25::wire::Setting {
    fn request(tuning: Tuning<Self>) -> Request {
        Request::Ax25(tuning)
    }
}

impl Tunes for netrom::wire::Setting {
    fn request(tuning: Tuning<Self>) -> Request {
        Request::Netrom(tuning)
    }
}

impl Tunes for rose::wire::Setting {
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
    Interrupt(InterruptData),
    /// The link started over under the session.  The session stays;
    /// whatever was in flight in either direction is gone, and
    /// nothing says which bytes those were.
    Reset(Reset),
    /// What the peer sent could not be read and is lost; the link
    /// stays up, and nothing says how many bytes those were.
    Lost(Loss),
    Dropped {
        count: u64,
    },
    /// The link is down and nothing further will arrive.
    Closed(Closed),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Progress {
    Attempt { number: u16, of: u16 },
    Negotiated(Effective),
    RepeatedBy(station::Id),
    Linked(LinkKey),
    Requested { through: LinkKey, lci: Lci, random_number: Option<u16> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Established {
    Ax25(Effective),
    Netrom { window: NonZeroU8, through: Option<LinkKey> },
    Rose { lci: Lci, through: LinkKey, largest_packet: u32 },
    Loopback,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Effective {
    pub(crate) modulus: Modulus,
    pub(crate) window: u8,
    pub(crate) n1: u16,
    pub(crate) paclen: u16,
    pub(crate) compression: bool,
    pub(crate) largest_packet: usize,
    pub(crate) segments: bool,
}

/// Why a link started over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reset {
    /// The peer sent SABM(E) to a link that was up (AX.25 6.3.1).
    Remote,
    FrameReject,
    Rose {
        cause: ResetCause,
        diagnostic: u8,
    },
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
    /// The far end disconnected cleanly.
    Normal,
    Local,
    NoLink,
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
    /// NET/ROM, ROSE or FlexNet is on the link to that station.  LinBPQ keeps
    /// text off such a link, dropping what arrives on it, and nothing
    /// on the link would tell the far end a session had joined it.
    InternodeLink,
    /// The link already serves a session, and has room for one.
    AlreadyLinked,
    /// The far end is full: no free channel, a busy number, a
    /// congested network.
    Busy,
    NoRoom,
    Cleared {
        cause: Cause,
        diagnostic: u8,
        failed_at: Option<Failed>,
        local: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Clear {
    pub(crate) cause: Cause,
    pub(crate) diagnostic: u8,
}

impl From<Clear> for Closed {
    fn from(Clear { cause, diagnostic }: Clear) -> Self {
        Self::Cleared { cause, diagnostic, failed_at: None, local: false }
    }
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
    pub(crate) window: Option<NonZeroU8>,
    pub(crate) unsent: usize,
    pub(crate) unacknowledged: usize,
    pub(crate) sequence: SequenceNumbers,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Call {
    Ax25(Ax25Call),
    Netrom(NetromCall),
    Rose(RoseCall),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Ax25Call {
    pub(crate) t1: Option<Instant>,
    pub(crate) t2: Option<Instant>,
    pub(crate) t3: Option<Instant>,
    pub(crate) idle: Option<Instant>,
    pub(crate) tries: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct NetromCall {
    pub(crate) t1: Option<Instant>,
    pub(crate) t2: Option<Instant>,
    pub(crate) busy: Option<Instant>,
    pub(crate) idle: Option<Instant>,
    pub(crate) tries: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RoseCall {
    pub(crate) state: rose::wire::CallState,
    pub(crate) timer: Option<Instant>,
    pub(crate) idle: Option<Instant>,
}

pub(crate) fn held_to_providers<N: Copy + Ord>(asked: Option<N>, paclen: N) -> N {
    asked.map_or(paclen, |asked| asked.min(paclen))
}

pub(crate) fn tries(t1: Option<Instant>, retries: u8) -> u32 {
    t1.map_or(0, |_| u32::from(retries) + 1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Figures {
    pub(crate) taken: u64,
    pub(crate) acknowledged: u64,
    pub(crate) frames: Frames,
    pub(crate) sending: Sending,
    pub(crate) paclen: Option<Bounded<1, 65_535>>,
    pub(crate) effective_packet_size: Option<Bounded<1, 65_535>>,
    pub(crate) link: Option<Effective>,
    pub(crate) call: Option<Call>,
    pub(crate) through: Option<LinkKey>,
    pub(crate) resets: u64,
    pub(crate) closed: Option<Closed>,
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
    put_back: (crossbeam_channel::Sender<Asked>, crossbeam_channel::Receiver<Asked>),
    aborts: (crossbeam_channel::Sender<Option<Clear>>, crossbeam_channel::Receiver<Option<Clear>>),
    read: crossbeam_channel::Receiver<()>,
    leaving: Arc<Leaving>,
    figures: tokio::sync::watch::Sender<Figures>,
    carries: Carries,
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
    slot: Option<Slot>,
}

#[derive(Debug)]
pub(crate) struct Slot {
    _permit: OwnedSemaphorePermit,
}

impl Asked {
    pub(crate) fn text(&self) -> Option<&Bytes> {
        match &self.request {
            Request::Data { pid: Pid::NoLayer3, data } => Some(data),
            _ => None,
        }
    }

    pub(crate) fn into_text(self) -> Option<(Bytes, Option<Slot>)> {
        match self.request {
            Request::Data { pid: Pid::NoLayer3, data } => Some((data, self.slot)),
            _ => None,
        }
    }
}

impl From<Request> for Asked {
    fn from(request: Request) -> Self {
        Self { request, slot: None }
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
    rides: bool,
}

/// The reading half of a session.
pub(crate) struct Reader {
    up: tokio::sync::mpsc::Receiver<Received>,
    last: oneshot::Receiver<Vec<Received>>,
    rest: VecDeque<Received>,
    read: crossbeam_channel::Sender<()>,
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
    leaving: Arc<Leaving>,
    room: Arc<Semaphore>,
}

struct Leaving {
    asked: AtomicBool,
    bell: (crossbeam_channel::Sender<()>, crossbeam_channel::Receiver<()>),
}

impl Leaving {
    fn new() -> Self {
        Self { asked: AtomicBool::new(false), bell: crossbeam_channel::bounded(1) }
    }

    fn ask(&self) {
        self.asked.store(true, Ordering::Relaxed);
        let _ = self.bell.0.try_send(());
    }

    fn asked(&self) -> bool {
        self.asked.load(Ordering::Relaxed)
    }
}

pub(crate) struct Room {
    down: crossbeam_channel::Sender<Asked>,
    slot: Slot,
}

/// Connect a session to a link, returning an end for each.
pub(crate) fn attach() -> (Attachment, Session) {
    let (up, heard) = tokio::sync::mpsc::channel(UP_CAPACITY);
    let (last, rest) = oneshot::channel();
    let (asking, down) = crossbeam_channel::unbounded();
    let put_back = crossbeam_channel::unbounded();
    let aborts = crossbeam_channel::bounded(1);
    let (reading, read) = crossbeam_channel::bounded(1);
    let (figures, reported_figures) = tokio::sync::watch::channel(Figures::default());
    let room = Arc::new(Semaphore::new(DOWN_CAPACITY));
    let leaving = Arc::new(Leaving::new());
    let writer = Writer {
        down: asking,
        aborts: aborts.0.clone(),
        leaving: Arc::clone(&leaving),
        room: Arc::clone(&room),
    };
    let reader = Reader {
        up: heard,
        last: rest,
        rest: VecDeque::new(),
        read: reading,
        figures: reported_figures,
    };
    let attachment = Attachment {
        up,
        last,
        down,
        put_back,
        aborts,
        read,
        leaving,
        figures,
        carries: Carries::default(),
        _taking: Taking(room),
    };
    (attachment, Session { reader, writer, rides: false })
}

impl Attachment {
    pub(crate) fn carrying(self, carries: Carries) -> Self {
        Self { carries, ..self }
    }

    pub(crate) fn carries(&self) -> &Carries {
        &self.carries
    }

    /// A slot for the next message to the session, if it has one.
    ///
    /// The link thread asks before it takes anything from the receive
    /// window, so that what it cannot pass on stays where the
    /// flow-control machinery can see it.  `Ok(None)` is a session
    /// that has not read what it was given; `Err(Gone)` is a session
    /// that has gone, which ends the link.  Never waits.
    pub(crate) fn room(&self) -> Result<Option<tokio::sync::mpsc::OwnedPermit<Received>>, Gone> {
        use tokio::sync::mpsc::error::TrySendError;
        // Owned, so that the link thread can hold the slot: the clone
        // is a reference count.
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

    pub(crate) fn leaving(&self) -> bool {
        self.leaving.asked() || self.gone()
    }

    /// Tell the session the link is gone.
    ///
    /// The last thing a link says, given with what the session had no
    /// room for: it neither waits for a session that has stopped
    /// reading nor goes missing behind what it has not read.
    /// A session that has already gone hears nothing, and there is
    /// nobody left to mind.
    pub(crate) fn finish(self, mut unread: Vec<Received>, why: Closed) {
        self.figures.send_modify(|figures| {
            figures.closed = Some(why);
            figures.call = None;
        });
        unread.push(Received::Closed(why));
        let _ = self.last.send(unread);
    }

    pub(crate) fn send_closed(self, why: Closed) {
        self.finish(Vec::new(), why);
    }

    /// The channel to select on for requests from the session.
    pub(crate) fn requests(&self) -> &crossbeam_channel::Receiver<Asked> {
        let (_, put_back) = &self.put_back;
        if put_back.is_empty() { &self.down } else { put_back }
    }

    pub(crate) fn take_waiting(&self) -> Vec<Asked> {
        let (_, put_back) = &self.put_back;
        put_back.try_iter().chain(self.down.try_iter()).collect()
    }

    pub(crate) fn put_back(&self, asked: Vec<Asked>) {
        let (put_back, _) = &self.put_back;
        for asked in asked {
            let _ = put_back.send(asked);
        }
    }

    pub(crate) fn aborts(&self) -> &crossbeam_channel::Receiver<Option<Clear>> {
        &self.aborts.1
    }

    pub(crate) fn left(&self) -> &crossbeam_channel::Receiver<()> {
        &self.leaving.bell.1
    }

    pub(crate) fn read(&self) -> &crossbeam_channel::Receiver<()> {
        &self.read
    }

    pub(crate) fn report_figures(&self, figures: Figures) {
        self.figures.send_replace(figures);
    }
}

impl Session {
    /// Split into the halves that read and write.
    pub(crate) fn split(self) -> (Reader, Writer) {
        (self.reader, self.writer)
    }
}

impl Session {
    pub(crate) async fn recv(&mut self) -> Option<Received> {
        self.reader.recv().await
    }

    pub(crate) async fn ended(&mut self) {
        self.reader.ended().await;
    }

    pub(crate) fn riding(self) -> Self {
        Self { rides: true, ..self }
    }

    pub(crate) fn rides(&self) -> bool {
        self.rides
    }

    pub(crate) async fn set_all<S: Tunes + Clone>(&self, settings: &Settings<S>) {
        for setting in settings.iter() {
            self.tune(Ask::Set(setting.clone())).await;
        }
    }

    pub(crate) async fn tune<S: Tunes>(&self, ask: Ask<S>) -> Option<S> {
        self.writer.tune(ask).await
    }

    pub(crate) fn close(&mut self) {
        self.reader.close();
    }

    pub(crate) fn hang_up(self, clear: Option<Clear>) {
        let _ = self.writer.hang_up(clear);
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

    pub(crate) async fn ended(&mut self) {
        while self.figures.changed().await.is_ok() {}
    }

    pub(crate) fn close(&mut self) {
        self.up.close();
    }

    pub(crate) fn figures(&self) -> Figures {
        *self.figures.borrow()
    }

    pub(crate) fn watch_figures(&self) -> tokio::sync::watch::Receiver<Figures> {
        self.figures.clone()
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
    /// Ask the link to put `data` on the wire, or have it back at
    /// once when the link is not ready for it.  For a writer that
    /// must never wait on a link: a router with other links to serve.
    pub(crate) fn try_send(&self, pid: Pid, data: Bytes) -> Result<(), NotTaken> {
        let request = Request::Data { pid, data: data.clone() };
        self.try_ask(request).map_err(|not_taken| match not_taken {
            NotTaken::Full(_) => NotTaken::Full(data),
            NotTaken::Gone => NotTaken::Gone,
        })
    }

    pub(crate) fn try_ask(&self, request: Request) -> Result<(), NotTaken<Request>> {
        use tokio::sync::TryAcquireError;
        let slot = match Arc::clone(&self.room).try_acquire_owned() {
            Ok(permit) => Slot { _permit: permit },
            Err(TryAcquireError::NoPermits) => return Err(NotTaken::Full(request)),
            Err(TryAcquireError::Closed) => return Err(NotTaken::Gone),
        };
        self.down.send(Asked { request, slot: Some(slot) }).map_err(|_| NotTaken::Gone)
    }

    /// Ask the link to come down.
    pub(crate) fn disconnect(&self) -> Result<(), Gone> {
        self.hang_up(None)
    }

    fn hang_up(&self, clear: Option<Clear>) -> Result<(), Gone> {
        self.leaves();
        self.down.send(Request::Disconnect(clear).into()).map_err(|_| Gone)
    }

    pub(crate) fn leaves(&self) {
        self.leaving.ask();
    }

    pub(crate) fn try_room(&self) -> Option<Room> {
        let permit = Arc::clone(&self.room).try_acquire_owned().ok()?;
        Some(Room { down: self.down.clone(), slot: Slot { _permit: permit } })
    }

    pub(crate) fn waiting(&self) -> usize {
        DOWN_CAPACITY.saturating_sub(self.room.available_permits())
    }

    pub(crate) async fn room(&self) -> Result<Room, Gone> {
        let permit = Arc::clone(&self.room).acquire_owned().await.map_err(|_| Gone)?;
        Ok(Room { down: self.down.clone(), slot: Slot { _permit: permit } })
    }

    pub(crate) async fn tune<S: Tunes>(&self, ask: Ask<S>) -> Option<S> {
        let (tuning, replied) = Tuning::new(ask);
        self.room().await.ok()?.ask(S::request(tuning)).ok()?;
        replied.await.ok().flatten()
    }

    pub(crate) fn gone(&self) -> bool {
        self.room.is_closed()
    }

    pub(crate) fn abort(&self, clear: Option<Clear>) {
        let _ = self.aborts.try_send(clear);
    }
}

impl Room {
    pub(crate) fn ask(self, request: Request) -> Result<(), Gone> {
        self.down.send(Asked { request, slot: Some(self.slot) }).map_err(|_| Gone)
    }
}

/// Why a write was not taken without waiting.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum NotTaken<T = Bytes> {
    /// The link has all it can hold; here is the data back.
    Full(T),
    /// The link is gone.
    Gone,
}

/// The link is gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the link is gone")]
pub(crate) struct Gone;

#[cfg(test)]
mod tests;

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
//! thing a link says.  Its slot is reserved when the session attaches,
//! before any data can fill the channel, so it is always there to be
//! sent without waiting and never goes missing behind unread data.  So
//! is a slot for a `Reset` the session had no room to hear when the
//! link went down: it is told of the reset before the close
//! (ukza-831.101).

// The link thread is the only user until the session server lands
// (ukza-7fy); the Session half is exercised by tests meanwhile.

use std::num::{NonZeroU8, NonZeroU16};

use bytes::Bytes;

use protocol::netrom::routing::Via;
use protocol::rose::facility::Failed;
use protocol::rose::packet::Lci;
use urf::types::station;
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Request {
    /// Put this on the wire.
    Data { pid: Pid, data: Bytes, paclen: Option<NonZeroU16> },
    /// Take the link down.
    Disconnect(Option<Clear>),
}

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
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Clear {
    pub(crate) cause: u8,
    pub(crate) diagnostic: u8,
}

impl From<Clear> for Closed {
    fn from(Clear { cause, diagnostic }: Clear) -> Self {
        Self::Cleared { cause, diagnostic, failed_at: None }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Outstanding {
    pub(crate) unsent: usize,
    pub(crate) unacked: u8,
    pub(crate) tries: u8,
}

/// The link thread's end of a session.
pub(crate) struct Attachment {
    /// Toward the session.  Bounded, and never blocked on: the link
    /// thread asks for a slot and leaves the rest in the receive
    /// window, which is what turns a slow session into RNR.
    up: tokio::sync::mpsc::Sender<Received>,
    /// The slot a waiting `Reset` takes ahead of `Closed`, reserved
    /// with it.  Dropped unused if the reset was heard before.
    reset: tokio::sync::mpsc::OwnedPermit<Received>,
    /// The slot `Closed` will take, reserved with the one for `Reset`
    /// before anything else could.  Dropped unused if the session goes
    /// first.
    closed: tokio::sync::mpsc::OwnedPermit<Received>,
    /// From the session.  Crossbeam, because the link thread's
    /// `select!` must wake on it alongside frames and timers.
    down: crossbeam_channel::Receiver<Request>,
    outstanding: tokio::sync::watch::Sender<Outstanding>,
}

/// The session's end of a link.
pub(crate) struct Session {
    up: tokio::sync::mpsc::Receiver<Received>,
    down: crossbeam_channel::Sender<Request>,
    outstanding: tokio::sync::watch::Receiver<Outstanding>,
}

/// The reading half of a session.
pub(crate) struct Reader {
    up: tokio::sync::mpsc::Receiver<Received>,
    outstanding: tokio::sync::watch::Receiver<Outstanding>,
}

/// The writing half of a session.
///
/// Separate from the reader because the two ends up in different
/// places: the reader is the response stream, the writer is the task
/// draining the request stream.
#[derive(Clone)]
pub(crate) struct Writer {
    down: crossbeam_channel::Sender<Request>,
    paclen: Option<NonZeroU16>,
}

/// Connect a session to a link, returning an end for each.
pub(crate) fn attach() -> (Attachment, Session) {
    let (up_tx, up_rx) = tokio::sync::mpsc::channel(UP_CAPACITY + 2);
    let (down_tx, down_rx) = crossbeam_channel::bounded(DOWN_CAPACITY);
    let (outstanding_tx, outstanding_rx) = tokio::sync::watch::channel(Outstanding::default());
    let reset = reserved(&up_tx);
    let closed = reserved(&up_tx);
    (
        Attachment { up: up_tx, reset, closed, down: down_rx, outstanding: outstanding_tx },
        Session { up: up_rx, down: down_tx, outstanding: outstanding_rx },
    )
}

/// A slot in the channel to a session that has just attached.
fn reserved(up: &tokio::sync::mpsc::Sender<Received>) -> tokio::sync::mpsc::OwnedPermit<Received> {
    // A channel nobody has sent on has room for what is reserved in it.
    up.clone()
        .try_reserve_owned()
        .unwrap_or_else(|_| unreachable!("a new channel has room for its reserved slots"))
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

    /// Give the session something, waiting until it has room.
    ///
    /// A link never waits: what it cannot pass on stays in the receive
    /// window, which is what turns a slow session into RNR.  A
    /// loopback has no window to leave anything in, so its
    /// backpressure is this wait, and the writer at the far end feels
    /// the reader at this one.  Off the async runtime only.
    pub(crate) fn deliver(&self, what: Received) -> Result<(), Gone> {
        self.up.blocking_send(what).map_err(|_| Gone)
    }

    /// Whether the session has gone: nothing sent up would be read.
    pub(crate) fn gone(&self) -> bool {
        self.up.is_closed()
    }

    /// Tell the session the link is gone.
    ///
    /// The last thing a link says, into the slot reserved for it when
    /// the session attached: it neither waits for a session that has
    /// stopped reading nor goes missing behind what it has not read.
    /// A session that has already gone hears nothing, and there is
    /// nobody left to mind.
    pub(crate) fn send_closed(self, why: Closed) {
        self.closed.send(Received::Closed(why));
    }

    /// Tell the session the link is gone, after the reset it had no
    /// room to hear, if there is one.
    pub(crate) fn send_closed_after(self, unheard: Option<Reset>, why: Closed) {
        if let Some(reset) = unheard {
            self.reset.send(Received::Reset(reset));
        }
        self.closed.send(Received::Closed(why));
    }

    /// The channel to select on for requests from the session.
    pub(crate) fn requests(&self) -> &crossbeam_channel::Receiver<Request> {
        &self.down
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
        (
            Reader { up: self.up, outstanding: self.outstanding },
            Writer { down: self.down, paclen: None },
        )
    }
}

#[cfg_attr(not(test), expect(dead_code))]
impl Session {
    pub(crate) async fn recv(&mut self) -> Option<Received> {
        self.up.recv().await
    }

    pub(crate) async fn ended(&mut self) {
        while self.outstanding.changed().await.is_ok() {}
    }

    pub(crate) fn close(&mut self) {
        self.up.close();
    }

    pub(crate) fn hang_up(self, clear: Option<Clear>) {
        let _ = self.down.try_send(Request::Disconnect(clear));
    }

    pub(crate) fn read_now(&mut self) -> Option<Received> {
        self.up.try_recv().ok()
    }
}

impl Reader {
    /// Wait for the next thing the link has to say.
    ///
    /// `None` once the link is gone.
    pub(crate) async fn recv(&mut self) -> Option<Received> {
        self.up.recv().await
    }

    pub(crate) fn close(&mut self) {
        self.up.close();
    }

    pub(crate) fn outstanding(&self) -> tokio::sync::watch::Receiver<Outstanding> {
        self.outstanding.clone()
    }

    /// Whatever the link has already said, without waiting: `Ok(None)`
    /// is nothing yet.  For a reader on a thread of its own, which
    /// polls between the things it waits on.
    pub(crate) fn try_recv(&mut self) -> Result<Option<Received>, Gone> {
        use tokio::sync::mpsc::error::TryRecvError;
        match self.up.try_recv() {
            Ok(received) => Ok(Some(received)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err(Gone),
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
        self.down.send(Request::Data { pid, data, paclen: self.paclen }).map_err(|_| Gone)
    }

    pub(crate) fn cut_to(self, paclen: Option<NonZeroU16>) -> Self {
        Self { paclen, ..self }
    }

    /// Ask the link to put `data` on the wire, or have it back at
    /// once when the link is not ready for it.  For a writer that
    /// must never wait on a link: a router with other links to serve.
    pub(crate) fn try_send(&self, pid: Pid, data: Bytes) -> Result<(), NotTaken> {
        use crossbeam_channel::TrySendError;
        match self.down.try_send(Request::Data { pid, data, paclen: self.paclen }) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(Request::Data { data, .. })) => Err(NotTaken::Full(data)),
            Err(TrySendError::Full(Request::Disconnect(_))) => unreachable!("data was offered"),
            Err(TrySendError::Disconnected(_)) => Err(NotTaken::Gone),
        }
    }

    /// Ask the link to come down.
    pub(crate) fn disconnect(&self) -> Result<(), Gone> {
        self.down.send(Request::Disconnect(None)).map_err(|_| Gone)
    }

    #[cfg_attr(not(test), expect(dead_code))]
    pub(crate) fn clear(&self, clear: Clear) -> Result<(), Gone> {
        self.down.send(Request::Disconnect(Some(clear))).map_err(|_| Gone)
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

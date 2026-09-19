// SPDX-License-Identifier: MIT

//! What a link thread knows about the session using it.
//!
//! A session is the thing that reads and writes a link's data: a node
//! command interpreter, a BBS, a file transfer.  It lives in another
//! process, and this module is as much of it as the link thread sees —
//! two channels and nothing else.  Nothing here knows about gRPC,
//! listeners, or which program is on the far end.
//!
//! Design: [architecture](../../docs/design/ax25-netrom-architecture.md)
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
//! sent without waiting and never goes missing behind unread data.

// The link thread is the only user until the session server lands
// (ukza-7fy); the Session half is exercised by tests meanwhile.

use bytes::Bytes;

use protocol::ax25::Pid;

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
    Data { pid: Pid, data: Bytes },
    /// Take the link down.
    Disconnect,
}

/// What a link tells its session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Received {
    /// The link is up.  Sent once, before any data.
    Connected,
    /// Data off the wire, under the PID it arrived with.
    Data { pid: Pid, data: Bytes },
    /// The link started over under the session.  The session stays;
    /// whatever was in flight in either direction is gone, and
    /// nothing says which bytes those were.
    Reset(Reset),
    /// The link is down and nothing further will arrive.
    Closed(Closed),
}

/// Why a link started over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reset {
    /// The peer sent SABM(E) to a link that was up (AX.25 6.3.1).
    Remote,
}

/// Why a link went down.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Closed {
    /// Either end disconnected cleanly.
    Normal,
    /// Retries exhausted with no answer.
    Timeout,
    /// The link failed underneath us.
    LinkFailure,
    /// The engine is shutting down and took the link with it.
    EngineShutdown,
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
}

/// The link thread's end of a session.
pub(crate) struct Attachment {
    /// Toward the session.  Bounded, and never blocked on: the link
    /// thread asks for a slot and leaves the rest in the receive
    /// window, which is what turns a slow session into RNR.
    up: tokio::sync::mpsc::Sender<Received>,
    /// The slot `Closed` will take, reserved before anything else
    /// could.  Dropped unused if the session goes first.
    closed: tokio::sync::mpsc::OwnedPermit<Received>,
    /// From the session.  Crossbeam, because the link thread's
    /// `select!` must wake on it alongside frames and timers.
    down: crossbeam_channel::Receiver<Request>,
}

/// The session's end of a link.
pub(crate) struct Session {
    up: tokio::sync::mpsc::Receiver<Received>,
    down: crossbeam_channel::Sender<Request>,
}

/// The reading half of a session.
pub(crate) struct Reader(tokio::sync::mpsc::Receiver<Received>);

/// The writing half of a session.
///
/// Separate from the reader because the two ends up in different
/// places: the reader is the response stream, the writer is the task
/// draining the request stream.
#[derive(Clone)]
pub(crate) struct Writer(crossbeam_channel::Sender<Request>);

/// Connect a session to a link, returning an end for each.
pub(crate) fn attach() -> (Attachment, Session) {
    let (up_tx, up_rx) = tokio::sync::mpsc::channel(UP_CAPACITY + 1);
    let (down_tx, down_rx) = crossbeam_channel::bounded(DOWN_CAPACITY);
    // A channel nobody has sent on has room for this.
    let closed = up_tx
        .clone()
        .try_reserve_owned()
        .unwrap_or_else(|_| unreachable!("a new channel has room for Closed"));
    (
        Attachment {
            up: up_tx,
            closed,
            down: down_rx,
        },
        Session {
            up: up_rx,
            down: down_tx,
        },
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

    /// Tell the session the link is gone.
    ///
    /// The last thing a link says, into the slot reserved for it when
    /// the session attached: it neither waits for a session that has
    /// stopped reading nor goes missing behind what it has not read.
    /// A session that has already gone hears nothing, and there is
    /// nobody left to mind.
    /// Whether the session has gone: nothing sent up would be read.
    pub(crate) fn gone(&self) -> bool {
        self.up.is_closed()
    }

    pub(crate) fn send_closed(self, why: Closed) {
        self.closed.send(Received::Closed(why));
    }

    /// The channel to select on for requests from the session.
    pub(crate) fn requests(&self) -> &crossbeam_channel::Receiver<Request> {
        &self.down
    }
}

impl Session {
    /// Take whatever the link has already said, without waiting.
    #[cfg(test)]
    pub(crate) fn try_recv(&mut self) -> Option<Received> {
        self.up.try_recv().ok()
    }

    /// Ask the link to put `data` on the wire.
    ///
    /// Blocks while the link is not ready for it, which is the
    /// backpressure a writer should feel.  Call it off the async
    /// runtime.
    #[cfg(test)]
    pub(crate) fn send(&self, pid: Pid, data: Bytes) -> Result<(), Gone> {
        self.down
            .send(Request::Data { pid, data })
            .map_err(|_| Gone)
    }

    /// Ask the link to come down.
    #[cfg(test)]
    pub(crate) fn disconnect(&self) -> Result<(), Gone> {
        self.down.send(Request::Disconnect).map_err(|_| Gone)
    }

    /// Split into the halves that read and write.
    pub(crate) fn split(self) -> (Reader, Writer) {
        (Reader(self.up), Writer(self.down))
    }
}

impl Reader {
    /// Wait for the next thing the link has to say.
    ///
    /// `None` once the link is gone.
    pub(crate) async fn recv(&mut self) -> Option<Received> {
        self.0.recv().await
    }

    /// Whatever the link has already said, without waiting: `Ok(None)`
    /// is nothing yet.  For a reader on a thread of its own, which
    /// polls between the things it waits on.
    pub(crate) fn try_recv(&mut self) -> Result<Option<Received>, Gone> {
        use tokio::sync::mpsc::error::TryRecvError;
        match self.0.try_recv() {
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
        self.0.send(Request::Data { pid, data }).map_err(|_| Gone)
    }

    /// Ask the link to put `data` on the wire, or have it back at
    /// once when the link is not ready for it.  For a writer that
    /// must never wait on a link: a router with other links to serve.
    pub(crate) fn try_send(&self, pid: Pid, data: Bytes) -> Result<(), NotTaken> {
        use crossbeam_channel::TrySendError;
        match self.0.try_send(Request::Data { pid, data }) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(Request::Data { data, .. })) => Err(NotTaken::Full(data)),
            Err(TrySendError::Full(Request::Disconnect)) => unreachable!("data was offered"),
            Err(TrySendError::Disconnected(_)) => Err(NotTaken::Gone),
        }
    }

    /// Ask the link to come down.
    pub(crate) fn disconnect(&self) -> Result<(), Gone> {
        self.0.send(Request::Disconnect).map_err(|_| Gone)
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Gone;

impl std::fmt::Display for Gone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the link is gone")
    }
}

impl std::error::Error for Gone {}

#[cfg(test)]
mod tests {
    use super::*;

    /// A data message, as the link passes it up.
    fn data(info: &'static [u8]) -> Received {
        Received::Data {
            pid: Pid::NoLayer3,
            data: Bytes::from_static(info),
        }
    }

    /// Give the session `UP_CAPACITY` messages it does not read.
    fn fill(attachment: &Attachment) {
        for _ in 0..UP_CAPACITY {
            attachment
                .room()
                .unwrap()
                .expect("room for another")
                .send(data(b"x"));
        }
    }

    #[test]
    fn a_session_with_room_takes_what_the_link_passes_up() {
        let (attachment, mut session) = attach();
        attachment
            .room()
            .unwrap()
            .expect("a new session has room")
            .send(Received::Connected);
        assert_eq!(session.try_recv(), Some(Received::Connected));
    }

    #[test]
    fn a_session_that_stops_reading_runs_out_of_room() {
        let (attachment, _session) = attach();
        fill(&attachment);
        // The link thread will now leave data in the receive window,
        // which is what makes the peer see RNR.
        assert!(attachment.room().unwrap().is_none());
    }

    #[test]
    fn a_full_channel_is_not_reported_as_delivered() {
        let (attachment, mut session) = attach();
        fill(&attachment);
        assert!(
            attachment.room().unwrap().is_none(),
            "a message the session cannot take is not delivered, and the link must know"
        );
        for _ in 0..UP_CAPACITY {
            assert_eq!(session.try_recv(), Some(data(b"x")));
        }
        assert_eq!(session.try_recv(), None);
    }

    #[test]
    fn closed_reaches_a_session_that_has_stopped_reading_without_waiting() {
        let (attachment, mut session) = attach();
        fill(&attachment);
        assert!(attachment.room().unwrap().is_none());

        // The link is going down and the session has not read a thing.
        // Closed is the last thing the link says, and the link thread
        // has timers to run: it may not wait for the session.
        let telling = std::thread::spawn(move || attachment.send_closed(Closed::Normal));
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(
            telling.is_finished(),
            "the link thread must not be held by a session that is not reading"
        );

        // Nor is Closed lost: it is there after the data, when the
        // session does read.
        for _ in 0..UP_CAPACITY {
            assert_eq!(session.try_recv(), Some(data(b"x")));
        }
        assert_eq!(session.try_recv(), Some(Received::Closed(Closed::Normal)));
        assert_eq!(session.try_recv(), None);
    }

    #[test]
    fn a_departed_session_is_reported_so_the_link_can_end() {
        let (attachment, session) = attach();
        drop(session);
        assert!(attachment.room().is_err());
    }

    #[test]
    fn a_departed_link_is_reported_to_the_writer() {
        let (attachment, session) = attach();
        drop(attachment);
        assert_eq!(session.disconnect(), Err(Gone));
        assert_eq!(
            session.send(Pid::NoLayer3, Bytes::from_static(b"x")),
            Err(Gone)
        );
    }
}

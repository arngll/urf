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
//! the link's timers.  It checks for room and declines to take what it
//! cannot pass on.

// The link thread is the only user until the session server lands
// (ukza-7fy); the Session half is exercised by tests meanwhile.
#![allow(dead_code)]

use bytes::Bytes;

use protocol::ax25::Pid;

/// How many messages a link may have in flight toward its session.
///
/// Small: see the module note on backpressure.  Enough to absorb the
/// jitter of a session that reads in bursts, not enough to hide a
/// session that has stopped reading.
const UP_CAPACITY: usize = 8;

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
    /// The link is down and nothing further will arrive.
    Closed(Closed),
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
}

/// The link thread's end of a session.
pub(crate) struct Attachment {
    /// Toward the session.  Bounded, and never blocked on: the link
    /// thread checks for room and leaves the rest in the receive
    /// window, which is what turns a slow session into RNR.
    up: tokio::sync::mpsc::Sender<Received>,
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
    let (up_tx, up_rx) = tokio::sync::mpsc::channel(UP_CAPACITY);
    let (down_tx, down_rx) = crossbeam_channel::bounded(DOWN_CAPACITY);
    (
        Attachment {
            up: up_tx,
            down: down_rx,
        },
        Session {
            up: up_rx,
            down: down_tx,
        },
    )
}

impl Attachment {
    /// Whether the session can take another message right now.
    ///
    /// The link thread asks before it drains the receive window, so
    /// that what it cannot pass on stays where the flow-control
    /// machinery can see it.
    pub(crate) fn has_room(&self) -> bool {
        self.up.capacity() > 0
    }

    /// Pass something up to the session.
    ///
    /// Returns `false` if the session is gone, which ends the link.
    /// Never blocks: callers must have asked [`has_room`] first, and
    /// this thread is the only sender.
    ///
    /// [`has_room`]: Attachment::has_room
    pub(crate) fn send(&self, message: Received) -> bool {
        !matches!(
            self.up.try_send(message),
            Err(tokio::sync::mpsc::error::TrySendError::Closed(_))
        )
    }

    /// Tell the session the link is gone, waiting for it to be heard.
    ///
    /// Blocking is right here and nowhere else: this is the last thing
    /// a link says, so there are no timers left to service, and losing
    /// it would leave the session unable to tell a clean disconnect
    /// from a failure.  The caller is a plain thread, never the async
    /// runtime.
    pub(crate) fn send_closed(&self, why: Closed) {
        let _ = self.up.blocking_send(Received::Closed(why));
    }

    /// The channel to select on for requests from the session.
    pub(crate) fn requests(&self) -> &crossbeam_channel::Receiver<Request> {
        &self.down
    }
}

impl Session {
    /// Wait for the next thing the link has to say.
    ///
    /// `None` once the link is gone.
    pub(crate) async fn recv(&mut self) -> Option<Received> {
        self.up.recv().await
    }

    /// Take whatever the link has already said, without waiting.
    pub(crate) fn try_recv(&mut self) -> Option<Received> {
        self.up.try_recv().ok()
    }

    /// Ask the link to put `data` on the wire.
    ///
    /// Blocks while the link is not ready for it, which is the
    /// backpressure a writer should feel.  Call it off the async
    /// runtime.
    pub(crate) fn send(&self, pid: Pid, data: Bytes) -> Result<(), Gone> {
        self.down
            .send(Request::Data { pid, data })
            .map_err(|_| Gone)
    }

    /// Ask the link to come down.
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
}

impl Writer {
    /// Ask the link to put `data` on the wire.
    ///
    /// Blocks while the link is not ready for it -- that wait is the
    /// backpressure a writer should feel, and swallowing it would mean
    /// accepting data the radio cannot carry.  Call it off the async
    /// runtime.
    pub(crate) fn send(&self, pid: Pid, data: Bytes) -> Result<(), Gone> {
        self.0.send(Request::Data { pid, data }).map_err(|_| Gone)
    }

    /// Ask the link to come down.
    pub(crate) fn disconnect(&self) -> Result<(), Gone> {
        self.0.send(Request::Disconnect).map_err(|_| Gone)
    }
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

    #[test]
    fn a_session_with_room_takes_what_the_link_passes_up() {
        let (attachment, mut session) = attach();
        assert!(attachment.has_room());
        assert!(attachment.send(Received::Connected));
        assert_eq!(session.try_recv(), Some(Received::Connected));
    }

    #[test]
    fn a_session_that_stops_reading_runs_out_of_room() {
        let (attachment, _session) = attach();
        for _ in 0..UP_CAPACITY {
            assert!(attachment.has_room());
            assert!(attachment.send(Received::Data {
                pid: Pid::NoLayer3,
                data: Bytes::from_static(b"x"),
            }));
        }
        // The link thread will now leave data in the receive window,
        // which is what makes the peer see RNR.
        assert!(!attachment.has_room());
    }

    #[test]
    #[ignore = "ukza-7fy.9.2: send reports a full channel as delivered"]
    fn a_full_channel_is_not_reported_as_delivered() {
        let (attachment, _session) = attach();
        for _ in 0..UP_CAPACITY {
            assert!(attachment.send(Received::Data {
                pid: Pid::NoLayer3,
                data: Bytes::from_static(b"x"),
            }));
        }
        assert!(
            !attachment.send(Received::Data {
                pid: Pid::NoLayer3,
                data: Bytes::from_static(b"y"),
            }),
            "a message the session cannot take is not delivered, and the link must know"
        );
    }

    #[test]
    #[ignore = "ukza-7fy.9.2: Closed waits on a full channel"]
    fn closed_reaches_a_session_that_has_stopped_reading_without_waiting() {
        let (attachment, mut session) = attach();
        for _ in 0..UP_CAPACITY {
            assert!(attachment.has_room());
            assert!(attachment.send(Received::Data {
                pid: Pid::NoLayer3,
                data: Bytes::from_static(b"x"),
            }));
        }
        assert!(!attachment.has_room());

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
            assert_eq!(
                session.try_recv(),
                Some(Received::Data {
                    pid: Pid::NoLayer3,
                    data: Bytes::from_static(b"x"),
                })
            );
        }
        assert_eq!(session.try_recv(), Some(Received::Closed(Closed::Normal)));
        assert_eq!(session.try_recv(), None);
    }

    #[test]
    fn a_departed_session_is_reported_so_the_link_can_end() {
        let (attachment, session) = attach();
        drop(session);
        assert!(!attachment.send(Received::Connected));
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

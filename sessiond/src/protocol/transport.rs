// SPDX-License-Identifier: MIT

//! Transport adapter: the interface between transport and session.
//!
//! Design: [session-wiring](/docs/design/session-wiring.md)
//!
//! The [`Adapter`] trait is implemented by transport tasks (AX.25
//! connected-mode link, NET/ROM circuit, ARNGLL, etc.).  The session
//! holds an `Arc<dyn Adapter>` and calls `send`/`recv` on it.
//!
//! - `recv().await` — blocks until data, a reset or a close arrives
//!   from the wire.
//! - `send().await` — blocks until the transport accepts the data.
//!   Backpressure from a slow link is felt here naturally.
//! - `disconnect()` — tears down the connection.
//!
//! The implementation owns the internal channels (SPSC in each
//! direction).  The link task's `select!` loop reads the
//! session→link channel and writes to the link→session channel;
//! flow control (RNR/RR) is driven by channel capacity.

use bytes::Bytes;

/// Transport error — why a transport operation failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// This side called `disconnect` — nothing further is sent or read.
    Disconnected,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Disconnected => write!(f, "disconnected"),
        }
    }
}

impl std::error::Error for Error {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Received {
    Data(Bytes),
    Reset(Reset),
    Closed(Close),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reset {
    pub reason: ResetReason,
    pub detail: String,
}

impl std::fmt::Display for Reset {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.detail.is_empty() {
            write!(f, "{}", self.reason)
        } else {
            write!(f, "{}: {}", self.reason, self.detail)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetReason {
    Remote,
}

impl std::fmt::Display for ResetReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Remote => "by remote",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Close {
    pub reason: Reason,
    pub detail: String,
}

impl Close {
    pub fn normal() -> Self {
        Self { reason: Reason::Normal, detail: String::new() }
    }
}

impl std::fmt::Display for Close {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.detail.is_empty() {
            write!(f, "{}", self.reason)
        } else {
            write!(f, "{}: {}", self.reason, self.detail)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    Normal,
    RemoteBusy,
    Timeout,
    LinkFailure,
    EngineShutdown,
    EngineFailure,
}

impl std::fmt::Display for Reason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Normal => "by remote",
            Self::RemoteBusy => "remote busy",
            Self::Timeout => "timeout",
            Self::LinkFailure => "link failure",
            Self::EngineShutdown => "engine shutdown",
            Self::EngineFailure => "engine failure",
        })
    }
}

/// Bridge between transport and session.
///
/// Implemented by the transport task (the link task struct for
/// AX.25, the circuit task for NET/ROM, etc.).  The session holds
/// `Arc<dyn Adapter>` and calls these methods.
///
/// `send` and `recv` are async — they block when the transport
/// can't keep up (`send`) or when no data is available (`recv`).
/// This gives natural flow control in both directions.
#[async_trait::async_trait]
pub trait Adapter: Send + Sync {
    /// Send data toward the wire (session → transport).
    ///
    /// Blocks if the transport's input buffer is full (backpressure).
    async fn send(&self, data: Bytes) -> Result<(), Error>;

    /// Receive data from the wire (transport → session).
    ///
    /// Returns `Ok(Received::Data)` when data arrives,
    /// `Ok(Received::Reset)` when the link beneath the conversation
    /// started over, `Ok(Received::Closed)` when the far end or the
    /// transport ended it, and `Err` when this side disconnected.
    async fn recv(&self) -> Result<Received, Error>;

    /// Tear down the connection.
    fn disconnect(&self);
}

pub fn pump<IO>(circuit: std::sync::Arc<dyn Adapter>, io: IO)
where
    IO: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + 'static,
{
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (mut from_io, mut to_io) = tokio::io::split(io);
    let inbound = circuit.clone();
    tokio::spawn(async move {
        let mut chunk = vec![0u8; 16 * 1024];
        loop {
            match from_io.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if inbound.send(Bytes::copy_from_slice(&chunk[..n])).await.is_err() {
                        return;
                    }
                }
            }
        }
        inbound.disconnect();
    });
    tokio::spawn(async move {
        loop {
            match circuit.recv().await {
                Ok(Received::Data(data)) => {
                    if to_io.write_all(&data).await.is_err() {
                        circuit.disconnect();
                        break;
                    }
                }
                Ok(Received::Reset(_)) => {}
                Ok(Received::Closed(_)) | Err(_) => break,
            }
        }
        let _ = to_io.shutdown().await;
    });
}

/// Create a connected pair of in-memory adapters.
///
/// Bytes sent on one endpoint arrive at the other.  `disconnect()`
/// on either endpoint (or dropping it) ends the conversation: the
/// peer's `recv` returns `Received::Closed` with [`Reason::Normal`]
/// and further `send`s fail with [`Error::Disconnected`].  Used by
/// tests and in-process loopback.
pub fn pair(capacity: usize) -> (ChannelAdapter, ChannelAdapter) {
    let (a_tx, b_rx) = tokio::sync::mpsc::channel(capacity);
    let (b_tx, a_rx) = tokio::sync::mpsc::channel(capacity);
    let closed = std::sync::Arc::new(tokio_util::sync::CancellationToken::new());
    (
        ChannelAdapter { tx: a_tx, rx: tokio::sync::Mutex::new(a_rx), closed: closed.clone() },
        ChannelAdapter { tx: b_tx, rx: tokio::sync::Mutex::new(b_rx), closed },
    )
}

/// An in-memory [`Adapter`] endpoint; see [`pair`].
pub struct ChannelAdapter {
    tx: tokio::sync::mpsc::Sender<Bytes>,
    rx: tokio::sync::Mutex<tokio::sync::mpsc::Receiver<Bytes>>,
    closed: std::sync::Arc<tokio_util::sync::CancellationToken>,
}

#[async_trait::async_trait]
impl Adapter for ChannelAdapter {
    async fn send(&self, data: Bytes) -> Result<(), Error> {
        if self.closed.is_cancelled() {
            return Err(Error::Disconnected);
        }
        tokio::select! {
            _ = self.closed.cancelled() => Err(Error::Disconnected),
            sent = self.tx.send(data) => sent.map_err(|_| Error::Disconnected),
        }
    }

    async fn recv(&self) -> Result<Received, Error> {
        let mut rx = self.rx.lock().await;
        let data = tokio::select! {
            biased;
            data = rx.recv() => data,
            _ = self.closed.cancelled() => rx.try_recv().ok(),
        };
        Ok(match data {
            Some(data) => Received::Data(data),
            None => Received::Closed(Close::normal()),
        })
    }

    fn disconnect(&self) {
        self.closed.cancel();
    }
}

/// Whole lines taken off the front of `held`, each without its
/// terminator, which is any byte in `ends`; what follows the last
/// terminator stays for the next read.  An empty line says nothing
/// and is not given up, so CR LF ends one line, not two.
pub fn lines(held: &mut Vec<u8>, ends: &[u8]) -> Vec<Vec<u8>> {
    let mut whole = Vec::new();
    while let Some(end) = held.iter().position(|b| ends.contains(b)) {
        let line: Vec<u8> = held.drain(..=end).collect();
        let line = line[..end].to_vec();
        if !line.is_empty() {
            whole.push(line);
        }
    }
    whole
}

/// Frames set apart by one delimiter byte, each decoded by `decode`:
/// the frame is what lies between delimiters, and an empty or
/// malformed one is passed over for the next.  What follows the last
/// delimiter waits for the rest of its frame.
pub struct Delimited<E> {
    delimiter: u8,
    decode: fn(&[u8]) -> Result<Vec<u8>, E>,
}

impl<E> Delimited<E> {
    pub fn new(delimiter: u8, decode: fn(&[u8]) -> Result<Vec<u8>, E>) -> Self {
        Self { delimiter, decode }
    }
}

impl<E> tokio_util::codec::Decoder for Delimited<E> {
    type Item = Vec<u8>;
    type Error = std::io::Error;

    fn decode(&mut self, src: &mut bytes::BytesMut) -> Result<Option<Vec<u8>>, std::io::Error> {
        use bytes::Buf;
        loop {
            let Some(start) = src.iter().position(|&b| b != self.delimiter) else {
                src.clear();
                return Ok(None);
            };
            src.advance(start);
            let Some(end) = src.iter().position(|&b| b == self.delimiter) else {
                return Ok(None);
            };
            let raw = src.split_to(end);
            src.advance(1);
            if let Ok(frame) = (self.decode)(&raw)
                && !frame.is_empty()
            {
                return Ok(Some(frame));
            }
        }
    }
}

#[cfg(test)]
mod channel_adapter_tests {
    use super::*;

    #[tokio::test]
    async fn what_was_sent_before_hanging_up_is_still_read() {
        let (a, b) = pair(4);
        a.send(Bytes::from_static(b"goodbye")).await.unwrap();
        a.disconnect();
        assert_eq!(b.recv().await, Ok(Received::Data(Bytes::from_static(b"goodbye"))));
        assert_eq!(b.recv().await, Ok(Received::Closed(Close::normal())));
    }

    #[tokio::test]
    async fn pair_delivers_both_directions() {
        let (a, b) = pair(4);
        a.send(Bytes::from_static(b"ping")).await.unwrap();
        assert_eq!(b.recv().await, Ok(Received::Data(Bytes::from_static(b"ping"))));
        b.send(Bytes::from_static(b"pong")).await.unwrap();
        assert_eq!(a.recv().await, Ok(Received::Data(Bytes::from_static(b"pong"))));
    }

    #[tokio::test]
    async fn disconnect_ends_conversation() {
        let (a, b) = pair(4);
        a.disconnect();
        assert_eq!(b.recv().await, Ok(Received::Closed(Close::normal())));
        assert_eq!(a.send(Bytes::from_static(b"x")).await, Err(Error::Disconnected));
    }

    #[tokio::test]
    async fn dropped_peer_reads_as_clean_disconnect() {
        let (a, b) = pair(4);
        drop(a);
        assert_eq!(b.recv().await, Ok(Received::Closed(Close::normal())));
    }

    #[test]
    fn a_close_reads_as_its_reason_and_what_the_engine_added() {
        let bare = Close { reason: Reason::LinkFailure, detail: String::new() };
        assert_eq!(bare.to_string(), "link failure");
        let told = Close { reason: Reason::Timeout, detail: "T1 retries exhausted".to_owned() };
        assert_eq!(told.to_string(), "timeout: T1 retries exhausted");
        assert_eq!(Close::normal().to_string(), "by remote");
        assert_eq!(Reason::RemoteBusy.to_string(), "remote busy");
        assert_eq!(Reason::EngineShutdown.to_string(), "engine shutdown");
        assert_eq!(Reason::EngineFailure.to_string(), "engine failure");
    }

    #[test]
    fn a_reset_reads_as_who_started_the_link_over_and_what_the_engine_added() {
        let bare = Reset { reason: ResetReason::Remote, detail: String::new() };
        assert_eq!(bare.to_string(), "by remote");
        let told = Reset { reason: ResetReason::Remote, detail: "SABM while up".to_owned() };
        assert_eq!(told.to_string(), "by remote: SABM while up");
    }

    #[test]
    fn a_read_gives_up_only_whole_lines() {
        let mut held = b"/who\rhal".to_vec();
        assert_eq!(lines(&mut held, b"\r\n"), vec![b"/who".to_vec()]);
        assert_eq!(held, b"hal", "the rest waits for the end of its line");

        held.extend_from_slice(b"f\nboth\r\n");
        assert_eq!(lines(&mut held, b"\r\n"), vec![b"half".to_vec(), b"both".to_vec()]);
        assert!(held.is_empty(), "an empty line between terminators says nothing");

        let mut frames = b"one\rtwo\nstill".to_vec();
        assert_eq!(lines(&mut frames, b"\r"), vec![b"one".to_vec()]);
        assert_eq!(frames, b"two\nstill", "only the ends named end a line");
    }

    #[test]
    fn a_delimited_frame_is_given_up_whole_and_a_bad_one_is_passed_over() {
        use tokio_util::codec::Decoder;
        let upper = |raw: &[u8]| -> Result<Vec<u8>, ()> {
            if raw.contains(&b'!') { Err(()) } else { Ok(raw.to_ascii_uppercase()) }
        };
        let mut frames = Delimited::new(b'|', upper);
        let mut held = bytes::BytesMut::from(&b"||ab|bad!|cd|e"[..]);
        assert_eq!(frames.decode(&mut held).unwrap(), Some(b"AB".to_vec()));
        assert_eq!(
            frames.decode(&mut held).unwrap(),
            Some(b"CD".to_vec()),
            "the bad frame is passed over"
        );
        assert_eq!(frames.decode(&mut held).unwrap(), None, "the rest waits for its delimiter");
        assert_eq!(&held[..], b"e");
        held.extend_from_slice(b"f|");
        assert_eq!(frames.decode(&mut held).unwrap(), Some(b"EF".to_vec()));
        assert_eq!(frames.decode(&mut held).unwrap(), None);
        assert!(held.is_empty());
    }
}

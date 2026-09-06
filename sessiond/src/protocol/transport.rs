// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! Transport adapter: the interface between transport and session.
//!
//! Design: [session-wiring](/docs/design/session-wiring.md)
//!
//! The [`Adapter`] trait is implemented by transport tasks (AX.25
//! connected-mode link, NET/ROM circuit, ARNGLL, etc.).  The session
//! holds an `Arc<dyn Adapter>` and calls `send`/`recv` on it.
//!
//! - `recv().await` — blocks until data arrives from the wire.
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
    /// Remote sent DISC or equivalent — clean shutdown.
    Disconnected,
    Closed(Close),
    /// Unrecoverable protocol error (FRMR, etc.).
    ProtocolError,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Disconnected => write!(f, "disconnected"),
            Self::Closed(close) => write!(f, "{close}"),
            Self::ProtocolError => write!(f, "protocol error"),
        }
    }
}

impl std::error::Error for Error {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Close {
    pub reason: Reason,
    pub detail: String,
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
    RemoteBusy,
    Timeout,
    LinkFailure,
    EngineShutdown,
}

impl std::fmt::Display for Reason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::RemoteBusy => "remote busy",
            Self::Timeout => "timeout",
            Self::LinkFailure => "link failure",
            Self::EngineShutdown => "engine shutdown",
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
    /// Returns `Ok(Some(data))` when data arrives, `Ok(None)` on
    /// clean disconnect, `Err` on error.
    async fn recv(&self) -> Result<Option<Bytes>, Error>;

    /// Tear down the connection.
    fn disconnect(&self);
}

/// Create a connected pair of in-memory adapters.
///
/// Bytes sent on one endpoint arrive at the other.  `disconnect()`
/// on either endpoint (or dropping it) ends the conversation: the
/// peer's `recv` returns `Ok(None)` and further `send`s fail with
/// [`Error::Disconnected`].  Used by tests and in-process loopback.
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

    async fn recv(&self) -> Result<Option<Bytes>, Error> {
        let mut rx = self.rx.lock().await;
        tokio::select! {
            _ = self.closed.cancelled() => Ok(None),
            data = rx.recv() => Ok(data),
        }
    }

    fn disconnect(&self) {
        self.closed.cancel();
    }
}

#[cfg(test)]
mod channel_adapter_tests {
    use super::*;

    #[tokio::test]
    async fn pair_delivers_both_directions() {
        let (a, b) = pair(4);
        a.send(Bytes::from_static(b"ping")).await.unwrap();
        assert_eq!(b.recv().await.unwrap(), Some(Bytes::from_static(b"ping")));
        b.send(Bytes::from_static(b"pong")).await.unwrap();
        assert_eq!(a.recv().await.unwrap(), Some(Bytes::from_static(b"pong")));
    }

    #[tokio::test]
    async fn disconnect_ends_conversation() {
        let (a, b) = pair(4);
        a.disconnect();
        assert_eq!(b.recv().await.unwrap(), None);
        assert_eq!(a.send(Bytes::from_static(b"x")).await, Err(Error::Disconnected));
    }

    #[tokio::test]
    async fn dropped_peer_reads_as_clean_disconnect() {
        let (a, b) = pair(4);
        drop(a);
        assert_eq!(b.recv().await.unwrap(), None);
    }

    #[test]
    fn a_close_reads_as_its_reason_and_what_the_engine_added() {
        let bare = Close { reason: Reason::LinkFailure, detail: String::new() };
        assert_eq!(bare.to_string(), "link failure");
        assert_eq!(Error::Closed(bare).to_string(), "link failure");
        let told = Close { reason: Reason::Timeout, detail: "T1 retries exhausted".to_owned() };
        assert_eq!(told.to_string(), "timeout: T1 retries exhausted");
        assert_eq!(Reason::RemoteBusy.to_string(), "remote busy");
        assert_eq!(Reason::EngineShutdown.to_string(), "engine shutdown");
    }
}

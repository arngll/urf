// SPDX-License-Identifier: GPL-3.0-or-later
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
    /// Retransmit timeout with retries exhausted.
    Timeout,
    /// Unrecoverable protocol error (FRMR, etc.).
    ProtocolError,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Disconnected => write!(f, "disconnected"),
            Self::Timeout => write!(f, "timeout"),
            Self::ProtocolError => write!(f, "protocol error"),
        }
    }
}

impl std::error::Error for Error {}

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

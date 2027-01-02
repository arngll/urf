//! TX request types and frame encoding.
//!
//! A TX request arrives via gRPC and is routed to the TX thread of its
//! channel, which uses the encoder for the requested modulation.  The
//! modulation must be one of those configured on the channel.

use std::time::Instant;

use bytes::Bytes;

use crate::config::{Framing, Modulation};

/// A transmit request queued for a channel's TX handler.
#[derive(Debug)]
pub struct TxRequest {
    /// Payload bytes to transmit.
    pub payload: Bytes,
    /// How to frame the payload.
    pub framing: Framing,
    /// Which modulation to use (must be in the channel's configured set).
    pub modulation: Modulation,
    pub skip_persistence: bool,
    pub deadline: Option<Instant>,
    /// Channel for the result, which the gRPC service returns to the
    /// client.
    pub reply: tokio::sync::oneshot::Sender<TxResult>,
}

/// Result of a TX request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TxResult {
    Accepted,
    TooLate,
    Error(String),
}

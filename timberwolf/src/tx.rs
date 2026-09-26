//! TX request types and frame encoding.
//!
//! A TX request arrives via gRPC, gets routed to the correct channel's
//! TX handler, which selects the encoder matching the requested modulation
//! from the channel's configured set.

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
    /// Response channel — signals accepted/error back to gRPC.
    pub reply: tokio::sync::oneshot::Sender<TxResult>,
}

/// Result of a TX request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TxResult {
    Accepted,
    Error(String),
}

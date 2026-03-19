#![allow(dead_code)]
//! TX request types and frame encoding.
//!
//! A TX request arrives via gRPC, gets routed to the correct processing
//! thread (by channel ID), and the thread handles PTT, encoding, and
//! modulation.

use bytes::Bytes;

use crate::config::{Framing, Modulation};

/// A transmit request queued for a processing thread.
#[derive(Debug)]
pub struct TxRequest {
    /// Payload bytes to transmit.
    pub payload: Bytes,
    /// How to frame the payload.
    pub framing: Framing,
    /// Requested modulation (must match the processing thread's modulation).
    pub modulation: Modulation,
    /// Response channel — signals accepted/error back to gRPC.
    pub reply: tokio::sync::oneshot::Sender<TxResult>,
}

/// Result of a TX request.
#[derive(Debug)]
pub enum TxResult {
    Accepted,
    Error(String),
}

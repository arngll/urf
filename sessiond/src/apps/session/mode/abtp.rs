// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! ABTP session mode.
//!
//! Design: [abtp-wiring](/docs/design/abtp-wiring.md)
//!
//! Handles inbound ABTP connections.  An ABTP session uses raw binary
//! transport with COBS framing and HMAC-SHA256 authenticated frames.
//! The sans-IO [`AbtpSession`] state machine drives the protocol;
//! this module wires it to session IO and the message store.

use std::future::Future;
use std::pin::Pin;

use bytes::BytesMut;
use tokio_util::codec::Decoder;
use tracing::{debug, info, warn};

use crate::protocol::abtp::{
    framing::{self, CobsFrameDecoder},
    session::{AbtpSession, Action},
};

use super::{Mode, Next};
use crate::apps::session::{Io, State};

/// Inbound ABTP session mode.
///
/// Ephemeral — created fresh for each ABTP connection, never cached.
/// Phase 1 uses a pre-shared key; SRP-6a key exchange will replace
/// this in a later phase.
pub(super) struct AbtpMode {
    /// 32-byte session key for HMAC frame authentication.
    session_key: [u8; 32],
}

impl AbtpMode {
    /// Create an ABTP mode with the given session key.
    pub fn new(session_key: [u8; 32]) -> Self {
        Self { session_key }
    }

    /// Inner run loop — separated so `run` can bracket with raw mode.
    async fn run_inner<I: Io>(&mut self, io: &mut I, _state: &mut State) -> Option<Next> {
        let mut session = AbtpSession::new(self.session_key);
        let mut decoder = CobsFrameDecoder;
        let mut buf = BytesMut::with_capacity(4096);
        let mut read_buf = [0u8; 1024];
        let mut payload_acc: Vec<u8> = Vec::new();

        loop {
            // Read bytes from transport.
            match io.read_raw_bytes(&mut read_buf).await {
                Ok(0) => break, // EOF
                Ok(n) => buf.extend_from_slice(&read_buf[..n]),
                Err(_) => break,
            }

            // Extract and process all complete COBS frames.
            loop {
                match decoder.decode(&mut buf) {
                    Ok(Some(frame_data)) => {
                        if let Err(e) = session.receive_frame(&frame_data) {
                            warn!("ABTP frame error: {e}");
                            continue;
                        }

                        for action in session.drain_actions() {
                            match action {
                                Action::SendFrame(data) => {
                                    let encoded = framing::encode(&data);
                                    if io.send_raw(&encoded).await.is_err() {
                                        return None;
                                    }
                                }
                                Action::TransferRequested(transfer) => {
                                    info!(
                                        "ABTP transfer requested: type={:?}, size={}",
                                        transfer.transfer_type, transfer.total_size
                                    );
                                    payload_acc.clear();
                                    if let Err(e) = session.begin_receive(transfer) {
                                        warn!("ABTP: {e}");
                                        return None;
                                    }
                                }
                                Action::DeliverPayload(data) => {
                                    debug!("ABTP payload chunk: {} bytes", data.len());
                                    payload_acc.extend_from_slice(&data);
                                }
                                Action::TransferComplete { crc32 } => {
                                    info!(
                                        "ABTP transfer complete: {} bytes, CRC32={crc32:#010x}",
                                        payload_acc.len()
                                    );
                                    // Phase 1: log the completed transfer.
                                    // Future: deliver to ForwardHandle / message store.
                                    payload_acc.clear();
                                }
                                Action::Close(reason) => {
                                    if let Some(ref r) = reason {
                                        info!("ABTP session closed: {r}");
                                    }
                                    return None;
                                }
                                Action::Acknowledged { .. } | Action::Refused(_) => {}
                            }
                        }
                    }
                    Ok(None) => break, // Need more data
                    Err(e) => {
                        warn!("COBS decode error: {e}");
                        return None;
                    }
                }
            }
        }

        None // Disconnect on EOF
    }
}

impl<I: Io> Mode<I> for AbtpMode {
    fn run<'a>(
        &'a mut self,
        io: &'a mut I,
        state: &'a mut State,
    ) -> Pin<Box<dyn Future<Output = Option<Next>> + Send + 'a>> {
        Box::pin(async move {
            io.set_raw(true);
            let result = self.run_inner(io, state).await;
            io.set_raw(false);
            result
        })
    }

    fn suspend(&mut self, _io: &mut I) {
        // Ephemeral mode — nothing to preserve.
    }
}

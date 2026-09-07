// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! Radio transport handle and bridging task for the TTY layer.
//!
//! [`RadioNetworkHandle`] implements
//! [`tty::NetworkHandle`](crate::apps::tty::NetworkHandle), writing
//! TTY output back to the radio link through the session's
//! [`Adapter`].  [`radio_bridge`] reads inbound data from the
//! adapter and feeds it into the TTY's feed channel.

use std::sync::Arc;

use bytes::Bytes;
use tokio::sync::mpsc;

use crate::apps::tty;
use crate::protocol::transport::{Adapter, Received};

/// TTY network handle for radio (AX.25 / NET/ROM) connections.
pub struct RadioNetworkHandle {
    adapter: Arc<dyn Adapter>,
}

impl RadioNetworkHandle {
    pub fn new(adapter: Arc<dyn Adapter>) -> Self {
        Self { adapter }
    }
}

impl tty::NetworkHandle for RadioNetworkHandle {
    async fn write(&mut self, data: &[u8]) {
        let _ = self.adapter.send(Bytes::copy_from_slice(data)).await;
    }

    async fn flush(&mut self) {
        // The engine owns radio-side buffering and pacing.
    }

    fn set_raw(&mut self, _raw: bool) {
        // Radio links are inherently raw at the transport level.
    }
}

/// Bridge inbound adapter data into the TTY task.
///
/// Exits on disconnect or channel closure, which triggers TTY and
/// session shutdown.
pub(super) async fn radio_bridge(adapter: Arc<dyn Adapter>, feed_tx: mpsc::Sender<Bytes>) {
    // Anything but data — a close or our own disconnect — ends the bridge.
    loop {
        match adapter.recv().await {
            Ok(Received::Data(data)) => {
                if feed_tx.send(data).await.is_err() {
                    break;
                }
            }
            Ok(Received::Reset(reset)) => {
                log::info!("radio session: link reset {reset}");
            }
            Ok(Received::Closed(_)) | Err(_) => break,
        }
    }
}

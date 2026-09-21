// SPDX-License-Identifier: MIT

//! Radio transport handle and bridging task for the TTY layer.
//!
//! [`RadioNetworkHandle`] implements
//! [`tty::NetworkHandle`], writing
//! TTY output back to the radio link through the circuit's
//! [`Sender`].  `radio_bridge` reads inbound data from its
//! [`Reader`] and feeds it into the TTY's feed channel.

use bytes::Bytes;
use tokio::sync::mpsc;

use crate::apps::tty;
use crate::protocol::transport::{Reader, Received, Sender};

/// TTY network handle for radio (AX.25 / NET/ROM) connections.
pub struct RadioNetworkHandle {
    sender: Sender,
}

impl RadioNetworkHandle {
    pub fn new(sender: Sender) -> Self {
        Self { sender }
    }
}

impl tty::NetworkHandle for RadioNetworkHandle {
    async fn write(&mut self, data: &[u8]) {
        let _ = self.sender.send(Bytes::copy_from_slice(data)).await;
    }

    async fn flush(&mut self) {
        // The engine owns radio-side buffering and pacing.
    }

    fn set_raw(&mut self, _raw: bool) {
        // Radio links are inherently raw at the transport level.
    }
}

/// Bridge inbound circuit data into the TTY task.
///
/// Exits on disconnect or channel closure, which triggers TTY and
/// session shutdown.
pub(super) async fn radio_bridge(mut reader: Box<dyn Reader>, feed_tx: mpsc::Sender<Bytes>) {
    // Anything but data — a close or our own disconnect — ends the bridge.
    loop {
        match reader.recv().await {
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

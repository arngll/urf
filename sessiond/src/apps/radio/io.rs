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

use crate::apps::session::Paclen;
use crate::apps::tty;
use crate::protocol::transport::{Reader, Received, Sender};

/// TTY network handle for radio (AX.25 / NET/ROM) connections.
pub(crate) struct RadioNetworkHandle {
    sender: Sender,
    paclen: Paclen,
}

impl RadioNetworkHandle {
    pub(crate) fn new(sender: Sender, paclen: Paclen) -> Self {
        Self { sender, paclen }
    }
}

impl tty::NetworkHandle for RadioNetworkHandle {
    async fn write(&mut self, data: &[u8]) {
        for piece in self.paclen.pieces(data) {
            if self.sender.send(piece).await.is_err() {
                break;
            }
        }
    }

    async fn flush(&mut self) {
        // The engine owns radio-side buffering and pacing.
    }

    fn set_mode(&mut self, _mode: crate::apps::tty::Mode) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apps::session::Paclen;
    use crate::apps::tty::NetworkHandle;
    use crate::protocol::transport::pair;

    #[tokio::test]
    async fn a_write_longer_than_paclen_goes_out_in_paclen_sized_pieces() {
        let (near, mut far) = pair(16);
        let (sender, _reader) = near.split();
        let paclen = Paclen::default();
        paclen.set(std::num::NonZeroU16::new(4).unwrap());
        let mut handle = RadioNetworkHandle::new(sender, paclen);
        handle.write(b"hello world").await;
        let mut pieces = Vec::new();
        for _ in 0..3 {
            match far.recv().await {
                Ok(Received::Data(piece)) => pieces.push(piece),
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(pieces, [&b"hell"[..], b"o wo", b"rld"]);
    }

    #[tokio::test]
    async fn without_a_paclen_a_write_goes_out_whole() {
        let (near, mut far) = pair(16);
        let (sender, _reader) = near.split();
        let mut handle = RadioNetworkHandle::new(sender, Paclen::default());
        handle.write(b"hello world").await;
        assert!(
            matches!(far.recv().await, Ok(Received::Data(data)) if &data[..] == b"hello world")
        );
    }
}

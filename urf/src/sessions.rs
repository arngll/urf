// SPDX-License-Identifier: ISC

use bytes::Bytes;

/// Events delivered from the transport layer to an application session.
#[derive(Debug, Clone)]
pub enum SessionEvent {
    /// The L4 session has connected.
    Connected,
    /// Data received from the remote end.
    Data(Bytes),
    Reset(crate::circuit::Reset),
    Lost(crate::circuit::Loss),
    /// The session has been disconnected.
    Disconnected(crate::circuit::Close),
    Terminal(crate::circuit::Terminal),
}

impl From<crate::circuit::Received> for SessionEvent {
    fn from(received: crate::circuit::Received) -> Self {
        use crate::circuit::Received;
        match received {
            Received::Data(data) => Self::Data(data),
            Received::Reset(reset) => Self::Reset(reset),
            Received::Lost(loss) => Self::Lost(loss),
            Received::Closed(close) => Self::Disconnected(close),
            Received::Terminal(terminal) => Self::Terminal(terminal),
        }
    }
}

/// Bridge a circuit's inbound data into a
/// [`SessionEvent`] channel.
///
/// Emits `Connected` once, then `Data` per chunk and `Reset` when the
/// link beneath starts over, then `Disconnected` when the
/// conversation ends.  A transitional shim for the consumer still
/// structured around event polling, RHP (usrv-6so.28); it goes with
/// it.
pub fn spawn_event_shim(
    mut reader: Box<dyn crate::circuit::Reader>,
) -> tokio::sync::mpsc::Receiver<SessionEvent> {
    let (event_tx, event_rx) = tokio::sync::mpsc::channel(64);
    tokio::spawn(async move {
        let _ = event_tx.send(SessionEvent::Connected).await;
        while let Ok(received) = reader.recv().await {
            let closed = matches!(received, crate::circuit::Received::Closed(_));
            if event_tx.send(SessionEvent::from(received)).await.is_err() || closed {
                break;
            }
        }
    });
    event_rx
}

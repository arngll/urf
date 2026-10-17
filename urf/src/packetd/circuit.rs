// SPDX-License-Identifier: ISC

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::circuit::{self, Circuit, Error, Reader, Sender};
use crate::packet;
use crate::types::circuit::{Received, Sent};

const QUEUE: usize = 4;

pub(super) fn adapt(placed: packet::Circuit) -> Circuit {
    let (tx, rx) = mpsc::channel(QUEUE);
    let closed = CancellationToken::new();
    tokio::spawn(write(placed.writer(), rx, closed.clone()));
    Circuit::new(Sender::new(tx, closed.clone()), Box::new(Stream { placed, closed }))
}

async fn write(writer: packet::Writer, mut rx: mpsc::Receiver<Sent>, closed: CancellationToken) {
    loop {
        match circuit::next_sent(&mut rx, &closed).await {
            Some(Sent::Data(data)) => {
                if writer.send(data).await.is_err() {
                    return;
                }
            }
            Some(Sent::Terminal(_)) => {}
            None => {
                while let Ok(Sent::Data(data)) = rx.try_recv() {
                    let _ = writer.send(data).await;
                }
                writer.disconnect().await;
                return;
            }
        }
    }
}

struct Stream {
    placed: packet::Circuit,
    closed: CancellationToken,
}

#[async_trait::async_trait]
impl Reader for Stream {
    async fn recv(&mut self) -> Result<Received, Error> {
        tokio::select! {
            biased;
            received = self.placed.recv() => Ok(received),
            () = self.closed.cancelled() => Err(Error::Disconnected),
        }
    }
}

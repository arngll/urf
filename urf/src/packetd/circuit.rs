// SPDX-License-Identifier: ISC

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use super::calls::{self, Carries};
use crate::circuit::{Circuit, Ending, Error, Outbound, Outgoing, Reader, Received, Sender, Sent};
use crate::packet;

const QUEUE: usize = 4;

pub(super) struct Adapted {
    pub(super) circuit: Circuit,
    pub(super) over: CancellationToken,
    pub(super) paclen: oneshot::Receiver<u32>,
    pub(super) outbound: Arc<dyn Outbound>,
}

pub(super) fn adapt<P: Carries>(circuit: packet::Circuit<P>) -> Adapted {
    let (sent, to_send) = mpsc::channel(QUEUE);
    let (deliver, received) = mpsc::channel(QUEUE);
    let (known, paclen) = oneshot::channel();
    let ending = Ending::default();
    let writer = circuit.writer();
    tokio::spawn(write(writer.clone(), known, to_send, ending.clone()));
    let over = CancellationToken::new();
    let reading = read(circuit, deliver, ending.clone());
    let is_over = over.clone().drop_guard();
    tokio::spawn(async move {
        reading.await;
        drop(is_over);
    });
    let stream = Stream { received, ending: ending.clone() };
    let sender = Sender::ending_with(sent, ending);
    let outbound = Arc::new(Observed { writer, sent: sender.sent() });
    let circuit = Circuit::new(sender, Box::new(stream));
    Adapted { circuit, over, paclen, outbound }
}

struct Observed<P: Carries> {
    writer: packet::Writer<P>,
    sent: Arc<AtomicU64>,
}

#[async_trait::async_trait]
impl<P: Carries> Outbound for Observed<P> {
    async fn outgoing(&self) -> Result<Outgoing, Error> {
        let sent = self.sent.load(Ordering::Relaxed);
        let status = self.writer.status().await.map_err(|why| {
            log::debug!("asking how much of a circuit's output has gone: {why}");
            Error::Disconnected
        })?;
        let packet::calls::Figures { bytes_sent, unsent, unacknowledged, resets, .. } =
            status.figures;
        Ok(Outgoing { sent, accepted: bytes_sent, unsent, unacknowledged, resets })
    }
}

async fn paclen<P: Carries>(writer: &packet::Writer<P>) -> u32 {
    let set = writer.get(P::PACLEN).await.ok().and_then(Result::ok);
    set.and_then(|setting| P::paclen(&setting)).unwrap_or_else(|| writer.largest_packet())
}

async fn write<P: Carries>(
    writer: packet::Writer<P>,
    known: oneshot::Sender<u32>,
    mut to_send: mpsc::Receiver<Sent>,
    ending: Ending,
) {
    let paclen = paclen(&writer).await;
    let _ = known.send(paclen.min(writer.largest_packet()));
    while let Some(sent) = ending.next(&mut to_send).await {
        match sent {
            Sent::Data(data) => {
                if writer.write(data, paclen).await.is_err() {
                    return;
                }
            }
            Sent::Terminal(_) => {}
            Sent::Flush(written) => {
                let _ = written.send(());
            }
        }
    }
    writer.disconnect(None).await;
}

async fn read<P: Carries>(
    mut circuit: packet::Circuit<P>,
    deliver: mpsc::Sender<Received>,
    ending: Ending,
) {
    loop {
        match calls::received(circuit.recv().await) {
            Some(Received::Closed(close)) => {
                ending.end(close);
                return;
            }
            Some(received) => {
                let _ = deliver.send(received).await;
            }
            None => {}
        }
    }
}

struct Stream {
    received: mpsc::Receiver<Received>,
    ending: Ending,
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.ending.disconnect();
    }
}

#[async_trait::async_trait]
impl Reader for Stream {
    async fn recv(&mut self) -> Result<Received, Error> {
        let received = self.ending.next(&mut self.received).await;
        Ok(received.unwrap_or_else(|| Received::Closed(self.ending.closed_as())))
    }

    async fn closed(&mut self) {
        while self.received.recv().await.is_some() {}
    }
}

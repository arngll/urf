// SPDX-License-Identifier: ISC

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use super::calls::{self, Carries};
use crate::circuit::{
    self, Circuit, Close, Error, Outbound, Outgoing, Reader, Received, Sender, Sent,
};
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
    let closed = CancellationToken::new();
    let writer = circuit.writer();
    tokio::spawn(write(writer.clone(), known, to_send, closed.clone()));
    let over = CancellationToken::new();
    let reading = read(circuit, deliver, closed.clone());
    let ending = over.clone().drop_guard();
    tokio::spawn(async move {
        reading.await;
        drop(ending);
    });
    let stream = Stream { received, closed: closed.clone(), ended: None };
    let sender = Sender::new(sent, closed);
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
        let packet::calls::Figures { bytes_sent, unsent, unacknowledged, .. } = status.figures;
        Ok(Outgoing { sent, accepted: bytes_sent, unsent, unacknowledged })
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
    closed: CancellationToken,
) {
    let paclen = paclen(&writer).await;
    let _ = known.send(paclen.min(writer.largest_packet()));
    while let Some(sent) = circuit::next_sent(&mut to_send, &closed).await {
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
    closed: CancellationToken,
) {
    loop {
        let Some(received) = calls::received(circuit.recv().await) else {
            continue;
        };
        let over = matches!(received, Received::Closed(_));
        if deliver.send(received).await.is_err() {
            closed.cancel();
        }
        if over {
            return;
        }
    }
}

struct Stream {
    received: mpsc::Receiver<Received>,
    closed: CancellationToken,
    ended: Option<Close>,
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.closed.cancel();
    }
}

#[async_trait::async_trait]
impl Reader for Stream {
    async fn recv(&mut self) -> Result<Received, Error> {
        if let Some(close) = &self.ended {
            return Ok(Received::Closed(close.clone()));
        }
        let received = tokio::select! {
            biased;
            received = self.received.recv() => received,
            () = self.closed.cancelled() => None,
        };
        if let Some(Received::Closed(close)) = &received {
            self.ended = Some(close.clone());
        }
        received.ok_or(Error::Disconnected)
    }

    async fn closed(&mut self) {
        while self.received.recv().await.is_some() {}
    }
}

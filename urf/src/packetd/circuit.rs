// SPDX-License-Identifier: ISC

use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use super::calls::{self, Carries};
use crate::circuit::{self, Circuit, Error, Reader, Sender};
use crate::packet;
use crate::types::circuit::{Close, Received, Sent};

const QUEUE: usize = 4;

pub(super) struct Adapted {
    pub(super) circuit: Circuit,
    pub(super) over: CancellationToken,
    pub(super) paclen: oneshot::Receiver<u32>,
}

pub(super) fn adapt<P: Carries>(circuit: packet::Circuit<P>) -> Adapted {
    let (sent, to_send) = mpsc::channel(QUEUE);
    let (deliver, received) = mpsc::channel(QUEUE);
    let (known, paclen) = oneshot::channel();
    let closed = CancellationToken::new();
    tokio::spawn(write(circuit.writer(), known, to_send, closed.clone()));
    let over = CancellationToken::new();
    let reading = read(circuit, deliver, closed.clone());
    let ending = over.clone().drop_guard();
    tokio::spawn(async move {
        reading.await;
        drop(ending);
    });
    let stream = Stream { received, closed: closed.clone(), ended: None };
    let circuit = Circuit::new(Sender::new(sent, closed), Box::new(stream));
    Adapted { circuit, over, paclen }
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
        if let Sent::Data(data) = sent
            && writer.write(data, paclen).await.is_err()
        {
            return;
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

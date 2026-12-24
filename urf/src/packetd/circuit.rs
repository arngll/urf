// SPDX-License-Identifier: ISC

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::calls::{self, Carries};
use crate::circuit::{self, Circuit, Error, Reader, Sender};
use crate::packet;
use crate::types::circuit::{Close, Received, Sent};

const QUEUE: usize = 4;

pub(super) fn adapt<P: Carries>(circuit: packet::Circuit<P>) -> (Circuit, CancellationToken) {
    let (sent, to_send) = mpsc::channel(QUEUE);
    let (deliver, received) = mpsc::channel(QUEUE);
    let closed = CancellationToken::new();
    tokio::spawn(write(circuit.writer(), to_send, closed.clone()));
    let over = CancellationToken::new();
    let reading = read(circuit, deliver, closed.clone());
    let ending = over.clone().drop_guard();
    tokio::spawn(async move {
        reading.await;
        drop(ending);
    });
    let stream = Stream { received, closed: closed.clone(), ended: None };
    (Circuit::new(Sender::new(sent, closed), Box::new(stream)), over)
}

async fn paclen<P: Carries>(writer: &packet::Writer<P>) -> u32 {
    let set = writer.get(P::PACLEN).await.ok().and_then(Result::ok);
    set.and_then(|setting| P::paclen(&setting)).unwrap_or_else(|| writer.largest_packet())
}

async fn write<P: Carries>(
    writer: packet::Writer<P>,
    mut to_send: mpsc::Receiver<Sent>,
    closed: CancellationToken,
) {
    let paclen = paclen(&writer).await;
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
}

// SPDX-License-Identifier: ISC

use bytes::Bytes;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::calls::{self, Carries};
use crate::circuit::{self, Circuit, Error, Reader, Sender};
use crate::packet_v1 as packet;
use crate::types::circuit::{Close, Received, Sent};

const QUEUE: usize = 4;

pub(super) fn adapt<P: Carries>(circuit: packet::Circuit<P>) -> Circuit {
    let (sent, to_send) = mpsc::channel(QUEUE);
    let (deliver, received) = mpsc::channel(QUEUE);
    let closed = CancellationToken::new();
    tokio::spawn(write(circuit.writer(), to_send, closed.clone()));
    tokio::spawn(read(circuit, deliver, closed.clone()));
    let stream = Stream { received, closed: closed.clone(), ended: None };
    Circuit::new(Sender::new(sent, closed), Box::new(stream))
}

async fn piece<P: Carries>(writer: &packet::Writer<P>) -> usize {
    let largest = writer.largest_packet();
    let paclen = match writer.get(P::PACLEN).await {
        Ok(Ok(setting)) => P::paclen(&setting).map_or(largest, |paclen| paclen.min(largest)),
        Ok(Err(_)) | Err(_) => largest,
    };
    usize::try_from(paclen).unwrap_or(usize::MAX).max(1)
}

async fn write<P: Carries>(
    writer: packet::Writer<P>,
    mut to_send: mpsc::Receiver<Sent>,
    closed: CancellationToken,
) {
    let piece = piece(&writer).await;
    while let Some(sent) = circuit::next_sent(&mut to_send, &closed).await {
        if put(&writer, sent, piece).await.is_err() {
            return;
        }
    }
    writer.disconnect(None).await;
}

async fn put<P: Carries>(
    writer: &packet::Writer<P>,
    sent: Sent,
    piece: usize,
) -> Result<(), packet::Unsent> {
    let Sent::Data(mut data) = sent else {
        return Ok(());
    };
    while !data.is_empty() {
        let packet: Bytes = data.split_to(piece.min(data.len()));
        writer.send(packet).await?;
    }
    Ok(())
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

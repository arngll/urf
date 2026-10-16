// SPDX-License-Identifier: ISC

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::circuit::{self, Circuit, Close, Error, Reader, Reason, Received, Sender, Sent};
use crate::packet;

const QUEUE: usize = 4;

pub(super) fn adapt(placed: packet::Circuit) -> Circuit {
    let (tx, rx) = mpsc::channel(QUEUE);
    let closed = CancellationToken::new();
    tokio::spawn(write(placed.writer(), rx, closed.clone()));
    let (events, read) = mpsc::channel(1);
    tokio::spawn(read_from(placed, events));
    Circuit::new(Sender::new(tx, closed.clone()), Box::new(Stream { read, closed }))
}

async fn write(writer: packet::Writer, mut rx: mpsc::Receiver<Sent>, closed: CancellationToken) {
    loop {
        let next = tokio::select! {
            biased;
            sent = rx.recv() => sent,
            () = closed.cancelled() => None,
        };
        match next {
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

async fn read_from(mut placed: packet::Circuit, events: mpsc::Sender<Received>) {
    loop {
        let event = placed.recv().await;
        let last = matches!(event, packet::Event::Closed(_));
        if events.send(received(event)).await.is_err() || last {
            return;
        }
    }
}

fn received(event: packet::Event) -> Received {
    match event {
        packet::Event::Data(data) => Received::Data(data),
        packet::Event::Reset => Received::Reset(circuit::Reset {
            reason: circuit::ResetReason::Remote,
            detail: String::new(),
        }),
        packet::Event::Loss(bytes) => Received::Lost(circuit::Loss {
            reason: circuit::LossReason::Detached,
            detail: bytes.map(|n| format!("{n} bytes")).unwrap_or_default(),
        }),
        packet::Event::Closed(why) => Received::Closed(close(why)),
    }
}

fn close(why: packet::Closed) -> Close {
    let reason = match why {
        packet::Closed::Disconnected
        | packet::Closed::Shutdown
        | packet::Closed::Cleared { .. }
        | packet::Closed::Local(packet::Local::Aborted | packet::Local::Idle) => Reason::Normal,
        packet::Closed::TimedOut => Reason::Timeout,
        packet::Closed::Reset
        | packet::Closed::FrameReject
        | packet::Closed::Local(packet::Local::PortDown) => Reason::LinkFailure,
        packet::Closed::Local(packet::Local::Stopping) => Reason::EngineShutdown,
        packet::Closed::Local(_) | packet::Closed::Unknown => Reason::EngineFailure,
    };
    let detail = match reason {
        Reason::Normal | Reason::Timeout => String::new(),
        _ => why.to_string(),
    };
    Close { reason, detail }
}

struct Stream {
    read: mpsc::Receiver<Received>,
    closed: CancellationToken,
}

#[async_trait::async_trait]
impl Reader for Stream {
    async fn recv(&mut self) -> Result<Received, Error> {
        tokio::select! {
            () = self.closed.cancelled(), if self.read.is_empty() => Err(Error::Disconnected),
            next = self.read.recv() => Ok(next.unwrap_or(Received::Closed(Close {
                reason: Reason::EngineFailure,
                detail: "the circuit's reader ended".to_owned(),
            }))),
        }
    }
}

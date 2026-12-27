// SPDX-License-Identifier: ISC

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tokio::sync::{mpsc, oneshot, watch};
use tokio_util::sync::CancellationToken;

use super::calls::{self, Carries};
use crate::circuit::{
    Circuit, Close, Ending, Error, Outbound, Outgoing, Reader, Received, Sender, Sent,
};
use crate::packet;
use crate::session;

const QUEUE: usize = 4;
const ASKED_EVERY: Duration = Duration::from_secs(30);

pub(super) struct Adapted {
    pub(super) circuit: Circuit,
    pub(super) over: CancellationToken,
    pub(super) paclen: oneshot::Receiver<u32>,
    pub(super) link: watch::Receiver<session::Link>,
}

pub(super) fn adapt<P: Carries>(circuit: packet::Circuit<P>) -> Adapted {
    let (sent, to_send) = mpsc::channel(QUEUE);
    let (deliver, received) = mpsc::channel(QUEUE);
    let (leave, left) = oneshot::channel();
    let (known, paclen) = oneshot::channel();
    let ending = Ending::default();
    let writer = circuit.writer();
    tokio::spawn(write(writer.clone(), known, to_send, ending.clone()));
    let over = CancellationToken::new();
    let (moved, link) = watch::channel(P::info(circuit.established()).link);
    let reading = read(Attached { circuit, link: moved }, deliver, leave, ending.clone());
    tokio::spawn(over.clone().run_until_cancelled_owned(abort(writer.clone(), ending.clone())));
    let is_over = over.clone().drop_guard();
    tokio::spawn(async move {
        reading.await;
        drop(is_over);
    });
    let stream = Stream { received, left, unread: VecDeque::new(), ending: ending.clone() };
    let sender = Sender::ending_with(sent, ending);
    let outbound = Arc::new(Observed { writer, sent: sender.sent() });
    let circuit = Circuit::new(sender, Box::new(stream)).observed_by(outbound);
    Adapted { circuit, over, paclen, link }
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
            Sent::Reset => {
                if writer.reset(None).await.is_err() {
                    return;
                }
            }
        }
    }
    writer.leave(None).await;
}

async fn abort<P: Carries>(writer: packet::Writer<P>, ending: Ending) {
    ending.aborted().await;
    writer.abort(None).await;
}

struct Attached<P: Carries> {
    circuit: packet::Circuit<P>,
    link: watch::Sender<session::Link>,
}

impl<P: Carries> Attached<P> {
    async fn recv(&mut self) -> Received {
        loop {
            match self.circuit.recv().await {
                packet::Received::Through(through) => {
                    self.link.send_replace(P::link(through));
                }
                received => {
                    if let Some(received) = calls::received(received) {
                        return received;
                    }
                }
            }
        }
    }
}

async fn read<P: Carries>(
    mut attached: Attached<P>,
    deliver: mpsc::Sender<Received>,
    leave: oneshot::Sender<VecDeque<Received>>,
    ending: Ending,
) {
    let close = loop {
        let received = match attached.recv().await {
            Received::Closed(close) => break close,
            received => received,
        };
        let room = tokio::select! {
            biased;
            room = deliver.reserve() => room,
            () = until_ended(&attached.circuit) => {
                let (unread, close) = rest(&mut attached, received).await;
                let _ = leave.send(unread);
                break close;
            }
        };
        if let Ok(room) = room {
            room.send(received);
        }
    };
    ending.end(close);
}

async fn until_ended<P: Carries>(circuit: &packet::Circuit<P>) {
    loop {
        tokio::time::sleep(ASKED_EVERY).await;
        match circuit.status().await {
            Ok(status) if status.ended.is_some() => return,
            Ok(_) => {}
            Err(packet::Error::Gone(_)) => return,
            Err(why) => log::debug!("asking whether a circuit has ended: {why}"),
        }
    }
}

async fn rest<P: Carries>(
    attached: &mut Attached<P>,
    first: Received,
) -> (VecDeque<Received>, Close) {
    let mut unread = VecDeque::from([first]);
    loop {
        match attached.recv().await {
            Received::Closed(close) => return (unread, close),
            received => unread.push_back(received),
        }
    }
}

struct Stream {
    received: mpsc::Receiver<Received>,
    left: oneshot::Receiver<VecDeque<Received>>,
    unread: VecDeque<Received>,
    ending: Ending,
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.ending.disconnect();
    }
}

#[async_trait::async_trait]
impl Reader for Stream {
    async fn recv(&mut self) -> Received {
        if let Some(received) = self.ending.next(&mut self.received).await {
            return received;
        }
        if let Ok(left) = self.left.try_recv() {
            self.unread = left;
        }
        let closed = || Received::Closed(self.ending.closed_as());
        self.unread.pop_front().unwrap_or_else(closed)
    }

    async fn closed(&mut self) {
        while self.received.recv().await.is_some() {}
    }
}

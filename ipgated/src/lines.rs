// SPDX-License-Identifier: ISC

use bytes::Bytes;
use tokio::sync::mpsc;
use urf::packet::{Calls, Circuit, Received};

const ORDERS: usize = 8;

pub(crate) enum Told<K> {
    Connected(K, Line),
    Answered(K, Line),
    Failed(K),
    Packet(K, Bytes),
    Unreadable(K),
    Lost(K),
    Closed(K, u64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unwritten {
    TooLong,
    Full,
}

pub(crate) struct Line {
    number: u64,
    orders: mpsc::Sender<Bytes>,
    largest: usize,
}

impl Line {
    pub(crate) fn start<P, K>(
        with: K,
        circuit: Circuit<P>,
        told: mpsc::UnboundedSender<Told<K>>,
    ) -> Self
    where
        P: Calls,
        K: Copy + Send + 'static,
    {
        let (orders, ordered) = mpsc::channel(ORDERS);
        let largest = usize::try_from(circuit.writer().largest_packet()).unwrap_or(usize::MAX);
        let number = circuit.number();
        tokio::spawn(carry(with, circuit, ordered, told));
        Self { number, orders, largest }
    }

    pub(crate) fn number(&self) -> u64 {
        self.number
    }

    pub(crate) fn write(&self, packet: Bytes) -> Result<(), Unwritten> {
        if packet.len() > self.largest {
            return Err(Unwritten::TooLong);
        }
        self.orders.try_send(packet).map_err(|_| Unwritten::Full)
    }
}

async fn carry<P: Calls, K: Copy>(
    with: K,
    mut circuit: Circuit<P>,
    mut ordered: mpsc::Receiver<Bytes>,
    told: mpsc::UnboundedSender<Told<K>>,
) {
    let writer = circuit.writer();
    let number = circuit.number();
    let mut ordering = true;
    loop {
        tokio::select! {
            packet = ordered.recv(), if ordering => {
                if let Some(packet) = packet {
                    if writer.send(packet).await.is_err() {
                        let _ = told.send(Told::Lost(with));
                    }
                } else {
                    ordering = false;
                    writer.disconnect(None).await;
                }
            }
            received = circuit.recv() => {
                let heard = match received {
                    Received::Packet(packet) => Told::Packet(with, packet),
                    Received::Qualified(_) => Told::Unreadable(with),
                    Received::Reset(_) | Received::Lost(_) | Received::Dropped(_) => Told::Lost(with),
                    Received::Closed(_) => return drop(told.send(Told::Closed(with, number))),
                };
                let _ = told.send(heard);
            }
        }
    }
}

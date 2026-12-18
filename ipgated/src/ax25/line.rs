// SPDX-License-Identifier: ISC

use bytes::Bytes;
use tokio::sync::mpsc;
use urf::packet::{Circuit, Received};
use urf::types::station;
use urf::wire::calls::Ax25;

use super::Dropped;

const ORDERS: usize = 8;

pub(super) enum Told {
    #[cfg_attr(not(test), expect(dead_code))]
    Connected(station::Id, Line),
    Answered(station::Id, Line),
    #[cfg_attr(not(test), expect(dead_code))]
    Failed(station::Id),
    Packet(station::Id, Bytes),
    Lost(station::Id),
    Closed(station::Id),
}

pub(super) struct Line {
    orders: mpsc::Sender<Bytes>,
    largest: usize,
}

impl Line {
    pub(super) fn start(
        with: station::Id,
        circuit: Circuit<Ax25>,
        told: mpsc::UnboundedSender<Told>,
    ) -> Self {
        let (orders, ordered) = mpsc::channel(ORDERS);
        let largest = usize::try_from(circuit.writer().largest_packet()).unwrap_or(usize::MAX);
        tokio::spawn(carry(with, circuit, ordered, told));
        Self { orders, largest }
    }

    pub(super) fn write(&self, packet: Bytes) -> Result<(), Dropped> {
        if packet.len() > self.largest {
            return Err(Dropped::TooLong);
        }
        self.orders.try_send(packet).map_err(|_| Dropped::Unsent)
    }
}

async fn carry(
    with: station::Id,
    mut circuit: Circuit<Ax25>,
    mut ordered: mpsc::Receiver<Bytes>,
    told: mpsc::UnboundedSender<Told>,
) {
    let writer = circuit.writer();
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
                    Received::Qualified(never) => match never {},
                    Received::Reset(_) | Received::Lost(_) | Received::Dropped(_) => Told::Lost(with),
                    Received::Closed(_) => return drop(told.send(Told::Closed(with))),
                };
                let _ = told.send(heard);
            }
        }
    }
}

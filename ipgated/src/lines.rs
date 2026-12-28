// SPDX-License-Identifier: ISC

use std::collections::{BTreeMap, BTreeSet};

use bytes::Bytes;
use tokio::sync::mpsc;
use urf::packet::calls::Never;
use urf::packet::{Calls, Circuit, Received, Writer};

const ORDERS: usize = 8;

pub(crate) enum Told<K> {
    Connected(K, Line),
    Answered(K, Line),
    Failed(K),
    Packet { from: K, circuit: u64, packet: Bytes },
    Unreadable(K),
    Lost(u64),
    Closed(K, u64),
}

pub(crate) trait Drops {
    fn packets(self) -> u64;
}

impl Drops for u64 {
    fn packets(self) -> u64 {
        self
    }
}

impl Drops for Never {
    fn packets(self) -> u64 {
        match self {}
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unwritten {
    NoCircuit,
    TooLong { largest: usize },
    Full,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Event<K> {
    Connected(K),
    Answered { from: K, circuit: u64 },
    Spare(u64),
    Failed(K),
    Packet { from: K, circuit: u64, packet: Bytes },
    Unreadable,
    Lost(u64),
    Closed(K),
}

pub(crate) struct Lines<K> {
    sending: BTreeMap<K, Line>,
    readers: BTreeMap<u64, Line>,
    closing: BTreeSet<u64>,
    told: mpsc::UnboundedSender<Told<K>>,
    telling: mpsc::UnboundedReceiver<Told<K>>,
}

impl<K: Ord + Copy> Lines<K> {
    pub(crate) fn new() -> Self {
        let (told, telling) = mpsc::unbounded_channel();
        Self {
            sending: BTreeMap::new(),
            readers: BTreeMap::new(),
            closing: BTreeSet::new(),
            told,
            telling,
        }
    }

    pub(crate) fn teller(&self) -> mpsc::UnboundedSender<Told<K>> {
        self.told.clone()
    }

    pub(crate) fn write(&self, to: K, packet: Bytes) -> Result<(), Unwritten> {
        self.sending.get(&to).ok_or(Unwritten::NoCircuit)?.write(packet)
    }

    pub(crate) fn adopt(&mut self, from: K, circuit: u64) {
        if let Some(line) = self.readers.remove(&circuit) {
            self.sending.insert(from, line);
        }
    }

    pub(crate) fn disconnect(&mut self, to: K) {
        if let Some(line) = self.sending.remove(&to) {
            self.closing.insert(line.number());
        }
    }

    pub(crate) fn stop_reading(&mut self, circuit: u64) {
        self.readers.remove(&circuit);
    }

    pub(crate) fn lose(&mut self) {
        self.sending.clear();
        self.readers.clear();
        self.closing.clear();
    }

    pub(crate) async fn next(&mut self) -> Option<Event<K>> {
        loop {
            let told = self.telling.recv().await?;
            if let Some(event) = self.told(told) {
                return Some(event);
            }
        }
    }

    fn told(&mut self, told: Told<K>) -> Option<Event<K>> {
        Some(match told {
            Told::Connected(to, line) => self.connected(to, line),
            Told::Answered(from, line) => {
                let circuit = line.number();
                self.readers.insert(circuit, line);
                Event::Answered { from, circuit }
            }
            Told::Failed(to) => Event::Failed(to),
            Told::Packet { from, circuit, packet } => Event::Packet { from, circuit, packet },
            Told::Unreadable(_) => Event::Unreadable,
            Told::Lost(packets) => Event::Lost(packets),
            Told::Closed(from, circuit) => return self.closed(from, circuit),
        })
    }

    fn connected(&mut self, to: K, line: Line) -> Event<K> {
        if self.sending.contains_key(&to) {
            let circuit = line.number();
            self.readers.insert(circuit, line);
            return Event::Spare(circuit);
        }
        self.sending.insert(to, line);
        Event::Connected(to)
    }

    fn closed(&mut self, from: K, circuit: u64) -> Option<Event<K>> {
        if self.sending.get(&from).is_some_and(|line| line.number() == circuit) {
            self.sending.remove(&from);
            return Some(Event::Closed(from));
        }
        if self.closing.remove(&circuit) {
            return Some(Event::Closed(from));
        }
        self.readers.remove(&circuit);
        None
    }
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
        opened: fn(K, Self) -> Told<K>,
    ) where
        P: Calls<Drops: Drops>,
        K: Copy + Send + 'static,
    {
        let (orders, ordered) = mpsc::channel(ORDERS);
        let largest = usize::try_from(circuit.writer().largest_packet()).unwrap_or(usize::MAX);
        let number = circuit.number();
        let _ = told.send(opened(with, Self { number, orders, largest }));
        tokio::spawn(carry(with, circuit, ordered, told));
    }

    pub(crate) fn number(&self) -> u64 {
        self.number
    }

    pub(crate) fn write(&self, packet: Bytes) -> Result<(), Unwritten> {
        if packet.len() > self.largest {
            return Err(Unwritten::TooLong { largest: self.largest });
        }
        self.orders.try_send(packet).map_err(|_| Unwritten::Full)
    }
}

async fn carry<P: Calls<Drops: Drops>, K: Copy>(
    with: K,
    mut circuit: Circuit<P>,
    ordered: mpsc::Receiver<Bytes>,
    told: mpsc::UnboundedSender<Told<K>>,
) {
    let number = circuit.number();
    let writing = write(circuit.writer(), ordered, told.clone());
    tokio::pin!(writing);
    let mut written = false;
    loop {
        tokio::select! {
            () = &mut writing, if !written => written = true,
            received = circuit.recv() => {
                let heard = match received {
                    Received::Packet(packet) => {
                        Told::Packet { from: with, circuit: number, packet }
                    }
                    Received::Under(_) | Received::Qualified(_) | Received::Interrupt(_) => {
                        Told::Unreadable(with)
                    }
                    Received::Reset(_) | Received::Lost(_) => Told::Lost(1),
                    Received::Dropped(drops) => Told::Lost(drops.packets()),
                    Received::Through(_) => continue,
                    Received::Closed(_) => break,
                };
                let _ = told.send(heard);
            }
        }
    }
    let _ = told.send(Told::Closed(with, number));
    if !written {
        writing.await;
    }
}

async fn write<P: Calls, K>(
    writer: Writer<P>,
    mut ordered: mpsc::Receiver<Bytes>,
    told: mpsc::UnboundedSender<Told<K>>,
) {
    while let Some(packet) = ordered.recv().await {
        if writer.send(packet).await.is_err() {
            let _ = told.send(Told::Lost(1));
        }
    }
    writer.disconnect(None).await;
}

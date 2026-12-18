// SPDX-License-Identifier: ISC

use bytes::Bytes;
use urf::packet::{Arrival, Endpoint, Handle};
use urf::types::arp;
use urf::types::{port, station};
use urf::wire::ax25::{self, ClientPid, Listed, Pids};
use urf::wire::calls::{Ax25, Bind};

use crate::config::{self, Mode, Path};

const IPV4: u8 = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Heard {
    Packet(Bytes),
    Arp(arp::Packet),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Counts {
    pub(crate) not_ipv4: u64,
    pub(crate) by_circuit: u64,
    pub(crate) unreadable: u64,
    pub(crate) unsent: u64,
}

pub(crate) struct Side {
    handle: Handle,
    port: port::Name,
    config: config::Ax25,
    here: Endpoint<Ax25>,
    qst: Endpoint<Ax25>,
    counts: Counts,
}

fn named(call: station::Id, port: &port::Name, peers: Vec<station::Id>) -> Bind<Ax25> {
    let pids = Pids::new([ClientPid::IP, ClientPid::ARP]).expect("two PIDs");
    let name = ax25::Name {
        lists: Some(Listed { pids, peers }),
        ..ax25::Name::new(call.into(), vec![port.clone()])
    };
    Bind { name, backlog: None, answer_time: None }
}

fn is_ipv4(packet: &[u8]) -> bool {
    packet.first().is_some_and(|first| first >> 4 == IPV4)
}

impl Side {
    pub(crate) async fn bind(
        handle: Handle,
        port: port::Name,
        config: config::Ax25,
    ) -> Result<Self, urf::packet::Error> {
        let peers = config.neighbors.keys().copied().collect();
        let here = handle.bind::<Ax25>(named(config.id, &port, peers)).await?;
        let qst = handle.bind::<Ax25>(named(qst(), &port, Vec::new())).await?;
        Ok(Self { handle, port, config, here, qst, counts: Counts::default() })
    }

    pub(crate) async fn send(&mut self, to: station::Id, packet: Bytes) {
        if !is_ipv4(&packet) {
            self.counts.not_ipv4 += 1;
            return;
        }
        if self.config.mode_to(to) == Mode::Vc {
            self.counts.by_circuit += 1;
            return;
        }
        self.ui(to, ClientPid::IP, packet).await;
    }

    pub(crate) async fn broadcast(&mut self, packet: Bytes) {
        if !is_ipv4(&packet) {
            self.counts.not_ipv4 += 1;
            return;
        }
        self.ui(qst(), ClientPid::IP, packet).await;
    }

    pub(crate) async fn ask(&mut self, request: arp::Packet) {
        self.ui(qst(), ClientPid::ARP, Bytes::from(urf::codec::arp::encode(&request))).await;
    }

    pub(crate) async fn answer(&mut self, to: station::Id, reply: arp::Packet) {
        self.ui(to, ClientPid::ARP, Bytes::from(urf::codec::arp::encode(&reply))).await;
    }

    async fn ui(&mut self, to: station::Id, pid: ClientPid, info: Bytes) {
        let via =
            self.config.neighbors.get(&to).map_or(Path::DIRECT, |neighbor| neighbor.via.clone());
        let send = ax25::Send {
            port: self.port.clone(),
            source: self.config.id,
            destination: to,
            via,
            pid,
            info,
            mode: None,
        };
        if self.handle.send(send).await.is_err() {
            self.counts.unsent += 1;
        }
    }

    pub(crate) async fn next(&mut self) -> Option<Heard> {
        loop {
            let arrival = tokio::select! {
                arrival = self.here.next() => arrival?,
                arrival = self.qst.next() => arrival?,
            };
            let Arrival::Packet(received) = arrival else { continue };
            match read(received) {
                Some(heard) => return Some(heard),
                None => self.counts.unreadable += 1,
            }
        }
    }

    pub(crate) fn counts(&self) -> Counts {
        self.counts
    }
}

fn read(received: ax25::Received) -> Option<Heard> {
    match ClientPid::try_from(received.pid).ok()? {
        ClientPid::IP if is_ipv4(&received.info) => Some(Heard::Packet(received.info)),
        ClientPid::ARP => urf::codec::arp::parse(&received.info).ok().map(Heard::Arp),
        _ => None,
    }
}

fn qst() -> station::Id {
    station::Id::try_from("QST").expect("QST is a station")
}

#[cfg(test)]
mod tests;

// SPDX-License-Identifier: ISC

use bytes::Bytes;
use tokio::sync::watch;
use urf::packet::{Arrival, Endpoint, Handle};
use urf::types::arp;
use urf::types::{port, station};
use urf::wire::ax25::{self, ClientPid, Listed, Pids};
use urf::wire::calls::{Ax25, Bind};
use urf::wire::link::Port;

use crate::config::{self, Mode, Path};

const IPV4: u8 = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Heard {
    Packet(Bytes),
    Arp(arp::Packet),
    Unreadable,
    PortChanged(Port),
    Bound(bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Dropped {
    NotIpv4,
    ByCircuit,
    Unsent,
}

pub(crate) struct Side {
    handle: Handle,
    port: port::Name,
    config: config::Ax25,
    here: Endpoint<Ax25>,
    qst: Endpoint<Ax25>,
    here_bound: watch::Receiver<bool>,
    qst_bound: watch::Receiver<bool>,
}

fn named(call: station::Id, port: &port::Name, peers: Vec<station::Id>) -> Bind<Ax25> {
    let pids = Pids::new([ClientPid::IP, ClientPid::ARP]).expect("two PIDs");
    let name = ax25::Name {
        lists: Some(Listed { pids, peers }),
        ..ax25::Name::new(call.into(), vec![port.clone()])
    };
    Bind { name, backlog: None, answer_time: None }
}

fn ipv4(packet: &[u8]) -> Result<(), Dropped> {
    let first = packet.first().ok_or(Dropped::NotIpv4)?;
    if first >> 4 == IPV4 { Ok(()) } else { Err(Dropped::NotIpv4) }
}

impl Side {
    pub(crate) async fn bind(
        handle: Handle,
        port: port::Name,
        config: config::Ax25,
    ) -> Result<Self, urf::packet::Error> {
        let peers = config.neighbors.keys().copied().collect();
        let here = handle.bind::<Ax25>(named(config.id, &port, peers)).await?;
        let qst = handle.bind::<Ax25>(named(station::Id::QST, &port, Vec::new())).await?;
        let (here_bound, qst_bound) = (here.bound(), qst.bound());
        Ok(Self { handle, port, config, here, qst, here_bound, qst_bound })
    }

    pub(crate) async fn send(&self, to: station::Id, packet: Bytes) -> Result<(), Dropped> {
        ipv4(&packet)?;
        if self.config.mode_to(to) == Mode::Vc {
            return Err(Dropped::ByCircuit);
        }
        self.ui(to, ClientPid::IP, packet).await
    }

    pub(crate) async fn broadcast(&self, packet: Bytes) -> Result<(), Dropped> {
        ipv4(&packet)?;
        self.ui(station::Id::QST, ClientPid::IP, packet).await
    }

    pub(crate) async fn ask(&self, request: arp::Packet) -> Result<(), Dropped> {
        self.ui(station::Id::QST, ClientPid::ARP, Bytes::from(urf::codec::arp::encode(&request)))
            .await
    }

    pub(crate) async fn answer(&self, to: station::Id, reply: arp::Packet) -> Result<(), Dropped> {
        self.ui(to, ClientPid::ARP, Bytes::from(urf::codec::arp::encode(&reply))).await
    }

    async fn ui(&self, to: station::Id, pid: ClientPid, info: Bytes) -> Result<(), Dropped> {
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
        self.handle.send(send).await.map_err(|_| Dropped::Unsent)
    }

    pub(crate) async fn port(&self) -> Option<Port> {
        let ports = self.handle.ports().await.ok()?;
        ports.into_iter().find(|port| port.name == self.port)
    }

    fn bound(&self) -> Heard {
        Heard::Bound(*self.here_bound.borrow() && *self.qst_bound.borrow())
    }

    pub(crate) async fn next(&mut self) -> Option<Heard> {
        loop {
            let arrival = tokio::select! {
                arrival = self.here.next() => arrival?,
                arrival = self.qst.next() => arrival?,
                changed = self.here_bound.changed() => {
                    changed.ok()?;
                    return Some(self.bound());
                }
                changed = self.qst_bound.changed() => {
                    changed.ok()?;
                    return Some(self.bound());
                }
            };
            match arrival {
                Arrival::Packet(received) => return Some(read(received)),
                Arrival::PortChanged(port) => return Some(Heard::PortChanged(port)),
                _ => {}
            }
        }
    }
}

fn read(received: ax25::Received) -> Heard {
    let heard = match ClientPid::try_from(received.pid) {
        Ok(ClientPid::IP) => ipv4(&received.info).ok().map(|()| Heard::Packet(received.info)),
        Ok(ClientPid::ARP) => urf::codec::arp::parse(&received.info).ok().map(Heard::Arp),
        _ => None,
    };
    heard.unwrap_or(Heard::Unreadable)
}

#[cfg_attr(not(test), expect(dead_code))]
pub(crate) mod circuits;

#[cfg(test)]
mod tests;

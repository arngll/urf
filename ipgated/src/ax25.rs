// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;

use bytes::Bytes;
use tokio::sync::{mpsc, watch};
use urf::packet::{Arrival, Endpoint, Handle, Rung};
use urf::types::arp;
use urf::types::{port, station};
use urf::wire::Settings;
use urf::wire::ax25::{self, ClientPid, Listed, Pids};
use urf::wire::calls::{Ax25, Bind};
use urf::wire::link::Port;

use crate::config::{self, Mode, Path};
use line::{Line, Told};

const IPV4: u8 = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Heard {
    Packet(Bytes),
    Arp(arp::Packet),
    Unreadable,
    PortChanged(Port),
    Bound(bool),
    Connected(station::Id),
    Answered(station::Id),
    Failed(station::Id),
    Carried { from: station::Id, packet: Bytes },
    Lost(station::Id),
    Closed(station::Id),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Dropped {
    NotIpv4,
    ByCircuit,
    Unsent,
    #[cfg_attr(not(test), expect(dead_code))]
    TooLong,
}

pub(crate) struct Side {
    handle: Handle,
    port: port::Name,
    config: config::Ax25,
    here: Endpoint<Ax25>,
    qst: Endpoint<Ax25>,
    here_bound: watch::Receiver<bool>,
    qst_bound: watch::Receiver<bool>,
    lines: BTreeMap<station::Id, Line>,
    told: mpsc::UnboundedSender<Told>,
    telling: mpsc::UnboundedReceiver<Told>,
}

fn ip() -> Settings<ax25::Setting> {
    Settings::new(vec![ax25::Setting::Pid(ClientPid::IP)]).expect("one setting")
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
        let (told, telling) = mpsc::unbounded_channel();
        let lines = BTreeMap::new();
        Ok(Self { handle, port, config, here, qst, here_bound, qst_bound, lines, told, telling })
    }

    #[cfg_attr(not(test), expect(dead_code))]
    pub(crate) fn connect(&self, to: station::Id) {
        let dial = ax25::Dial {
            destination: to,
            ssid: None,
            via: self.via(to),
            port: Some(self.port.clone()),
            mode: None,
            options: ip(),
        };
        let (dialing, told) = (self.here.dial(dial), self.told.clone());
        tokio::spawn(async move {
            let connected = match dialing.await {
                Ok(dialing) => dialing.connected().await.ok(),
                Err(_) => None,
            };
            let told_now = match connected {
                Some(circuit) => Told::Connected(to, Line::start(to, circuit, told.clone())),
                None => Told::Failed(to),
            };
            let _ = told.send(told_now);
        });
    }

    #[cfg_attr(not(test), expect(dead_code))]
    pub(crate) fn write(&self, to: station::Id, packet: Bytes) -> Result<(), Dropped> {
        self.lines.get(&to).ok_or(Dropped::Unsent)?.write(packet)
    }

    #[cfg_attr(not(test), expect(dead_code))]
    pub(crate) fn disconnect(&mut self, to: station::Id) {
        self.lines.remove(&to);
    }

    fn via(&self, to: station::Id) -> Path {
        self.config.neighbors.get(&to).map_or(Path::DIRECT, |neighbor| neighbor.via.clone())
    }

    fn ring(&self, mut rung: Rung<Ax25>) {
        let told = self.told.clone();
        tokio::spawn(async move {
            let from = rung.caller().remote;
            if rung.caller().pid != ClientPid::IP {
                return rung.reject(None).await;
            }
            if let Ok(circuit) = rung.answer(ip()).await {
                let _ = told.send(Told::Answered(from, Line::start(from, circuit, told.clone())));
            }
        });
    }

    fn told(&mut self, told: Told) -> Heard {
        match told {
            Told::Connected(to, line) => {
                self.lines.insert(to, line);
                Heard::Connected(to)
            }
            Told::Answered(from, line) => {
                self.lines.insert(from, line);
                Heard::Answered(from)
            }
            Told::Failed(to) => Heard::Failed(to),
            Told::Packet(from, packet) => match ipv4(&packet) {
                Ok(()) => Heard::Carried { from, packet },
                Err(_) => Heard::Unreadable,
            },
            Told::Lost(from) => Heard::Lost(from),
            Told::Closed(from) => {
                self.lines.remove(&from);
                Heard::Closed(from)
            }
        }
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
        let via = self.via(to);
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
                told = self.telling.recv() => return told.map(|told| self.told(told)),
            };
            match arrival {
                Arrival::Packet(received) => return Some(read(received)),
                Arrival::PortChanged(port) => return Some(Heard::PortChanged(port)),
                Arrival::Ring(rung) => self.ring(rung),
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
mod line;

#[cfg(test)]
mod tests;

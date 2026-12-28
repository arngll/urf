// SPDX-License-Identifier: ISC

use bytes::Bytes;
use tokio::sync::watch;
use urf::ax25;
use urf::ax25::wire::{ClientPid, Listed, Pids};
use urf::packet::calls::{Ax25, Bind};
use urf::packet::link::Port;
use urf::packet::wire::Settings;
use urf::packet::{Arrival, Endpoint, Error, Handle, Rung};
use urf::station;
use urf::{arp, port};

use crate::config::{self, Path};
use crate::ip::is_ipv4;
use crate::lines::{Event, Line, Lines, Told, Unwritten};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Heard {
    Packet { from: station::Id, everyone: bool, packet: Bytes },
    Arp(arp::Packet),
    Unreadable,
    PortChanged(Port),
    Bound(bool),
    Connected(station::Id),
    Answered { from: station::Id, circuit: u64 },
    Spare(u64),
    Failed(station::Id),
    Carried { from: station::Id, circuit: u64, packet: Bytes },
    Lost(u64),
    Closed(station::Id),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Dropped {
    NotIpv4,
    Unsent,
    TooLong { largest: usize },
}

pub(crate) struct Side {
    handle: Handle,
    port: port::Name,
    config: config::Ax25,
    here: Endpoint<Ax25>,
    qst: Endpoint<Ax25>,
    here_bound: watch::Receiver<bool>,
    qst_bound: watch::Receiver<bool>,
    lines: Lines<station::Id>,
}

fn ip() -> Settings<ax25::wire::Setting> {
    Settings::new(vec![ax25::wire::Setting::Pid(ClientPid::IP)]).expect("one setting")
}

fn named(call: station::Id, port: &port::Name, peers: Vec<station::Id>) -> Bind<Ax25> {
    let pids = Pids::new([ClientPid::IP, ClientPid::ARP]).expect("two PIDs");
    let role =
        ax25::wire::Role::Station { station: call.into(), lists: Some(Listed { pids, peers }) };
    let name = ax25::wire::Name { role, ports: vec![port.clone()] };
    Bind { name, backlog: None, answer_time: None }
}

impl Side {
    pub(crate) async fn bind(
        handle: Handle,
        port: port::Name,
        config: config::Ax25,
    ) -> Result<Self, Error> {
        let peers = config.neighbors.keys().copied().collect();
        let here = handle.bind::<Ax25>(named(config.id, &port, peers)).await?;
        let qst = handle.bind::<Ax25>(named(station::Id::QST, &port, Vec::new())).await?;
        let (here_bound, qst_bound) = (here.bound(), qst.bound());
        let lines = Lines::new();
        Ok(Self { handle, port, config, here, qst, here_bound, qst_bound, lines })
    }

    pub(crate) fn connect(&self, to: station::Id) {
        let dial = ax25::wire::Dial {
            destination: to,
            ssid: None,
            via: self.via(to),
            port: Some(self.port.clone()),
            mode: None,
            options: ip(),
            behalf: None,
        };
        let (dialing, told) = (self.here.dial(dial), self.lines.teller());
        tokio::spawn(async move {
            let connected = match dialing.await {
                Ok(dialing) => dialing.connected().await.ok(),
                Err(_) => None,
            };
            match connected {
                Some(circuit) => Line::start(to, circuit, told, Told::Connected),
                None => drop(told.send(Told::Failed(to))),
            }
        });
    }

    pub(crate) fn write(&self, to: station::Id, packet: Bytes) -> Result<(), Dropped> {
        self.lines.write(to, packet).map_err(|unwritten| match unwritten {
            Unwritten::TooLong { largest } => Dropped::TooLong { largest },
            Unwritten::NoCircuit | Unwritten::Full => Dropped::Unsent,
        })
    }

    pub(crate) fn adopt(&mut self, from: station::Id, circuit: u64) {
        self.lines.adopt(from, circuit);
    }

    pub(crate) fn disconnect(&mut self, to: station::Id) {
        self.lines.disconnect(to);
    }

    pub(crate) fn stop_reading(&mut self, circuit: u64) {
        self.lines.stop_reading(circuit);
    }

    pub(crate) fn lose_circuits(&mut self) {
        self.lines.lose();
    }

    fn via(&self, to: station::Id) -> Path {
        self.config.neighbors.get(&to).map_or(Path::DIRECT, |neighbor| neighbor.via.clone())
    }

    fn ring(&self, mut rung: Rung<Ax25>) {
        let told = self.lines.teller();
        tokio::spawn(async move {
            let from = rung.caller().remote;
            if rung.caller().pid != ClientPid::IP {
                return rung.reject(None).await;
            }
            match rung.answer(ip()).await {
                Ok(circuit) => Line::start(from, circuit, told, Told::Answered),
                Err(why) => tracing::warn!("answering {from}: {why}"),
            }
        });
    }

    pub(crate) async fn send(&self, to: station::Id, packet: Bytes) -> Result<(), Dropped> {
        if !is_ipv4(&packet) {
            return Err(Dropped::NotIpv4);
        }
        self.ui(to, ClientPid::IP, packet).await
    }

    pub(crate) async fn broadcast(&self, packet: Bytes) -> Result<(), Dropped> {
        if !is_ipv4(&packet) {
            return Err(Dropped::NotIpv4);
        }
        self.ui(station::Id::QST, ClientPid::IP, packet).await
    }

    pub(crate) async fn ask(&self, request: arp::Packet) -> Result<(), Dropped> {
        self.arp(station::Id::QST, request).await
    }

    pub(crate) async fn arp(&self, to: station::Id, packet: arp::Packet) -> Result<(), Dropped> {
        self.ui(to, ClientPid::ARP, Bytes::from(urf::arp::encode(&packet))).await
    }

    async fn ui(&self, to: station::Id, pid: ClientPid, info: Bytes) -> Result<(), Dropped> {
        let via = self.via(to);
        let send = ax25::wire::Send {
            port: self.port.clone(),
            source: self.config.id,
            destination: to,
            via,
            pid,
            info,
            mode: None,
        };
        self.handle.send(send).await.map_err(|why| match why {
            Error::TooLong { largest, .. } => Dropped::TooLong { largest },
            _ => Dropped::Unsent,
        })
    }

    pub(crate) async fn port(&self) -> Option<Port> {
        let ports = self.handle.ports().await.ok()?;
        ports.into_iter().find(|port| port.name == self.port)
    }

    fn bound(&self) -> Heard {
        Heard::Bound(*self.here_bound.borrow() && *self.qst_bound.borrow())
    }

    fn arrived(&self, arrival: Arrival<Ax25>) -> Option<Heard> {
        match arrival {
            Arrival::Packet(received) => Some(read(received)),
            Arrival::Dropped(packets) => Some(Heard::Lost(packets)),
            Arrival::PortChanged(port) => Some(Heard::PortChanged(port)),
            Arrival::Ring(rung) => {
                self.ring(rung);
                None
            }
            Arrival::Unanswered(_)
            | Arrival::Abandoned(..)
            | Arrival::Refused(_)
            | Arrival::Handed(_) => None,
        }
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
                event = self.lines.next() => return event.map(heard),
            };
            if let Some(heard) = self.arrived(arrival) {
                return Some(heard);
            }
        }
    }
}

fn heard(event: Event<station::Id>) -> Heard {
    match event {
        Event::Connected(to) => Heard::Connected(to),
        Event::Answered { from, circuit } => Heard::Answered { from, circuit },
        Event::Spare(circuit) => Heard::Spare(circuit),
        Event::Failed(to) => Heard::Failed(to),
        Event::Packet { from, circuit, packet } if is_ipv4(&packet) => {
            Heard::Carried { from, circuit, packet }
        }
        Event::Packet { .. } | Event::Unreadable => Heard::Unreadable,
        Event::Lost(packets) => Heard::Lost(packets),
        Event::Closed(from) => Heard::Closed(from),
    }
}

fn read(received: ax25::wire::Received) -> Heard {
    let ax25::wire::Received { source, destination, pid, info, .. } = received;
    let everyone = destination == station::Id::QST;
    let heard = match ClientPid::try_from(pid) {
        Ok(ClientPid::IP) if is_ipv4(&info) => {
            Some(Heard::Packet { from: source, everyone, packet: info })
        }
        Ok(ClientPid::ARP) => urf::arp::parse(&info).ok().map(Heard::Arp),
        _ => None,
    };
    heard.unwrap_or(Heard::Unreadable)
}

#[cfg(test)]
mod tests;

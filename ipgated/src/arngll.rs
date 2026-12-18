// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::net::Ipv4Addr;

use bytes::Bytes;
use tokio::sync::{mpsc, watch};
use urf::packet::{Endpoint, Handle};
use urf::types::arngll::{Address, Group, Protocol};
use urf::types::arp;
use urf::types::port;
use urf::wire::arngll::{self, Arngll, Destination, ListenEvent, Protocols};
use urf::wire::link::Port;

use crate::config;

const IPV4: u8 = 4;
const ALL_HOSTS: Group = Group::Ipv4([0, 0, 1]);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Heard {
    Packet(Bytes),
    Arp(arp::Packet<Address>),
    Unreadable,
    Lost,
    PortChanged(Port),
    Bound(bool),
    Unacknowledged { to: Address, via: Ipv4Addr, packet: Bytes },
    Unsent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refused {
    NotIpv4,
}

pub(crate) struct Side {
    handle: Handle,
    port: port::Name,
    address: Address,
    relays: BTreeMap<Address, Address>,
    endpoint: Endpoint<Arngll>,
    bound: watch::Receiver<bool>,
    told: mpsc::UnboundedSender<Heard>,
    telling: mpsc::UnboundedReceiver<Heard>,
}

fn protocol() -> Option<Protocol> {
    Protocol::new(u32::from(IPV4))
}

fn ipv4(packet: &[u8]) -> bool {
    packet.first().is_some_and(|first| first >> 4 == IPV4)
}

fn group(of: Ipv4Addr) -> Group {
    let [_, x, y, z] = of.octets();
    Group::Ipv4([x, y, z])
}

impl Side {
    pub(crate) async fn bind(
        handle: Handle,
        config: config::Arngll,
    ) -> Result<Self, urf::packet::Error> {
        let name = arngll::Name {
            address: config.address,
            port: config.port.clone(),
            groups: vec![ALL_HOSTS],
            protocols: protocol().and_then(|ipv4| Protocols::new([ipv4])),
        };
        let endpoint = handle.bind::<Arngll>(arngll::Bind { name }).await?;
        let bound = endpoint.bound();
        let (told, telling) = mpsc::unbounded_channel();
        Ok(Self {
            handle,
            port: config.port,
            address: config.address,
            relays: config.neighbors,
            endpoint,
            bound,
            told,
            telling,
        })
    }

    pub(crate) fn send(&self, to: Address, via: Ipv4Addr, packet: Bytes) -> Result<(), Refused> {
        if !ipv4(&packet) {
            return Err(Refused::NotIpv4);
        }
        let relay = self.relays.get(&to).copied();
        let send = self.frame(Destination::Station(to), relay, true, packet.clone());
        let (handle, told) = (self.handle.clone(), self.told.clone());
        tokio::spawn(async move {
            let heard = match handle.send_arngll(send).await {
                Ok(sent) if sent.acknowledged => return,
                Ok(_) => Heard::Unacknowledged { to, via, packet },
                Err(_) => Heard::Unsent,
            };
            let _ = told.send(heard);
        });
        Ok(())
    }

    pub(crate) fn broadcast(&self, packet: Bytes) -> Result<(), Refused> {
        if !ipv4(&packet) {
            return Err(Refused::NotIpv4);
        }
        self.unacknowledged(Destination::AllStations, packet);
        Ok(())
    }

    pub(crate) fn multicast(&self, to: Ipv4Addr, packet: Bytes) -> Result<(), Refused> {
        if !ipv4(&packet) {
            return Err(Refused::NotIpv4);
        }
        self.unacknowledged(Destination::Group(group(to)), packet);
        Ok(())
    }

    pub(crate) fn ask(&self, request: arp::Packet<Address>) {
        let arp = Bytes::from(urf::codec::arp::encode_arngll(&request));
        self.unacknowledged(Destination::AllStations, arp);
    }

    pub(crate) fn answer(&self, to: Address, reply: arp::Packet<Address>) {
        let arp = Bytes::from(urf::codec::arp::encode_arngll(&reply));
        self.unacknowledged(Destination::Station(to), arp);
    }

    pub(crate) async fn port(&self) -> Option<Port> {
        let ports = self.handle.ports().await.ok()?;
        ports.into_iter().find(|port| port.name == self.port)
    }

    pub(crate) async fn set_groups(&self, joined: impl IntoIterator<Item = Ipv4Addr>) {
        let mut groups = vec![ALL_HOSTS];
        groups.extend(joined.into_iter().map(group).filter(|joined| *joined != ALL_HOSTS));
        if self.endpoint.set_groups(groups).await.is_err() {
            let _ = self.told.send(Heard::Unsent);
        }
    }

    fn frame(
        &self,
        destination: Destination,
        relay: Option<Address>,
        acknowledge: bool,
        payload: Bytes,
    ) -> arngll::Send {
        arngll::Send {
            port: self.port.clone(),
            source: self.address,
            destination,
            relay,
            acknowledge: Some(acknowledge),
            payload,
            mode: None,
            protocol: protocol(),
        }
    }

    fn unacknowledged(&self, destination: Destination, payload: Bytes) {
        let send = self.frame(destination, None, false, payload);
        let (handle, told) = (self.handle.clone(), self.told.clone());
        tokio::spawn(async move {
            if handle.send_arngll(send).await.is_err() {
                let _ = told.send(Heard::Unsent);
            }
        });
    }

    pub(crate) async fn next(&mut self) -> Option<Heard> {
        tokio::select! {
            arrival = self.endpoint.next() => arrival.map(read),
            changed = self.bound.changed() => {
                changed.ok()?;
                Some(Heard::Bound(*self.bound.borrow()))
            }
            told = self.telling.recv() => told,
        }
    }
}

fn read(arrival: ListenEvent) -> Heard {
    match arrival {
        ListenEvent::Received(received) if ipv4(&received.payload) => {
            Heard::Packet(received.payload)
        }
        ListenEvent::Received(received) => {
            urf::codec::arp::parse_arngll(&received.payload).map_or(Heard::Unreadable, Heard::Arp)
        }
        ListenEvent::Dropped(_) => Heard::Lost,
        ListenEvent::PortChanged(port) => Heard::PortChanged(port),
    }
}

#[cfg(test)]
mod tests;

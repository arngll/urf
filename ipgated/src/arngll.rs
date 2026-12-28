// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::atomic::{AtomicU16, Ordering};

use bytes::Bytes;
use tokio::sync::{mpsc, watch};
use urf::arngll::wire::{Arngll, Destination, ListenEvent, Protocols, Received};
use urf::arngll::{self, Address, Group, Protocol};
use urf::packet::link::Port;
use urf::packet::{Endpoint, Error, Handle};
use urf::{arp, port};

use crate::config;
use crate::ip::ipv6::MINIMUM_MTU;
use crate::ip::nd::{self, Advertisement, Message, Solicitation};
use crate::resolve;

const ALL_NODES: Ipv6Addr = Ipv6Addr::new(0xFF02, 0, 0, 0, 0, 0, 0, 1);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Heard<V> {
    Packet { from: Address, everyone: bool, packet: Bytes },
    Neighbor { heard: resolve::Heard<V, Address>, from: Address, everyone: bool, payload: Bytes },
    Unreadable,
    Lost(u64),
    PortChanged(Port),
    Bound(bool),
    Unacknowledged { to: Address, via: V, packet: Bytes },
    TooLong { to: Address, via: V, packet: Bytes, largest: usize },
    Refused(Refused),
    Unsent,
    Compressed { source: Address, destination: Destination, frame: Bytes },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refused {
    NotCarried,
    TooLong,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Under {
    Plain,
    Lowpan { room: usize },
}

const LOWPAN: u32 = 6;

pub(crate) trait Carried: Copy + Ord + Send + Sync + 'static {
    const PROTOCOLS: &'static [u32];
    const ALWAYS: Group;

    fn is(packet: &[u8]) -> bool;
    fn group(of: Self) -> Group;
    fn ask(local: Address, target: Self, from: Self) -> (Destination, Bytes);
    fn answer(
        local: Address,
        target: Self,
        asker: Option<(Self, Address)>,
    ) -> Option<(Destination, Bytes)>;
    fn read(received: Received) -> Heard<Self>;
    fn classify(source: Address, everyone: bool, payload: Bytes) -> Heard<Self>;
}

pub(crate) fn everyone(destination: Destination) -> bool {
    !matches!(destination, Destination::Station(_))
}

impl Carried for Ipv4Addr {
    const PROTOCOLS: &'static [u32] = &[4];
    const ALWAYS: Group = Group::Ipv4([0, 0, 1]);

    fn is(packet: &[u8]) -> bool {
        crate::ip::is_ipv4(packet)
    }

    fn group(of: Self) -> Group {
        let [_, x, y, z] = of.octets();
        Group::Ipv4([x, y, z])
    }

    fn ask(local: Address, target: Self, from: Self) -> (Destination, Bytes) {
        let request = resolve::request(local, from, target);
        (Destination::AllStations, Bytes::from(crate::arp::encode_arngll(&request)))
    }

    fn answer(
        local: Address,
        target: Self,
        asker: Option<(Self, Address)>,
    ) -> Option<(Destination, Bytes)> {
        let asker = asker?;
        let reply = resolve::reply_to(local, target, asker);
        Some((Destination::Station(asker.1), Bytes::from(crate::arp::encode_arngll(&reply))))
    }

    fn read(received: Received) -> Heard<Self> {
        Self::classify(received.source, everyone(received.destination), received.payload)
    }

    fn classify(from: Address, everyone: bool, payload: Bytes) -> Heard<Self> {
        if Self::is(&payload) {
            return Heard::Packet { from, everyone, packet: payload };
        }
        let Ok(arp) = crate::arp::parse_arngll(&payload) else { return Heard::Unreadable };
        Heard::Neighbor { heard: arp.into(), from, everyone, payload }
    }
}

impl Carried for Ipv6Addr {
    const PROTOCOLS: &'static [u32] = &[5, LOWPAN];
    const ALWAYS: Group = Group::Ipv6([0, 0, 0, 0, 0, 0, 1]);

    fn is(packet: &[u8]) -> bool {
        packet.first().is_some_and(|first| first >> 4 == 6)
    }

    fn group(of: Self) -> Group {
        let [.., a, b, c, d, e, f, g] = of.octets();
        Group::Ipv6([a, b, c, d, e, f, g])
    }

    fn ask(local: Address, target: Self, from: Self) -> (Destination, Bytes) {
        let group = solicited_node(target);
        let asking = Message::Solicitation(Solicitation { target, link: Some(local) });
        (Destination::Group(Self::group(group)), Bytes::from(nd::write(from, group, &asking)))
    }

    fn answer(
        local: Address,
        target: Self,
        asker: Option<(Self, Address)>,
    ) -> Option<(Destination, Bytes)> {
        let told = |solicited| Advertisement {
            target,
            router: false,
            solicited,
            overrides: true,
            link: Some(local),
        };
        let (destination, to, advertisement) = match asker {
            Some((at, station)) => (Destination::Station(station), at, told(true)),
            None => (Destination::Group(Self::ALWAYS), ALL_NODES, told(false)),
        };
        let written = nd::write(target, to, &Message::Advertisement(advertisement));
        Some((destination, Bytes::from(written)))
    }

    fn read(received: Received) -> Heard<Self> {
        let Received { source, destination, payload, .. } = received;
        if received.protocol.map(Protocol::get) == Some(LOWPAN) {
            return Heard::Compressed { source, destination, frame: payload };
        }
        Self::classify(source, everyone(destination), payload)
    }

    fn classify(from: Address, everyone: bool, payload: Bytes) -> Heard<Self> {
        let Ok(packet) = crate::ip::ipv6::parse(&payload) else {
            return Heard::Unreadable;
        };
        match nd::parse(&packet) {
            Ok(Some(message)) => {
                let heard = neighbor(from, packet.src, message);
                Heard::Neighbor { heard, from, everyone, payload: payload.clone() }
            }
            Ok(None) => Heard::Packet { from, everyone, packet: payload.clone() },
            Err(_) => Heard::Unreadable,
        }
    }
}

pub(crate) fn solicited_node(of: Ipv6Addr) -> Ipv6Addr {
    Ipv6Addr::from(nd::SOLICITED_NODE | (u128::from(of) & nd::SOLICITED_NODE_BITS))
}

fn neighbor(
    source: Address,
    from: Ipv6Addr,
    message: Message,
) -> resolve::Heard<Ipv6Addr, Address> {
    match message {
        Message::Solicitation(asked) => resolve::Heard {
            sender: (!from.is_unspecified()).then_some(from),
            station: asked.link.unwrap_or(source),
            asking: Some(asked.target),
        },
        Message::Advertisement(told) => resolve::Heard {
            sender: Some(told.target),
            station: told.link.unwrap_or(source),
            asking: None,
        },
    }
}

pub(crate) struct Side<V> {
    handle: Handle,
    port: port::Name,
    address: Address,
    relays: BTreeMap<Address, Address>,
    endpoint: Endpoint<Arngll>,
    bound: watch::Receiver<bool>,
    told: mpsc::UnboundedSender<Heard<V>>,
    telling: mpsc::UnboundedReceiver<Heard<V>>,
    under: Under,
    tag: AtomicU16,
}

impl<V: Carried> Side<V> {
    pub(crate) async fn bind(handle: Handle, config: config::Arngll) -> Result<Self, Error> {
        let name = arngll::wire::Name {
            address: config.address,
            port: config.port.clone(),
            groups: vec![V::ALWAYS],
            protocols: Protocols::new(V::PROTOCOLS.iter().filter_map(|&n| Protocol::new(n))),
        };
        let endpoint = handle.bind::<Arngll>(arngll::wire::Bind { name }).await?;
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
            under: Under::Plain,
            tag: AtomicU16::new(0),
        })
    }

    pub(crate) fn carry_under(&mut self, under: Under) {
        self.under = under;
    }

    fn frames(&self, destination: Destination, packet: &Bytes) -> Option<Vec<Bytes>> {
        let Under::Lowpan { room } = self.under else { return Some(vec![packet.clone()]) };
        let tag = self.tag.fetch_add(1, Ordering::Relaxed);
        let cut = crate::sixlowpan::fragment::cut(packet, self.address, destination, room, tag)?;
        Some(cut.into_iter().map(Bytes::from).collect())
    }

    pub(crate) fn send(&self, to: Address, via: V, packet: Bytes) -> Result<(), Refused> {
        if !V::is(&packet) {
            return Err(Refused::NotCarried);
        }
        let destination = Destination::Station(to);
        let Some(frames) = self.frames(destination, &packet) else {
            let _ = self.told.send(Heard::TooLong { to, via, packet, largest: MINIMUM_MTU });
            return Ok(());
        };
        let sends: Vec<_> =
            frames.into_iter().map(|frame| self.frame(destination, frame)).collect();
        let (handle, told, under) = (self.handle.clone(), self.told.clone(), self.under);
        tokio::spawn(async move {
            for send in sends {
                let heard = match handle.send_arngll(send).await {
                    Ok(sent) if sent.acknowledged => continue,
                    Ok(_) => Heard::Unacknowledged { to, via, packet },
                    Err(Error::TooLong { largest, .. }) if under == Under::Plain => {
                        Heard::TooLong { to, via, packet, largest }
                    }
                    Err(_) => Heard::Unsent,
                };
                let _ = told.send(heard);
                return;
            }
        });
        Ok(())
    }

    pub(crate) fn broadcast(&self, packet: &Bytes) -> Result<(), Refused> {
        if !V::is(packet) {
            return Err(Refused::NotCarried);
        }
        self.transmit(Destination::AllStations, packet);
        Ok(())
    }

    pub(crate) fn multicast(&self, to: V, packet: &Bytes) -> Result<(), Refused> {
        if !V::is(packet) {
            return Err(Refused::NotCarried);
        }
        self.transmit(Destination::Group(V::group(to)), packet);
        Ok(())
    }

    pub(crate) fn ask(&self, target: V, from: V) {
        let (destination, asking) = V::ask(self.address, target, from);
        self.transmit(destination, &asking);
    }

    pub(crate) fn answer(&self, target: V, asker: Option<(V, Address)>) {
        if let Some((destination, answer)) = V::answer(self.address, target, asker) {
            self.transmit(destination, &answer);
        }
    }

    pub(crate) async fn port(&self) -> Option<Port> {
        let ports = self.handle.ports().await.ok()?;
        ports.into_iter().find(|port| port.name == self.port)
    }

    pub(crate) async fn set_groups(&self, joined: impl IntoIterator<Item = V>) {
        let mut groups = vec![V::ALWAYS];
        groups.extend(joined.into_iter().map(V::group).filter(|joined| *joined != V::ALWAYS));
        if self.endpoint.set_groups(groups).await.is_err() {
            let _ = self.told.send(Heard::Unsent);
        }
    }

    fn frame(&self, destination: Destination, payload: Bytes) -> arngll::wire::Send {
        let relay = match destination {
            Destination::Station(to) => self.relays.get(&to).copied(),
            Destination::AllStations | Destination::Group(_) => None,
        };
        arngll::wire::Send {
            port: self.port.clone(),
            source: self.address,
            destination,
            relay,
            acknowledge: Some(!everyone(destination)),
            payload,
            mode: None,
            protocol: Protocol::new(match self.under {
                Under::Plain => V::PROTOCOLS[0],
                Under::Lowpan { .. } => LOWPAN,
            }),
        }
    }

    fn transmit(&self, destination: Destination, payload: &Bytes) {
        let Some(frames) = self.frames(destination, payload) else {
            let _ = self.told.send(Heard::Refused(Refused::TooLong));
            return;
        };
        let sends: Vec<_> =
            frames.into_iter().map(|frame| self.frame(destination, frame)).collect();
        let acknowledge = !everyone(destination);
        let (handle, told, under) = (self.handle.clone(), self.told.clone(), self.under);
        tokio::spawn(async move {
            for send in sends {
                let heard = match handle.send_arngll(send).await {
                    Ok(sent) if sent.acknowledged || !acknowledge => continue,
                    Err(Error::TooLong { .. }) if under == Under::Plain => {
                        Heard::Refused(Refused::TooLong)
                    }
                    Ok(_) | Err(_) => Heard::Unsent,
                };
                let _ = told.send(heard);
                return;
            }
        });
    }

    pub(crate) async fn next(&mut self) -> Option<Heard<V>> {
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

impl Side<Ipv4Addr> {
    pub(crate) fn arp(&self, to: Destination, packet: &arp::Packet<Address>) {
        self.transmit(to, &Bytes::from(crate::arp::encode_arngll(packet)));
    }
}

fn read<V: Carried>(arrival: ListenEvent) -> Heard<V> {
    match arrival {
        ListenEvent::Received(received) => V::read(received),
        ListenEvent::Dropped(packets) => Heard::Lost(packets),
        ListenEvent::PortChanged(port) => Heard::PortChanged(port),
    }
}

#[cfg(test)]
mod tests;

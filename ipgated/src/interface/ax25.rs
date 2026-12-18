// SPDX-License-Identifier: ISC

use std::net::Ipv4Addr;
use std::time::Instant;

use bytes::Bytes;
use urf::packet::Handle;
use urf::types::arp::{self, Operation};
use urf::types::station;

use super::{Carry, Services, Why, addresses};
use crate::ax25::{Dropped, Heard, Side};
use crate::circuits::{self, Circuits, Crossing};
use crate::config::{self, Mode};
use crate::ethernet::{self, Address, Addresses, Bound, Frame, Kind};
use crate::fib;
use crate::resolve::{self, Resolve};

struct Tap {
    stations: Addresses<station::Id>,
    own: Address,
}

impl Tap {
    fn new(own: station::Id) -> Self {
        let mut stations = Addresses::default();
        let own = stations.of(own);
        Self { stations, own }
    }
}

pub(super) struct Ax25 {
    config: config::Ax25,
    resolve: Resolve<Ipv4Addr, station::Id>,
    circuits: Circuits<station::Id>,
    side: Side,
    tap: Option<Tap>,
}

fn why(dropped: Dropped) -> Why {
    match dropped {
        Dropped::NotIpv4 => Why::NotIpv4,
        Dropped::Unsent => Why::Unsent,
        Dropped::TooLong => Why::TooLong,
    }
}

fn sent(shell: &mut impl Services, sent: Result<(), Dropped>) {
    if let Err(dropped) = sent {
        shell.count(why(dropped));
    }
}

impl Ax25 {
    pub(super) async fn bind(
        handle: Handle,
        config: config::Ax25,
        tap: bool,
    ) -> Result<Self, urf::packet::Error> {
        let side = Side::bind(handle, config.port.clone(), config.clone()).await?;
        let resolve = Resolve::new(config.arp.clone());
        let (circuits, tap) = (Circuits::new(Crossing::Answered), tap.then(|| Tap::new(config.id)));
        Ok(Self { config, resolve, circuits, side, tap })
    }

    async fn write_from(
        &mut self,
        shell: &mut impl Services,
        (from, everyone): (station::Id, bool),
        kind: Kind,
        payload: &[u8],
    ) {
        let Some(tap) = &mut self.tap else { return shell.write(payload).await };
        let destination = if everyone { Address::BROADCAST } else { tap.own };
        shell.write(&Frame::write(destination, tap.stations.of(from), kind, payload)).await;
    }

    async fn heard_arp(&mut self, shell: &mut impl Services, heard: arp::Packet) {
        let Some(tap) = &mut self.tap else {
            let ours = shell.addresses().await.unwrap_or_default();
            let actions = self.resolve.heard(shell.now(), &addresses(&ours), heard.into());
            return self.act(shell, actions).await;
        };
        let written =
            urf::codec::arp::encode_ethernet(&ethernet::to_ethernet(&mut tap.stations, &heard));
        let everyone = heard.operation == Operation::Request;
        self.write_from(shell, (heard.sender_hardware, everyone), Kind::Arp, &written).await;
    }

    async fn framed_ipv4(
        &mut self,
        shell: &mut impl Services,
        destination: Address,
        payload: &[u8],
    ) {
        let Some(tap) = &self.tap else { return };
        let Ok(header) = urf::codec::ip::parse(payload) else { return shell.count(Why::NotIpv4) };
        let packet =
            Bytes::copy_from_slice(&payload[..usize::from(header.length).min(payload.len())]);
        let done = match tap.stations.bound(destination) {
            Bound::Station(to) if self.config.mode_to(to) == Mode::Vc => {
                self.on_circuit(shell, to, header.dst, packet).await;
                Ok(())
            }
            Bound::Station(to) => self.side.send(to, packet).await,
            Bound::Everyone => self.side.broadcast(packet).await,
            Bound::Nobody => return shell.count(Why::Unrouted),
        };
        sent(shell, done);
    }

    async fn framed_arp(&mut self, shell: &mut impl Services, payload: &[u8]) {
        let Ok(asked) = urf::codec::arp::parse_ethernet(payload) else {
            return shell.count(Why::Unreadable);
        };
        if let Some(answer) = self.fixed_answer(&asked) {
            return shell.write(&answer).await;
        }
        let on_air = self.tap.as_ref().and_then(|tap| ethernet::to_link(&tap.stations, &asked));
        let Some(on_air) = on_air else { return shell.count(Why::Unrouted) };
        let done = match (on_air.operation, on_air.target_hardware) {
            (Operation::Reply, Some(to)) => self.side.answer(to, on_air).await,
            _ => self.side.ask(on_air).await,
        };
        sent(shell, done);
    }

    fn fixed_answer(&mut self, asked: &arp::Packet<[u8; 6]>) -> Option<Vec<u8>> {
        let tap = self.tap.as_mut()?;
        let fixed =
            (asked.operation == Operation::Request).then(|| self.config.arp.get(&asked.target));
        let mac = tap.stations.of(*fixed.flatten()?);
        let told = arp::Packet {
            operation: Operation::Reply,
            sender_hardware: mac.0,
            sender: asked.target,
            target_hardware: Some(asked.sender_hardware),
            target: asked.sender,
        };
        let written = urf::codec::arp::encode_ethernet(&told);
        Some(Frame::write(Address(asked.sender_hardware), mac, Kind::Arp, &written))
    }

    async fn mtu(&self, shell: &mut impl Services) {
        if let Some(port) = self.side.port().await {
            shell.mtu(usize::try_from(port.largest_frame).unwrap_or(usize::MAX));
        } else {
            tracing::warn!("packetd does not describe port {}", self.config.port);
        }
    }

    async fn rebound(&mut self, shell: &mut impl Services, bound: bool) {
        if bound {
            self.mtu(shell).await;
        } else {
            self.resolve.forget_waiting();
            self.circuits.lost();
            self.side.lose_circuits();
        }
        shell.carrier(bound);
    }

    async fn connected(&mut self, shell: &mut impl Services, heard: Heard) -> Option<Heard> {
        let now = shell.now();
        let steered = match heard {
            Heard::Connected(to) => self.circuits.connected(now, to),
            Heard::Answered { from, circuit } => match self.circuits.answered(now, from) {
                Some(released) => {
                    self.side.adopt(from, circuit);
                    released
                }
                None => Vec::new(),
            },
            Heard::Failed(to) => self.circuits.failed(now, to),
            Heard::Closed(to) => self.circuits.closed(to),
            Heard::Carried { from, packet } => {
                self.circuits.carried(now, from);
                self.write_from(shell, (from, false), Kind::Ipv4, &packet).await;
                Vec::new()
            }
            heard => return Some(heard),
        };
        self.steer(shell, steered).await;
        None
    }

    async fn unconnected(&mut self, shell: &mut impl Services, heard: Heard) {
        match heard {
            Heard::Packet { from, everyone, packet } => {
                self.write_from(shell, (from, everyone), Kind::Ipv4, &packet).await;
            }
            Heard::Arp(arp) => self.heard_arp(shell, arp).await,
            Heard::Unreadable => shell.count(Why::Unreadable),
            Heard::PortChanged(port) => {
                shell.mtu(usize::try_from(port.largest_frame).unwrap_or(usize::MAX));
            }
            Heard::Lost(_) => shell.count(Why::Lost),
            Heard::Bound(_)
            | Heard::Connected(_)
            | Heard::Answered { .. }
            | Heard::Failed(_)
            | Heard::Closed(_)
            | Heard::Carried { .. } => {}
        }
    }

    async fn act(
        &mut self,
        shell: &mut impl Services,
        actions: Vec<resolve::Action<Ipv4Addr, station::Id>>,
    ) {
        let local = self.config.id;
        for action in actions {
            let done = match action {
                resolve::Action::Ask { target, from } => {
                    self.side.ask(resolve::request(local, from, target)).await
                }
                resolve::Action::Answer { target, asker: Some(asker) } => {
                    self.side.answer(asker.1, resolve::reply_to(local, target, asker)).await
                }
                resolve::Action::Answer { asker: None, .. } => Ok(()),
                resolve::Action::Send { to, via, packet }
                    if self.config.mode_to(to) == Mode::Vc =>
                {
                    self.on_circuit(shell, to, via, packet).await;
                    Ok(())
                }
                resolve::Action::Send { to, packet, .. } => self.side.send(to, packet).await,
                resolve::Action::Write(unreachable) => {
                    shell.unreachable(&unreachable).await;
                    Ok(())
                }
            };
            sent(shell, done);
        }
    }

    async fn on_circuit(
        &mut self,
        shell: &mut impl Services,
        to: station::Id,
        via: Ipv4Addr,
        packet: Bytes,
    ) {
        let steered = self.circuits.packet(shell.now(), to, via, packet);
        self.steer(shell, steered).await;
    }

    async fn steer(
        &mut self,
        shell: &mut impl Services,
        actions: Vec<circuits::Action<station::Id>>,
    ) {
        for action in actions {
            match action {
                circuits::Action::Connect(to) => self.side.connect(to),
                circuits::Action::Send { to, packet } => sent(shell, self.side.write(to, packet)),
                circuits::Action::Disconnect(to) => self.side.disconnect(to),
                circuits::Action::Write(_) if self.tap.is_some() => {}
                circuits::Action::Write(unreachable) => shell.unreachable(&unreachable).await,
            }
        }
    }
}

impl Carry for Ax25 {
    type Heard = Heard;
    type Version = Ipv4Addr;

    async fn next(&mut self) -> Option<Heard> {
        self.side.next().await
    }

    fn deadline(&self) -> Option<Instant> {
        [self.resolve.deadline(), self.circuits.deadline()].into_iter().flatten().min()
    }

    async fn attached(&mut self, shell: &mut impl Services) -> bool {
        self.mtu(shell).await;
        true
    }

    async fn outbound(
        &mut self,
        shell: &mut impl Services,
        destination: Ipv4Addr,
        ours: Vec<fib::Address>,
        packet: Bytes,
    ) {
        if fib::broadcast(destination, &ours) {
            let done = self.side.broadcast(packet).await;
            return sent(shell, done);
        }
        let Some(next_hop) = shell.next_hop(destination).await else {
            return shell.count(Why::Unrouted);
        };
        let actions = self.resolve.packet(shell.now(), &addresses(&ours), next_hop, packet);
        self.act(shell, actions).await;
    }

    async fn framed(&mut self, shell: &mut impl Services, bytes: Bytes) {
        let Some(frame) = Frame::read(&bytes) else { return shell.count(Why::Unreadable) };
        match frame.kind {
            Kind::Ipv4 => self.framed_ipv4(shell, frame.destination, frame.payload).await,
            Kind::Arp => self.framed_arp(shell, frame.payload).await,
            Kind::Ipv6 => shell.count(Why::NotIpv4),
        }
    }

    async fn heard(&mut self, shell: &mut impl Services, heard: Heard, bound: bool) -> bool {
        match heard {
            Heard::Bound(now) if now != bound => {
                self.rebound(shell, now).await;
                now
            }
            heard => {
                if let Some(heard) = self.connected(shell, heard).await {
                    self.unconnected(shell, heard).await;
                }
                bound
            }
        }
    }

    async fn tick(&mut self, shell: &mut impl Services) {
        let now = shell.now();
        let ours = shell.addresses().await.unwrap_or_default();
        let actions = self.resolve.tick(now, &addresses(&ours));
        self.act(shell, actions).await;
        let idle = self.circuits.tick(now);
        self.steer(shell, idle).await;
    }
}

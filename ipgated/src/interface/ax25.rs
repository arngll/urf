// SPDX-License-Identifier: ISC

use std::net::Ipv4Addr;
use std::num::NonZeroU16;
use std::time::Instant;

use bytes::Bytes;
use urf::arp::{self, Operation};
use urf::packet::Handle;
use urf::station;

use super::{Carry, Instead, Services, Why, addresses};
use crate::ax25::{Dropped, Heard, Side};
use crate::circuits::{self, Circuits, Crossing};
use crate::config::{self, Mode};
use crate::ethernet::{self, Address, Bound, Frame, Kind, Tap};
use crate::fib;
use crate::resolve::{self, Resolve};

pub(super) struct Ax25 {
    config: config::Ax25,
    resolve: Resolve<Ipv4Addr, station::Id>,
    circuits: Circuits<station::Id>,
    side: Side,
    tap: Option<Tap<station::Id>>,
}

fn why(dropped: Dropped) -> Why {
    match dropped {
        Dropped::NotIpv4 => Why::NotIpv4,
        Dropped::Unsent => Why::Unsent,
        Dropped::TooLong { .. } => Why::TooLong,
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
        let (circuits, tap) = (
            Circuits::new(Crossing::Answered),
            tap.then(|| Tap::new(config.id, config.arp.clone())),
        );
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

    async fn put(&self, mode: Mode, to: station::Id, packet: Bytes) -> Result<(), Dropped> {
        match mode {
            Mode::Datagram => self.side.send(to, packet).await,
            Mode::Vc => self.side.write(to, packet),
        }
    }

    async fn send(
        &mut self,
        shell: &mut impl Services,
        mode: Mode,
        (to, via): (station::Id, Option<Ipv4Addr>),
        packet: Bytes,
    ) {
        let done = self.put(mode, to, packet.clone()).await;
        let Err(Dropped::TooLong { largest }) = done else { return sent(shell, done) };
        match shell.too_long(via, &packet, largest) {
            Some(Instead::Answer(answer)) => {
                self.write_from(shell, (to, false), Kind::Ipv4, &answer).await;
            }
            Some(Instead::Fragments(fragments)) => {
                for fragment in fragments {
                    let done = self.put(mode, to, fragment).await;
                    if done.is_err() {
                        return sent(shell, done);
                    }
                }
            }
            None => {}
        }
    }

    async fn broadcast(&mut self, shell: &mut impl Services, packet: Bytes) {
        self.send(shell, Mode::Datagram, (station::Id::QST, None), packet).await;
    }

    async fn heard_arp(&mut self, shell: &mut impl Services, heard: arp::Packet) {
        let Some(tap) = &mut self.tap else {
            let ours = shell.addresses().await.unwrap_or_default();
            let actions = self.resolve.heard(shell.now(), &addresses(&ours), heard.into());
            return self.act(shell, actions).await;
        };
        let written =
            crate::arp::encode_ethernet(&ethernet::to_ethernet(&mut tap.stations, &heard));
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
        let Some((to_ip, packet)) = ethernet::ipv4_of(payload) else {
            return shell.count(Why::NotIpv4);
        };
        match tap.stations.bound(destination) {
            Bound::Station(to) if self.config.mode_to(to) == Mode::Vc => {
                self.on_circuit(shell, to, to_ip, packet).await;
            }
            Bound::Station(to) => {
                self.send(shell, Mode::Datagram, (to, Some(to_ip)), packet).await;
            }
            Bound::Everyone => self.broadcast(shell, packet).await,
            Bound::Nobody => shell.count(Why::Unrouted),
        }
    }

    async fn framed_arp(
        &mut self,
        shell: &mut impl Services,
        destination: Address,
        payload: &[u8],
    ) {
        let Some(tap) = &mut self.tap else { return };
        let Ok(asked) = crate::arp::parse_ethernet(payload) else {
            return shell.count(Why::Unreadable);
        };
        if let Some(answer) = tap.answer(&asked) {
            return shell.write(&answer).await;
        }
        let Some(on_air) = ethernet::to_link(&tap.stations, &asked) else {
            return shell.count(Why::Unrouted);
        };
        let to = tap.stations.bound(destination);
        self.send_arp(shell, to, on_air).await;
    }

    async fn send_arp(
        &self,
        shell: &mut impl Services,
        to: Bound<station::Id>,
        packet: arp::Packet,
    ) {
        let done = match to {
            Bound::Station(to) => self.side.arp(to, packet).await,
            Bound::Everyone => self.side.ask(packet).await,
            Bound::Nobody => return shell.count(Why::Unrouted),
        };
        sent(shell, done);
    }

    fn fit(&self, shell: &mut impl Services, paclen: NonZeroU16) {
        let largest = self.config.largest_packet(paclen.get().into());
        if let Some((neighbor, via)) = self.config.longest_path() {
            tracing::info!(
                "port {} carries {paclen} octets; the path to {neighbor} (digipeaters: {}) \
                 leaves {largest}",
                self.config.port,
                via.len()
            );
        }
        shell.mtu(largest);
    }

    async fn mtu(&self, shell: &mut impl Services) {
        if let Some(paclen) = self.side.paclen().await {
            self.fit(shell, paclen);
        } else {
            tracing::warn!("packetd does not describe port {}", self.config.port);
        }
    }

    async fn rebound(&mut self, shell: &mut impl Services, bound: bool) {
        if bound {
            self.mtu(shell).await;
        } else {
            let waiting = self.resolve.forget_waiting();
            self.act(shell, waiting).await;
            let held = self.circuits.lost();
            self.steer(shell, held).await;
            self.side.lose_circuits();
        }
    }

    fn answered(
        &mut self,
        now: Instant,
        from: station::Id,
        circuit: u64,
    ) -> Vec<circuits::Action<station::Id>> {
        let Some(released) = self.circuits.answered(now, from) else {
            self.circuits.read(now, circuit);
            return Vec::new();
        };
        self.side.adopt(from, circuit);
        released
    }

    async fn connected(&mut self, shell: &mut impl Services, heard: Heard) -> Option<Heard> {
        let now = shell.now();
        let steered = match heard {
            Heard::Connected(to) => self.circuits.connected(now, to),
            Heard::Answered { from, circuit } => self.answered(now, from, circuit),
            Heard::Spare(circuit) => {
                self.circuits.read(now, circuit);
                Vec::new()
            }
            Heard::Failed(to) => self.circuits.failed(now, to),
            Heard::Closed(to) => self.circuits.closed(to),
            Heard::Carried { from, circuit, packet } => {
                self.circuits.carried(now, from, circuit);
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
            Heard::Paclen(paclen) => self.fit(shell, paclen),
            Heard::Lost(packets) => shell.count_packets(Why::Lost, packets),
            Heard::Bound(_)
            | Heard::Connected(_)
            | Heard::Answered { .. }
            | Heard::Spare(_)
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
                    self.side.arp(asker.1, resolve::reply_to(local, target, asker)).await
                }
                resolve::Action::Answer { asker: None, .. } => Ok(()),
                resolve::Action::Send { to, via, packet }
                    if self.config.mode_to(to) == Mode::Vc =>
                {
                    self.on_circuit(shell, to, via, packet).await;
                    Ok(())
                }
                resolve::Action::Send { to, via, packet } => {
                    self.send(shell, Mode::Datagram, (to, Some(via)), packet).await;
                    Ok(())
                }
                resolve::Action::Unreachable(error) => {
                    shell.unreachable(error.as_deref()).await;
                    Ok(())
                }
                resolve::Action::Drop => Err(Dropped::Unsent),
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
                circuits::Action::Send { to, via, packet } => {
                    self.send(shell, Mode::Vc, (to, Some(via)), packet).await;
                }
                circuits::Action::Disconnect(to) => self.side.disconnect(to),
                circuits::Action::StopReading(circuit) => self.side.stop_reading(circuit),
                circuits::Action::Unreachable(error) => shell.unreachable(error.as_deref()).await,
                circuits::Action::Drop => shell.count(Why::Unsent),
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
            return self.broadcast(shell, packet).await;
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
            Kind::Arp => self.framed_arp(shell, frame.destination, frame.payload).await,
            Kind::Ipv6 => shell.count(Why::NotIpv4),
        }
    }

    async fn heard(&mut self, shell: &mut impl Services, heard: Heard, bound: bool) -> bool {
        match heard {
            Heard::Bound(now) => {
                if now != bound {
                    self.rebound(shell, now).await;
                }
                return now;
            }
            heard => {
                if let Some(heard) = self.connected(shell, heard).await {
                    self.unconnected(shell, heard).await;
                }
            }
        }
        bound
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

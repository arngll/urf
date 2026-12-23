// SPDX-License-Identifier: ISC

use std::net::Ipv4Addr;
use std::time::Instant;

use bytes::Bytes;
use urf::packet::Handle;
use urf::types::rose::Address;

use super::{Carry, Services, Why};
use crate::circuits::{self, Circuits, Crossing};
use crate::config;
use crate::ethernet::{self, Bound, Frame, Kind, Tap};
use crate::fib;
use crate::hosts::{self, Hosts};
use crate::rose::{Heard, Refused, Side};

const MTU: usize = 1500;

pub(super) struct Rose {
    hosts: Hosts<Address>,
    circuits: Circuits<Address>,
    side: Side,
    tap: Option<Tap<Address>>,
}

impl Rose {
    pub(super) async fn bind(
        handle: Handle,
        config: config::Rose,
        tap: bool,
    ) -> Result<Self, urf::packet::Error> {
        let side = Side::bind(handle, config.address).await?;
        let tap = tap.then(|| Tap::new(config.address, config.hosts.clone()));
        let (hosts, circuits) = (Hosts::new(config.hosts), Circuits::new(Crossing::Placed));
        Ok(Self { hosts, circuits, side, tap })
    }

    async fn framed_arp(&mut self, shell: &mut impl Services, payload: &[u8]) {
        let Ok(asked) = urf::codec::arp::parse_ethernet(payload) else {
            return shell.count(Why::Unreadable);
        };
        let Some(answer) = self.tap.as_mut().and_then(|tap| tap.answer(&asked)) else {
            return shell.count(Why::Unrouted);
        };
        shell.write(&answer).await;
    }

    async fn framed_ipv4(
        &mut self,
        shell: &mut impl Services,
        destination: ethernet::Address,
        payload: &[u8],
    ) {
        let Some(tap) = &self.tap else { return };
        let Some((to_ip, packet)) = ethernet::ipv4_of(payload) else {
            return shell.count(Why::NotIpv4);
        };
        match tap.stations.bound(destination) {
            Bound::Station(to) => {
                let steered = self.circuits.packet(shell.now(), to, to_ip, packet);
                self.steer(shell, steered).await;
            }
            Bound::Everyone => shell.count(Why::NoBroadcast),
            Bound::Nobody => shell.count(Why::Unrouted),
        }
    }

    async fn carried(&mut self, shell: &mut impl Services, from: Address, packet: &[u8]) {
        match &mut self.tap {
            Some(tap) => shell.write(&tap.framed_from(from, Kind::Ipv4, packet)).await,
            None => shell.write(packet).await,
        }
    }

    async fn act(&mut self, shell: &mut impl Services, actions: Vec<hosts::Action<Address>>) {
        for action in actions {
            match action {
                hosts::Action::Send { to, via, packet } => {
                    let steered = self.circuits.packet(shell.now(), to, via, packet);
                    self.steer(shell, steered).await;
                }
                hosts::Action::Unreachable(error) => shell.unreachable(error.as_deref()).await,
            }
        }
    }

    async fn steer(&mut self, shell: &mut impl Services, actions: Vec<circuits::Action<Address>>) {
        for action in actions {
            match action {
                circuits::Action::Connect(to) => self.side.connect(to),
                circuits::Action::Send { to, packet } => match self.side.write(to, packet) {
                    Ok(()) => {}
                    Err(Refused::TooLong) => shell.count(Why::TooLong),
                    Err(Refused::Unsent) => shell.count(Why::Unsent),
                },
                circuits::Action::Disconnect(to) => self.side.disconnect(to),
                circuits::Action::StopReading(circuit) => self.side.stop_reading(circuit),
                circuits::Action::Unreachable(error) => shell.unreachable(error.as_deref()).await,
                circuits::Action::Drop => shell.count(Why::Unsent),
            }
        }
    }

    fn answered(
        &mut self,
        now: Instant,
        from: Address,
        circuit: u64,
    ) -> Vec<circuits::Action<Address>> {
        let served = self.hosts.serves(&from);
        let Some(released) = served.then(|| self.circuits.answered(now, from)).flatten() else {
            self.circuits.read(now, circuit);
            return Vec::new();
        };
        self.side.adopt(from, circuit);
        released
    }

    async fn rebound(&mut self, shell: &mut impl Services, bound: bool) {
        if !bound {
            let held = self.circuits.lost();
            self.steer(shell, held).await;
            self.side.lose_circuits();
        }
        shell.carrier(bound);
    }
}

impl Carry for Rose {
    type Heard = Heard;
    type Version = Ipv4Addr;

    async fn next(&mut self) -> Option<Heard> {
        self.side.next().await
    }

    fn deadline(&self) -> Option<Instant> {
        [self.hosts.deadline(), self.circuits.deadline()].into_iter().flatten().min()
    }

    async fn attached(&mut self, shell: &mut impl Services) -> bool {
        shell.mtu(MTU);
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
            return shell.count(Why::NoBroadcast);
        }
        let Some(next_hop) = shell.next_hop(destination).await else {
            return shell.count(Why::Unrouted);
        };
        let actions = self.hosts.packet(shell.now(), next_hop, packet);
        self.act(shell, actions).await;
    }

    async fn heard(&mut self, shell: &mut impl Services, heard: Heard, bound: bool) -> bool {
        let now = shell.now();
        let steered = match heard {
            Heard::Bound(now_bound) if now_bound != bound => {
                self.rebound(shell, now_bound).await;
                return now_bound;
            }
            Heard::Bound(_) => return bound,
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
                self.carried(shell, from, &packet).await;
                Vec::new()
            }
            Heard::Unreadable => {
                shell.count(Why::Unreadable);
                Vec::new()
            }
            Heard::Lost(packets) => {
                shell.count_packets(Why::Lost, packets);
                Vec::new()
            }
        };
        self.steer(shell, steered).await;
        bound
    }

    async fn framed(&mut self, shell: &mut impl Services, bytes: Bytes) {
        let Some(frame) = Frame::read(&bytes) else { return shell.count(Why::Unreadable) };
        match frame.kind {
            Kind::Arp => self.framed_arp(shell, frame.payload).await,
            Kind::Ipv4 => self.framed_ipv4(shell, frame.destination, frame.payload).await,
            Kind::Ipv6 => shell.count(Why::NotIpv4),
        }
    }

    async fn tick(&mut self, shell: &mut impl Services) {
        let now = shell.now();
        self.hosts.tick(now);
        let idle = self.circuits.tick(now);
        self.steer(shell, idle).await;
    }
}

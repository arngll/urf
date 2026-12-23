// SPDX-License-Identifier: ISC

use std::net::Ipv4Addr;
use std::time::Instant;

use bytes::Bytes;
use urf::packet::Handle;
use urf::types::station;
use urf::wire::netrom::DATAGRAM_MOST;

use super::{Carry, Services, Why};
use crate::config;
use crate::ethernet::{self, Address, Bound, Frame, Kind, Tap};
use crate::fib;
use crate::hosts::{Action, Hosts};
use crate::netrom::{Heard, Refused, Side};

pub(super) struct Netrom {
    hosts: Hosts<station::Id>,
    side: Side,
    tap: Option<Tap<station::Id>>,
}

impl Netrom {
    pub(super) async fn bind(
        handle: Handle,
        config: config::Netrom,
        tap: bool,
    ) -> Result<Self, urf::packet::Error> {
        let side = Side::bind(handle, config.id).await?;
        let tap = tap.then(|| Tap::new(config.id, config.hosts.clone()));
        Ok(Self { hosts: Hosts::new(config.hosts), side, tap })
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
        destination: Address,
        payload: &[u8],
    ) {
        let Some(tap) = &self.tap else { return };
        let Some((to_ip, packet)) = ethernet::ipv4_of(payload) else {
            return shell.count(Why::NotIpv4);
        };
        match tap.stations.bound(destination) {
            Bound::Station(node) => self.send(shell, node, to_ip, packet).await,
            Bound::Everyone => shell.count(Why::NoBroadcast),
            Bound::Nobody => shell.count(Why::Unrouted),
        }
    }

    async fn carried(&mut self, shell: &mut impl Services, from: station::Id, packet: &[u8]) {
        match &mut self.tap {
            Some(tap) => shell.write(&tap.framed_from(from, Kind::Ipv4, packet)).await,
            None => shell.write(packet).await,
        }
    }

    async fn act(&mut self, shell: &mut impl Services, actions: Vec<Action<station::Id>>) {
        for action in actions {
            match action {
                Action::Send { to, via, packet } => self.send(shell, to, via, packet).await,
                Action::Unreachable(error) => shell.unreachable(error.as_deref()).await,
            }
        }
    }

    async fn send(
        &mut self,
        shell: &mut impl Services,
        to: station::Id,
        via: Ipv4Addr,
        packet: Bytes,
    ) {
        let refused = match self.side.send(to, packet.clone()).await {
            Ok(()) => return,
            Err(refused) => refused,
        };
        match refused {
            Refused::NoRoute => {
                let actions = self.hosts.no_route(shell.now(), &to, via, &packet);
                Box::pin(self.act(shell, actions)).await;
            }
            Refused::NotIpv4 => shell.count(Why::NotIpv4),
            Refused::TooLong => shell.count(Why::TooLong),
            Refused::Unsent => shell.count(Why::Unsent),
        }
    }
}

impl Carry for Netrom {
    type Heard = Heard;
    type Version = Ipv4Addr;

    async fn next(&mut self) -> Option<Heard> {
        self.side.next().await
    }

    fn deadline(&self) -> Option<Instant> {
        self.hosts.deadline()
    }

    async fn attached(&mut self, shell: &mut impl Services) -> bool {
        shell.mtu(DATAGRAM_MOST);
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
        match heard {
            Heard::Packet { from, packet } => self.carried(shell, from, &packet).await,
            Heard::Unreadable => shell.count(Why::Unreadable),
            Heard::Lost(packets) => shell.count_packets(Why::Lost, packets),
            Heard::Bound(now) if now != bound => {
                shell.carrier(now);
                return now;
            }
            Heard::Bound(_) => {}
        }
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
        self.hosts.tick(shell.now());
    }
}

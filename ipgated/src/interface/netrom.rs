// SPDX-License-Identifier: ISC

use std::net::Ipv4Addr;
use std::time::Instant;

use bytes::Bytes;
use urf::packet::Handle;
use urf::types::station;
use urf::wire::netrom::DATAGRAM_MOST;

use super::{Carry, Services, Why, addresses};
use crate::config;
use crate::fib;
use crate::hosts::{Action, Hosts};
use crate::netrom::{Heard, Refused, Side};

pub(super) struct Netrom {
    hosts: Hosts<station::Id>,
    side: Side,
}

impl Netrom {
    pub(super) async fn bind(
        handle: Handle,
        config: config::Netrom,
    ) -> Result<Self, urf::packet::Error> {
        let side = Side::bind(handle, config.id).await?;
        Ok(Self { hosts: Hosts::new(config.hosts), side })
    }

    async fn act(&mut self, shell: &mut impl Services, actions: Vec<Action<station::Id>>) {
        for action in actions {
            match action {
                Action::Send { to, packet } => self.send(shell, to, packet).await,
                Action::Write(unreachable) => shell.unreachable(&unreachable).await,
            }
        }
    }

    async fn send(&mut self, shell: &mut impl Services, to: station::Id, packet: Bytes) {
        let refused = match self.side.send(to, packet.clone()).await {
            Ok(()) => return,
            Err(refused) => refused,
        };
        match refused {
            Refused::NoRoute => {
                let ours = shell.addresses().await.unwrap_or_default();
                let actions = self.hosts.no_route(shell.now(), &addresses(&ours), &to, &packet);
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
        let actions = self.hosts.packet(shell.now(), &addresses(&ours), next_hop, packet);
        self.act(shell, actions).await;
    }

    async fn heard(&mut self, shell: &mut impl Services, heard: Heard, bound: bool) -> bool {
        match heard {
            Heard::Packet(packet) => shell.write(&packet).await,
            Heard::Unreadable => shell.count(Why::Unreadable),
            Heard::Bound(now) if now != bound => {
                shell.carrier(now);
                return now;
            }
            Heard::Bound(_) => {}
        }
        bound
    }

    async fn tick(&mut self, shell: &mut impl Services) {
        self.hosts.tick(shell.now());
    }
}

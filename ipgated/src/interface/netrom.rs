// SPDX-License-Identifier: ISC

use std::net::Ipv4Addr;
use std::time::Instant;

use bytes::Bytes;
use urf::netrom::wire::DATAGRAM_MOST;
use urf::packet::Handle;
use urf::station;

use super::hosts::Hosts;
use super::{Carry, Instead, Services, Why};
use crate::config;
use crate::fib;
use crate::hosts::Action;
use crate::netrom::{Heard, Refused, Side};

pub(super) struct Netrom {
    hosts: Hosts<station::Id>,
    side: Side,
}

impl Netrom {
    pub(super) async fn bind(
        handle: Handle,
        config: config::Netrom,
        tap: bool,
    ) -> Result<Self, urf::packet::Error> {
        let side = Side::bind(handle, config.id).await?;
        Ok(Self { hosts: Hosts::new(config.id, config.hosts, tap), side })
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
        let Err(refused) = self.side.send(to, packet.clone()).await else { return };
        let Refused::TooLong { largest } = refused else {
            return self.refused(shell, to, via, &packet, refused).await;
        };
        match shell.too_long(Some(via), &packet, largest) {
            Some(Instead::Answer(answer)) => self.hosts.carried(shell, to, &answer).await,
            Some(Instead::Fragments(fragments)) => {
                for fragment in fragments {
                    if let Err(refused) = self.side.send(to, fragment).await {
                        return self.refused(shell, to, via, &packet, refused).await;
                    }
                }
            }
            None => {}
        }
    }

    async fn refused(
        &mut self,
        shell: &mut impl Services,
        to: station::Id,
        via: Ipv4Addr,
        packet: &[u8],
        refused: Refused,
    ) {
        match refused {
            Refused::NoRoute => {
                let actions = self.hosts.table.no_route(shell.now(), &to, via, packet);
                Box::pin(self.act(shell, actions)).await;
            }
            Refused::NotIpv4 => shell.count(Why::NotIpv4),
            Refused::TooLong { .. } => shell.count(Why::TooLong),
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
        self.hosts.table.deadline()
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
        let actions = self.hosts.outbound(shell, destination, &ours, packet).await;
        self.act(shell, actions).await;
    }

    async fn heard(&mut self, shell: &mut impl Services, heard: Heard, bound: bool) -> bool {
        match heard {
            Heard::Packet { from, packet } => self.hosts.carried(shell, from, &packet).await,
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
        let actions = self.hosts.framed(shell, &bytes).await;
        self.act(shell, actions).await;
    }

    async fn tick(&mut self, shell: &mut impl Services) {
        self.hosts.table.tick(shell.now());
    }
}

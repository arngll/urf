// SPDX-License-Identifier: ISC

use std::net::Ipv4Addr;
use std::time::Instant;

use bytes::Bytes;
use urf::packet::Handle;
use urf::types::arngll::Address;
use urf::wire::link::Port;

use super::{Carry, Services, Why, addresses};
use crate::arngll::{Heard, Refused, Side};
use crate::config;
use crate::fib;
use crate::groups::Groups;
use crate::resolve::{self, Resolve};

const IGMP: u8 = 2;
const MULTI: u32 = 1;
const IPV4: u32 = 4;

pub(super) struct Arngll {
    address: Address,
    resolve: Resolve<Ipv4Addr, Address>,
    groups: Groups<Ipv4Addr>,
    side: Side,
    bound: bool,
    carries: bool,
}

impl Arngll {
    pub(super) async fn bind(
        handle: Handle,
        config: config::Arngll,
    ) -> Result<Self, urf::packet::Error> {
        let (address, resolve) = (config.address, Resolve::new(std::collections::BTreeMap::new()));
        let side = Side::bind(handle, config).await?;
        let groups = Groups::default();
        Ok(Self { address, resolve, groups, side, bound: true, carries: false })
    }

    fn port_is(&mut self, shell: &mut impl Services, port: Option<&Port>) -> bool {
        let protocol = port.and_then(|port| port.arngll_protocol).map(|protocol| protocol.get());
        let largest = port.map_or(0, |port| port.largest_frame);
        self.carries = match protocol {
            Some(MULTI) => {
                shell.mtu(usize::try_from(largest.saturating_sub(1)).unwrap_or(usize::MAX));
                true
            }
            Some(IPV4) => {
                shell.mtu(usize::try_from(largest).unwrap_or(usize::MAX));
                true
            }
            _ => {
                tracing::warn!("the network carries no IPv4 under ARNGLL: {protocol:?}");
                false
            }
        };
        self.bound && self.carries
    }

    async fn joined(&mut self, packet: &[u8]) {
        let length = usize::from(packet.first().map_or(0, |first| first & 0x0F)) * 4;
        let Ok(changes) = urf::codec::igmp::parse(packet.get(length..).unwrap_or_default()) else {
            return;
        };
        if self.groups.heard(&changes) {
            self.side.set_groups(self.groups.joined()).await;
        }
    }

    async fn act(
        &mut self,
        shell: &mut impl Services,
        actions: Vec<resolve::Action<Ipv4Addr, Address>>,
    ) {
        for action in actions {
            match action {
                resolve::Action::Ask { target, from } => {
                    self.side.ask(resolve::request(self.address, from, target));
                }
                resolve::Action::Answer { target, asker: Some(asker) } => {
                    self.side.answer(asker.1, resolve::reply_to(self.address, target, asker));
                }
                resolve::Action::Answer { asker: None, .. } => {}
                resolve::Action::Send { to, via, packet } => {
                    if self.side.send(to, via, packet) == Err(Refused::NotIpv4) {
                        shell.count(Why::NotIpv4);
                    }
                }
                resolve::Action::Write(unreachable) => shell.unreachable(&unreachable).await,
            }
        }
    }

    async fn unacknowledged(
        &mut self,
        shell: &mut impl Services,
        to: Address,
        via: Ipv4Addr,
        packet: Bytes,
    ) {
        let ours = shell.addresses().await.unwrap_or_default();
        let actions = self.resolve.unacknowledged(shell.now(), &addresses(&ours), to, via, packet);
        self.act(shell, actions).await;
    }
}

impl Carry for Arngll {
    type Heard = Heard;
    type Version = Ipv4Addr;

    async fn next(&mut self) -> Option<Heard> {
        self.side.next().await
    }

    fn deadline(&self) -> Option<Instant> {
        self.resolve.deadline()
    }

    async fn attached(&mut self, shell: &mut impl Services) -> bool {
        let port = self.side.port().await;
        self.port_is(shell, port.as_ref())
    }

    async fn outbound(
        &mut self,
        shell: &mut impl Services,
        destination: Ipv4Addr,
        ours: Vec<fib::Address>,
        packet: Bytes,
    ) {
        if packet.get(9) == Some(&IGMP) {
            self.joined(&packet).await;
        }
        let sent = if destination.is_multicast() {
            self.side.multicast(destination, packet)
        } else if fib::broadcast(destination, &ours) {
            self.side.broadcast(packet)
        } else {
            let Some(next_hop) = shell.next_hop(destination).await else {
                return shell.count(Why::Unrouted);
            };
            let actions = self.resolve.packet(shell.now(), &addresses(&ours), next_hop, packet);
            return self.act(shell, actions).await;
        };
        if sent == Err(Refused::NotIpv4) {
            shell.count(Why::NotIpv4);
        }
    }

    async fn heard(&mut self, shell: &mut impl Services, heard: Heard, bound: bool) -> bool {
        match heard {
            Heard::Packet(packet) => shell.write(&packet).await,
            Heard::Arp(arp) => {
                let ours = shell.addresses().await.unwrap_or_default();
                let actions = self.resolve.heard(shell.now(), &addresses(&ours), arp.into());
                self.act(shell, actions).await;
            }
            Heard::Unreadable => shell.count(Why::Unreadable),
            Heard::Lost => shell.count(Why::Lost),
            Heard::Unsent => shell.count(Why::Unsent),
            Heard::Unacknowledged { to, via, packet } => {
                self.unacknowledged(shell, to, via, packet).await;
            }
            Heard::PortChanged(port) => return self.carrier(shell, Some(&port), bound),
            Heard::Bound(now) => {
                self.bound = now;
                if !now {
                    self.resolve.forget_waiting();
                }
                return self.carrier(shell, None, bound);
            }
        }
        bound
    }

    async fn tick(&mut self, shell: &mut impl Services) {
        let ours = shell.addresses().await.unwrap_or_default();
        let actions = self.resolve.tick(shell.now(), &addresses(&ours));
        self.act(shell, actions).await;
    }
}

impl Arngll {
    fn carrier(&mut self, shell: &mut impl Services, port: Option<&Port>, was: bool) -> bool {
        let now = match port {
            Some(port) => self.port_is(shell, Some(port)),
            None => self.bound && self.carries,
        };
        if now != was {
            shell.carrier(now);
        }
        now
    }
}

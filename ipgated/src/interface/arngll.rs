// SPDX-License-Identifier: ISC

use std::collections::{BTreeMap, BTreeSet};
use std::net::{Ipv4Addr, Ipv6Addr};
use std::time::Instant;

use bytes::Bytes;
use urf::packet::Handle;
use urf::types::arngll::Address;
use urf::types::ip::Membership;
use urf::wire::link::Port;

use super::{Carry, Services, Version, Why, addresses};
use crate::arngll::{self, Carried, Heard, Side};
use crate::config::{self, Encapsulation};
use crate::fib;
use crate::groups::Groups;
use crate::resolve::{self, Resolve};

const IGMP: u8 = 2;
const MULTI: u32 = 1;
const IPV4: u32 = 4;
const IPV6: u32 = 5;
const IPV6_MTU: u32 = 1280;
const SOLICITATION: u8 = 135;
const ADVERTISEMENT: u8 = 136;

pub(super) trait Family: Carried + resolve::Family<Address> + Version {
    fn mtu(protocol: Option<u32>, largest: u32, plain: bool) -> Option<u32>;
    fn memberships(packet: &[u8]) -> Vec<Membership<Self>>;
    fn kernels_own(packet: &[u8]) -> bool;
    fn always(ours: &[Self]) -> BTreeSet<Self>;
    fn flooded(destination: Self, ours: &[fib::Address]) -> bool;
    fn grouped(destination: Self) -> bool;
}

impl Family for Ipv4Addr {
    fn mtu(protocol: Option<u32>, largest: u32, _plain: bool) -> Option<u32> {
        match protocol {
            Some(MULTI) => Some(largest.saturating_sub(1)),
            Some(IPV4) => Some(largest),
            _ => None,
        }
    }

    fn memberships(packet: &[u8]) -> Vec<Membership<Self>> {
        if packet.get(9) != Some(&IGMP) {
            return Vec::new();
        }
        let length = usize::from(packet.first().map_or(0, |first| first & 0x0F)) * 4;
        urf::codec::igmp::parse(packet.get(length..).unwrap_or_default()).unwrap_or_default()
    }

    fn kernels_own(_packet: &[u8]) -> bool {
        false
    }

    fn always(_ours: &[Self]) -> BTreeSet<Self> {
        BTreeSet::new()
    }

    fn flooded(destination: Self, ours: &[fib::Address]) -> bool {
        fib::broadcast(destination, ours)
    }

    fn grouped(destination: Self) -> bool {
        destination.is_multicast()
    }
}

impl Family for Ipv6Addr {
    fn mtu(protocol: Option<u32>, largest: u32, plain: bool) -> Option<u32> {
        let fits = match protocol {
            Some(IPV6) => largest >= IPV6_MTU,
            Some(MULTI) => plain && largest > IPV6_MTU,
            _ => false,
        };
        fits.then_some(IPV6_MTU)
    }

    fn memberships(packet: &[u8]) -> Vec<Membership<Self>> {
        let Ok(packet) = urf::codec::ipv6::parse(packet) else { return Vec::new() };
        urf::codec::mld::parse(&packet).unwrap_or_default()
    }

    fn kernels_own(packet: &[u8]) -> bool {
        urf::codec::ipv6::parse(packet).is_ok_and(|packet| {
            packet.protocol == urf::codec::ipv6::ICMPV6
                && packet
                    .upper
                    .first()
                    .is_some_and(|kind| [SOLICITATION, ADVERTISEMENT].contains(kind))
        })
    }

    fn always(ours: &[Self]) -> BTreeSet<Self> {
        ours.iter().copied().map(arngll::solicited_node).collect()
    }

    fn flooded(_destination: Self, _ours: &[fib::Address]) -> bool {
        false
    }

    fn grouped(destination: Self) -> bool {
        destination.is_multicast()
    }
}

pub(super) struct Arngll<V> {
    address: Address,
    plain: bool,
    resolve: Resolve<V, Address>,
    groups: Groups<V>,
    always: BTreeSet<V>,
    side: Side<V>,
    bound: bool,
    carries: bool,
}

impl<V: Family> Arngll<V> {
    pub(super) async fn bind(
        handle: Handle,
        config: config::Arngll,
    ) -> Result<Self, urf::packet::Error> {
        let plain = matches!(
            config.family,
            config::Family::Ipv6 { encapsulation: Encapsulation::Plain, .. }
        );
        let (address, resolve) = (config.address, Resolve::new(BTreeMap::new()));
        let side = Side::bind(handle, config).await?;
        let (groups, always) = (Groups::default(), BTreeSet::new());
        Ok(Self { address, plain, resolve, groups, always, side, bound: true, carries: false })
    }

    fn port_is(&mut self, shell: &mut impl Services, port: Option<&Port>) -> bool {
        let protocol = port.and_then(|port| port.arngll_protocol).map(|protocol| protocol.get());
        let largest = port.map_or(0, |port| port.largest_frame);
        let mtu = V::mtu(protocol, largest, self.plain);
        if let Some(mtu) = mtu {
            shell.mtu(usize::try_from(mtu).unwrap_or(usize::MAX));
        } else {
            tracing::warn!("{}: the network does not carry this interface", self.address);
        }
        self.carries = mtu.is_some();
        self.bound && self.carries
    }

    async fn named(&mut self) {
        let groups: BTreeSet<V> = self.always.iter().copied().chain(self.groups.joined()).collect();
        self.side.set_groups(groups).await;
    }

    async fn act(&mut self, shell: &mut impl Services, actions: Vec<resolve::Action<V, Address>>) {
        for action in actions {
            match action {
                resolve::Action::Ask { target, from } => self.side.ask(target, from),
                resolve::Action::Answer { target, asker } => self.side.answer(target, asker),
                resolve::Action::Send { to, via, packet } => {
                    if self.side.send(to, via, packet).is_err() {
                        shell.count(V::NOT);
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
        via: V,
        packet: Bytes,
    ) {
        let ours = shell.addresses().await.unwrap_or_default();
        let actions = self.resolve.unacknowledged(shell.now(), &addresses(&ours), to, via, packet);
        self.act(shell, actions).await;
    }

    async fn neighbor(&mut self, shell: &mut impl Services, heard: resolve::Heard<V, Address>) {
        let ours = shell.addresses().await.unwrap_or_default();
        let actions = self.resolve.heard(shell.now(), &addresses(&ours), heard);
        self.act(shell, actions).await;
    }

    async fn unicast(
        &mut self,
        shell: &mut impl Services,
        destination: V,
        ours: &[fib::Address],
        packet: Bytes,
    ) {
        let Some(next_hop) = shell.next_hop(destination).await else {
            return shell.count(Why::Unrouted);
        };
        let actions = self.resolve.packet(shell.now(), &addresses(ours), next_hop, packet);
        self.act(shell, actions).await;
    }

    async fn readdressed(&mut self, shell: &mut impl Services) {
        let ours = shell.addresses().await.unwrap_or_default();
        let always = V::always(&addresses(&ours));
        if always != self.always {
            self.always = always;
            self.named().await;
        }
    }
}

impl<V: Family> Carry for Arngll<V> {
    type Heard = Heard<V>;
    type Version = V;

    async fn next(&mut self) -> Option<Heard<V>> {
        self.side.next().await
    }

    fn deadline(&self) -> Option<Instant> {
        self.resolve.deadline()
    }

    async fn attached(&mut self, shell: &mut impl Services) -> bool {
        self.readdressed(shell).await;
        let port = self.side.port().await;
        self.port_is(shell, port.as_ref())
    }

    async fn addresses_changed(&mut self, shell: &mut impl Services) {
        self.readdressed(shell).await;
    }

    async fn outbound(
        &mut self,
        shell: &mut impl Services,
        destination: V,
        ours: Vec<fib::Address>,
        packet: Bytes,
    ) {
        if V::kernels_own(&packet) {
            return;
        }
        let joined = V::memberships(&packet);
        if self.groups.heard(&joined) {
            self.named().await;
        }
        let sent = if V::grouped(destination) {
            self.side.multicast(destination, packet)
        } else if V::flooded(destination, &ours) {
            self.side.broadcast(packet)
        } else {
            return self.unicast(shell, destination, &ours, packet).await;
        };
        if sent.is_err() {
            shell.count(V::NOT);
        }
    }

    async fn heard(&mut self, shell: &mut impl Services, heard: Heard<V>, bound: bool) -> bool {
        match heard {
            Heard::Packet(packet) => shell.write(&packet).await,
            Heard::Neighbor(heard) => self.neighbor(shell, heard).await,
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

impl<V: Family> Arngll<V> {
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

// SPDX-License-Identifier: ISC

use std::collections::{BTreeMap, BTreeSet};
use std::net::{Ipv4Addr, Ipv6Addr};
use std::time::Instant;

use bytes::Bytes;
use urf::arngll::wire::Destination;
use urf::arngll::{Address, Protocol};
use urf::packet::Handle;
use urf::packet::link::Port;

use super::{Carry, Instead, Services, Version, Why, addresses};
use crate::arngll::{self, Carried, Heard, Refused, Side, Under};
use crate::config::{self, Encapsulation};
use crate::ethernet::{self, Addresses, Bound, Frame, Kind, Tap};
use crate::fib;
use crate::groups::Groups;
use crate::ip::Membership;
use crate::ip::nd::{ADVERTISEMENT, SOLICITATION};
use crate::resolve::{self, Resolve};
use crate::sixlowpan::fragment::Reassembly;

const IGMP: u8 = 2;
const MULTI: u32 = 1;
const IPV4: u32 = 4;
const IPV6: u32 = 5;
const IPV6_MTU: u32 = 1280;
const LOWPAN: u32 = 6;
const LOWPAN_FLOOR: u32 = 50;

pub(super) trait Family: Carried + resolve::Family<Address> + Version {
    fn carriage(port: &Port, plain: bool) -> Option<(u32, Under)>;
    fn memberships(packet: &[u8]) -> Vec<Membership<Self>>;
    fn kernels_own(packet: &[u8]) -> bool;
    fn always(ours: &[Self]) -> BTreeSet<Self>;
    fn flooded(destination: Self, ours: &[fib::Address]) -> bool;
    fn grouped(destination: Self) -> bool;
    const KIND: Kind;
    fn for_tun(packet: Bytes) -> Option<Bytes>;
    fn for_tap(stations: &mut Addresses<Address>, packet: &[u8]) -> Option<Vec<u8>>;
    fn from_tap(stations: &Addresses<Address>, payload: &[u8]) -> Option<Bytes>;
    fn neighbor_frame(
        tap: &mut Tap<Address>,
        from: Address,
        everyone: bool,
        payload: &[u8],
    ) -> Option<Vec<u8>>;
    fn arp_frame(
        side: &Side<Self>,
        stations: &Addresses<Address>,
        frame: &Frame<'_>,
    ) -> Result<(), Why>;
}

fn tap_frame<V: Family>(
    tap: &mut Tap<Address>,
    from: Address,
    everyone: bool,
    payload: &[u8],
) -> Option<Vec<u8>> {
    let payload = V::for_tap(&mut tap.stations, payload)?;
    let group = |packet: &[u8]| V::destination(packet).map(|to| ethernet::group_of(to.into()));
    let destination = if everyone { group(&payload)? } else { tap.own };
    Some(Frame::write(destination, tap.stations.of(from), V::KIND, &payload))
}

fn trimmed(payload: &[u8], length: usize) -> Bytes {
    Bytes::copy_from_slice(&payload[..length.min(payload.len())])
}

impl Family for Ipv4Addr {
    const KIND: Kind = Kind::Ipv4;

    fn for_tun(packet: Bytes) -> Option<Bytes> {
        Some(packet)
    }

    fn for_tap(_stations: &mut Addresses<Address>, packet: &[u8]) -> Option<Vec<u8>> {
        Some(packet.to_vec())
    }

    fn from_tap(_stations: &Addresses<Address>, payload: &[u8]) -> Option<Bytes> {
        let header = urf::ip::parse(payload).ok()?;
        Some(trimmed(payload, usize::from(header.length)))
    }

    fn neighbor_frame(
        tap: &mut Tap<Address>,
        _from: Address,
        _everyone: bool,
        payload: &[u8],
    ) -> Option<Vec<u8>> {
        let heard = crate::arp::parse_arngll(payload).ok()?;
        let written =
            crate::arp::encode_ethernet(&ethernet::to_ethernet(&mut tap.stations, &heard));
        let request = heard.operation == urf::arp::Operation::Request;
        let destination = if request { ethernet::Address::BROADCAST } else { tap.own };
        Some(Frame::write(destination, tap.stations.of(heard.sender_hardware), Kind::Arp, &written))
    }

    fn arp_frame(
        side: &Side<Self>,
        stations: &Addresses<Address>,
        frame: &Frame<'_>,
    ) -> Result<(), Why> {
        let asked = crate::arp::parse_ethernet(frame.payload).map_err(|_| Why::Unreadable)?;
        let on_air = ethernet::to_link(stations, &asked).ok_or(Why::Unrouted)?;
        let to = match stations.bound(frame.destination) {
            Bound::Station(to) => Destination::Station(to),
            Bound::Everyone => Destination::AllStations,
            Bound::Nobody => return Err(Why::Unrouted),
        };
        side.arp(to, &on_air);
        Ok(())
    }

    fn carriage(port: &Port, _plain: bool) -> Option<(u32, Under)> {
        let paclen = u32::from(port.paclen.get());
        match port.arngll_protocol.map(Protocol::get) {
            Some(MULTI) => Some((paclen - 1, Under::Plain)),
            Some(IPV4) => Some((paclen, Under::Plain)),
            _ => None,
        }
    }

    fn memberships(packet: &[u8]) -> Vec<Membership<Self>> {
        if packet.get(9) != Some(&IGMP) {
            return Vec::new();
        }
        let length = usize::from(packet.first().map_or(0, |first| first & 0x0F)) * 4;
        crate::ip::igmp::parse(packet.get(length..).unwrap_or_default()).unwrap_or_default()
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
    const KIND: Kind = Kind::Ipv6;

    fn for_tun(packet: Bytes) -> Option<Bytes> {
        let stripped = crate::ip::nd::relink(&packet, |link| match link {
            crate::ip::nd::LinkLayer::Station(_) => None,
            crate::ip::nd::LinkLayer::Ethernet(_) => Some(link),
        });
        stripped.ok().map(Bytes::from)
    }

    fn for_tap(stations: &mut Addresses<Address>, packet: &[u8]) -> Option<Vec<u8>> {
        ethernet::relinked_to_ethernet(stations, packet).ok()
    }

    fn from_tap(stations: &Addresses<Address>, payload: &[u8]) -> Option<Bytes> {
        let [.., high, low] = *payload.get(..6)? else { return None };
        let packet = trimmed(payload, 40 + usize::from(u16::from_be_bytes([high, low])));
        ethernet::relinked_to_link(stations, &packet).ok().map(Bytes::from)
    }

    fn neighbor_frame(
        tap: &mut Tap<Address>,
        from: Address,
        everyone: bool,
        payload: &[u8],
    ) -> Option<Vec<u8>> {
        tap_frame::<Self>(tap, from, everyone, payload)
    }

    fn arp_frame(
        _side: &Side<Self>,
        _stations: &Addresses<Address>,
        _frame: &Frame<'_>,
    ) -> Result<(), Why> {
        Err(Why::NotIpv6)
    }

    fn carriage(port: &Port, plain: bool) -> Option<(u32, Under)> {
        let protocol = port.arngll_protocol.map(Protocol::get);
        let number = u32::from(protocol == Some(MULTI));
        let whole = port.largest_frame.saturating_sub(number);
        let fragment = u32::from(port.paclen.get()) - number;
        let lowpan = Under::Lowpan { room: usize::try_from(fragment).unwrap_or(usize::MAX) };
        let under = match (protocol, plain) {
            (Some(IPV6), _) | (Some(MULTI), true) => (whole >= IPV6_MTU).then_some(Under::Plain),
            (Some(LOWPAN), _) | (Some(MULTI), false) => {
                (fragment >= LOWPAN_FLOOR).then_some(lowpan)
            }
            _ => None,
        };
        under.map(|under| (IPV6_MTU, under))
    }

    fn memberships(packet: &[u8]) -> Vec<Membership<Self>> {
        let Ok(packet) = crate::ip::ipv6::parse(packet) else { return Vec::new() };
        crate::ip::mld::parse(&packet).unwrap_or_default()
    }

    fn kernels_own(packet: &[u8]) -> bool {
        crate::ip::ipv6::parse(packet).is_ok_and(|packet| {
            packet.protocol == crate::ip::ipv6::ICMPV6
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
    reassembly: Reassembly,
    bound: bool,
    carries: bool,
    tap: Option<Tap<Address>>,
}

impl<V: Family> Arngll<V> {
    pub(super) async fn bind(
        handle: Handle,
        config: config::Arngll,
        tap: bool,
    ) -> Result<Self, urf::packet::Error> {
        let tap = tap.then(|| Tap::new(config.address, BTreeMap::new()));
        let plain = matches!(
            config.family,
            config::Family::Ipv6 { encapsulation: Encapsulation::Plain, .. }
        );
        let (address, resolve) = (config.address, Resolve::new(BTreeMap::new()));
        let side = Side::bind(handle, config).await?;
        let (groups, always, reassembly) =
            (Groups::default(), BTreeSet::new(), Reassembly::default());
        let (bound, carries) = (true, false);
        Ok(Self { address, plain, resolve, groups, always, side, reassembly, bound, carries, tap })
    }

    fn port_is(&mut self, shell: &mut impl Services, port: Option<&Port>) -> bool {
        let carriage = port.and_then(|port| V::carriage(port, self.plain));
        if let Some((mtu, under)) = carriage {
            shell.mtu(usize::try_from(mtu).unwrap_or(usize::MAX));
            self.side.carry_under(under);
        } else {
            tracing::warn!("{}: the network does not carry this interface", self.address);
        }
        self.carries = carriage.is_some();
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
                    if let Err(refused) = self.side.send(to, via, packet) {
                        shell.count(refusal::<V>(refused));
                    }
                }
                resolve::Action::Unreachable(error) => shell.unreachable(error.as_deref()).await,
                resolve::Action::Drop => shell.count(Why::Unsent),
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

    async fn compressed(
        &mut self,
        shell: &mut impl Services,
        source: Address,
        destination: Destination,
        frame: &[u8],
    ) {
        let whole = self.reassembly.heard(shell.now(), frame, source, destination);
        shell.count_packets(Why::Lost, self.reassembly.take_dropped());
        match whole {
            Ok(Some(packet)) => {
                let everyone = arngll::everyone(destination);
                self.heard_payload(shell, V::classify(source, everyone, packet.into())).await;
            }
            Ok(None) => {}
            Err(_) => shell.count(Why::Unreadable),
        }
    }

    async fn heard_payload(&mut self, shell: &mut impl Services, heard: Heard<V>) {
        match heard {
            Heard::Packet { from, everyone, packet } => {
                self.packet_heard(shell, (from, everyone), packet).await;
            }
            Heard::Neighbor { heard, from, everyone, payload } => {
                self.neighbor_heard(shell, heard, (from, everyone), &payload).await;
            }
            _ => shell.count(Why::Unreadable),
        }
    }

    async fn packet_heard(
        &mut self,
        shell: &mut impl Services,
        (from, everyone): (Address, bool),
        packet: Bytes,
    ) {
        let written = match &mut self.tap {
            Some(tap) => tap_frame::<V>(tap, from, everyone, &packet).map(Bytes::from),
            None => V::for_tun(packet),
        };
        match written {
            Some(written) => shell.write(&written).await,
            None => shell.count(Why::Unreadable),
        }
    }

    async fn neighbor_heard(
        &mut self,
        shell: &mut impl Services,
        heard: resolve::Heard<V, Address>,
        (from, everyone): (Address, bool),
        payload: &[u8],
    ) {
        let Some(tap) = &mut self.tap else { return self.neighbor(shell, heard).await };
        match V::neighbor_frame(tap, from, everyone, payload) {
            Some(frame) => shell.write(&frame).await,
            None => shell.count(Why::Unreadable),
        }
    }

    async fn joined(&mut self, packet: &[u8]) {
        if self.groups.heard(&V::memberships(packet)) {
            self.named().await;
        }
    }

    async fn framed_packet(
        &mut self,
        shell: &mut impl Services,
        destination: ethernet::Address,
        payload: &[u8],
    ) {
        let Some(tap) = &self.tap else { return };
        let Some(packet) = V::from_tap(&tap.stations, payload) else {
            return shell.count(Why::Unreadable);
        };
        let (bound, to) = (tap.stations.bound(destination), V::destination(&packet));
        let Some(to) = to else { return shell.count(V::NOT) };
        self.joined(&packet).await;
        let sent = match bound {
            Bound::Station(station) => self.side.send(station, to, packet),
            Bound::Everyone if V::grouped(to) => self.side.multicast(to, packet),
            Bound::Everyone => self.side.broadcast(packet),
            Bound::Nobody => return shell.count(Why::Unrouted),
        };
        if let Err(refused) = sent {
            shell.count(refusal::<V>(refused));
        }
    }

    async fn rebound(&mut self, shell: &mut impl Services, now: bool, was: bool) -> bool {
        self.bound = now;
        if !now {
            let waiting = self.resolve.forget_waiting();
            self.act(shell, waiting).await;
        }
        self.carrier(shell, None, was)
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
        [self.resolve.deadline(), self.reassembly.deadline()].into_iter().flatten().min()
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
            return shell.count(Why::NeighborDiscovery);
        }
        self.joined(&packet).await;
        let sent = if V::grouped(destination) {
            self.side.multicast(destination, packet)
        } else if V::flooded(destination, &ours) {
            self.side.broadcast(packet)
        } else {
            return self.unicast(shell, destination, &ours, packet).await;
        };
        if let Err(refused) = sent {
            shell.count(refusal::<V>(refused));
        }
    }

    async fn heard(&mut self, shell: &mut impl Services, heard: Heard<V>, bound: bool) -> bool {
        match heard {
            heard @ (Heard::Packet { .. } | Heard::Neighbor { .. }) => {
                self.heard_payload(shell, heard).await;
            }
            Heard::Compressed { source, destination, frame } => {
                self.compressed(shell, source, destination, &frame).await;
            }
            Heard::Unacknowledged { to, via, packet } => {
                self.unacknowledged(shell, to, via, packet).await;
            }
            Heard::TooLong { to, via, packet, largest } => {
                match (shell.too_long(via, &packet, largest), to) {
                    (Some(Instead::Fragments(fragments)), _) => {
                        self.side.send_fragments(to, via, packet, fragments);
                    }
                    (Some(Instead::Answer(answer)), Destination::Station(from)) => {
                        self.packet_heard(shell, (from, false), answer.into()).await;
                    }
                    (Some(Instead::Answer(_)) | None, _) => {}
                }
            }
            Heard::PortChanged(port) => return self.carrier(shell, Some(&port), bound),
            Heard::Bound(now) => return self.rebound(shell, now, bound).await,
            other => missed(shell, &other),
        }
        bound
    }

    async fn framed(&mut self, shell: &mut impl Services, bytes: Bytes) {
        let Some(frame) = Frame::read(&bytes) else { return shell.count(Why::Unreadable) };
        let Some(tap) = &self.tap else { return };
        if frame.kind == Kind::Arp {
            if let Err(why) = V::arp_frame(&self.side, &tap.stations, &frame) {
                shell.count(why);
            }
        } else if frame.kind == V::KIND {
            self.framed_packet(shell, frame.destination, frame.payload).await;
        } else {
            shell.count(V::NOT);
        }
    }

    async fn tick(&mut self, shell: &mut impl Services) {
        self.reassembly.tick(shell.now());
        shell.count_packets(Why::Lost, self.reassembly.take_dropped());
        let ours = shell.addresses().await.unwrap_or_default();
        let actions = self.resolve.tick(shell.now(), &addresses(&ours));
        self.act(shell, actions).await;
    }
}

fn refusal<V: Family>(refused: Refused) -> Why {
    match refused {
        Refused::NotCarried => V::NOT,
        Refused::TooLong => Why::TooLong,
    }
}

fn missed<V: Family>(shell: &mut impl Services, heard: &Heard<V>) {
    match heard {
        Heard::Unreadable => shell.count(Why::Unreadable),
        Heard::Lost(packets) => shell.count_packets(Why::Lost, *packets),
        Heard::Refused(refused) => shell.count(refusal::<V>(*refused)),
        _ => shell.count(Why::Unsent),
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

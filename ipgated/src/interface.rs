// SPDX-License-Identifier: ISC

use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::time::{Duration, Instant};

use bytes::Bytes;
use opentelemetry::KeyValue;
use opentelemetry::metrics::Counter;
use tokio::sync::{mpsc, oneshot};
use tonic::transport::Channel;
use urf::interface::Name;
use urf::retry::Backoff;

use crate::config;
use crate::device::{Device, Mtu};
use crate::fib::{self, Change, Fib};
use crate::ip::fragment::{self, Uncut};

mod arngll;
mod ax25;
mod hosts;
mod netrom;
mod rose;

const FIRST_RETRY: Duration = Duration::from_millis(100);
const LONGEST_RETRY: Duration = Duration::from_secs(30);
const COMMANDS: usize = 4;

const IPV6_MTU: usize = 1280;

pub(crate) trait Clock {
    fn now(&self) -> Instant;
    fn sleep_until(&self, deadline: Instant) -> impl Future<Output = ()> + Send;
}

pub(crate) struct Tokio;

impl Clock for Tokio {
    fn now(&self) -> Instant {
        Instant::now()
    }

    async fn sleep_until(&self, deadline: Instant) {
        tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)).await;
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Counts {
    pub(crate) not_ipv4: u64,
    pub(crate) not_ipv6: u64,
    pub(crate) unsent: u64,
    pub(crate) too_long: u64,
    pub(crate) unreadable: u64,
    pub(crate) lost: u64,
    pub(crate) unreachable: u64,
    pub(crate) unrouted: u64,
    pub(crate) no_broadcast: u64,
    pub(crate) detached: u64,
    pub(crate) unwritten: u64,
    pub(crate) neighbor_discovery: u64,
    pub(crate) fragmented: u64,
}

#[derive(Debug, Clone, Copy)]
enum Why {
    NotIpv4,
    NotIpv6,
    Unsent,
    TooLong,
    Unreadable,
    Lost,
    Unreachable,
    Unrouted,
    NoBroadcast,
    Detached,
    Unwritten,
    NeighborDiscovery,
}

impl Counts {
    fn count(&mut self, why: Why, packets: u64) -> &'static str {
        let (counter, reason) = match why {
            Why::NotIpv4 => (&mut self.not_ipv4, "not_ipv4"),
            Why::NotIpv6 => (&mut self.not_ipv6, "not_ipv6"),
            Why::Unsent => (&mut self.unsent, "unsent"),
            Why::TooLong => (&mut self.too_long, "too_long"),
            Why::Unreadable => (&mut self.unreadable, "unreadable"),
            Why::Lost => (&mut self.lost, "lost"),
            Why::Unreachable => (&mut self.unreachable, "unreachable"),
            Why::Unrouted => (&mut self.unrouted, "unrouted"),
            Why::NoBroadcast => (&mut self.no_broadcast, "no_broadcast"),
            Why::Detached => (&mut self.detached, "detached"),
            Why::Unwritten => (&mut self.unwritten, "unwritten"),
            Why::NeighborDiscovery => (&mut self.neighbor_discovery, "neighbor_discovery"),
        };
        *counter += packets;
        reason
    }
}

enum Command {
    Counts(oneshot::Sender<Counts>),
}

pub(crate) struct Handle(mpsc::Sender<Command>);

impl Handle {
    pub(crate) async fn counts(&self) -> Option<Counts> {
        let (reply, counts) = oneshot::channel();
        self.0.send(Command::Counts(reply)).await.ok()?;
        counts.await.ok()
    }
}

pub(crate) struct Parts<D, K, C, T> {
    pub(crate) device: D,
    pub(crate) kernel: K,
    pub(crate) changes: C,
    pub(crate) clock: T,
}

struct Shell<D, K, C, T> {
    name: Name,
    device: D,
    fib: Fib<K>,
    changes: Option<C>,
    clock: T,
    counts: Counts,
    dropped: Counter<u64>,
    fragmented: Counter<u64>,
    commands: mpsc::Receiver<Command>,
    link_local: Option<Ipv6Addr>,
    tap: bool,
    fits: bool,
}

enum Instead {
    Answer(Vec<u8>),
    Fragments(Vec<Bytes>),
}

trait Services: Send {
    fn now(&self) -> Instant;
    fn count_packets(&mut self, why: Why, packets: u64);
    fn count(&mut self, why: Why) {
        self.count_packets(why, 1);
    }
    fn write(&mut self, packet: &[u8]) -> impl Future<Output = ()> + Send;
    fn unreachable(&mut self, error: Option<&[u8]>) -> impl Future<Output = ()> + Send;
    fn count_fragmented(&mut self);
    fn too_long<V: Version>(
        &mut self,
        via: Option<V>,
        packet: &[u8],
        largest: usize,
    ) -> Option<Instead> {
        let instead = V::too_long(via, packet, largest);
        match instead {
            Some(Instead::Fragments(_)) => self.count_fragmented(),
            Some(Instead::Answer(_)) | None => self.count(Why::TooLong),
        }
        instead
    }
    fn addresses(&mut self) -> impl Future<Output = Option<Vec<fib::Address>>> + Send;
    fn next_hop<V: Version>(&mut self, destination: V) -> impl Future<Output = Option<V>> + Send;
    fn mtu(&mut self, largest: usize);
}

trait Version: Copy + Send + Sync + Into<IpAddr> {
    const NOT: Why;
    const FAMILY: fib::Family;

    fn destination(packet: &[u8]) -> Option<Self>;
    fn of(address: IpAddr) -> Option<Self>;
    fn too_long(via: Option<Self>, packet: &[u8], largest: usize) -> Option<Instead>;
}

impl Version for Ipv4Addr {
    const NOT: Why = Why::NotIpv4;
    const FAMILY: fib::Family = fib::Family::Ipv4;

    fn destination(packet: &[u8]) -> Option<Self> {
        urf::ip::parse(packet).ok().map(|header| header.dst)
    }

    fn of(address: IpAddr) -> Option<Self> {
        match address {
            IpAddr::V4(address) => Some(address),
            IpAddr::V6(_) => None,
        }
    }

    fn too_long(via: Option<Self>, packet: &[u8], largest: usize) -> Option<Instead> {
        match fragment::cut(packet, largest) {
            Ok(fragments) => Some(Instead::Fragments(fragments)),
            Err(Uncut::MayNot) => {
                crate::ip::fragmentation_needed(via?, packet, largest).map(Instead::Answer)
            }
            Err(Uncut::Cannot) => None,
        }
    }
}

impl Version for Ipv6Addr {
    const NOT: Why = Why::NotIpv6;
    const FAMILY: fib::Family = fib::Family::Ipv6;

    fn destination(packet: &[u8]) -> Option<Self> {
        crate::ip::ipv6::parse(packet).ok().map(|packet| packet.dst)
    }

    fn of(address: IpAddr) -> Option<Self> {
        match address {
            IpAddr::V6(address) => Some(address),
            IpAddr::V4(_) => None,
        }
    }

    fn too_long(via: Option<Self>, packet: &[u8], largest: usize) -> Option<Instead> {
        crate::ip::ipv6::packet_too_big(via?, packet, largest).map(Instead::Answer)
    }
}

trait Carry: Send {
    type Heard: Send;
    type Version: Version;

    fn next(&mut self) -> impl Future<Output = Option<Self::Heard>> + Send;
    fn deadline(&self) -> Option<Instant>;
    fn attached(&mut self, shell: &mut impl Services) -> impl Future<Output = bool> + Send;
    fn outbound(
        &mut self,
        shell: &mut impl Services,
        destination: Self::Version,
        ours: Vec<fib::Address>,
        packet: Bytes,
    ) -> impl Future<Output = ()> + Send;
    fn heard(
        &mut self,
        shell: &mut impl Services,
        heard: Self::Heard,
        bound: bool,
    ) -> impl Future<Output = bool> + Send;
    fn tick(&mut self, shell: &mut impl Services) -> impl Future<Output = ()> + Send;

    fn addresses_changed(&mut self, _shell: &mut impl Services) -> impl Future<Output = ()> + Send {
        async {}
    }

    fn framed(
        &mut self,
        shell: &mut impl Services,
        _frame: Bytes,
    ) -> impl Future<Output = ()> + Send {
        shell.count(Why::Unreadable);
        async {}
    }
}

pub(crate) fn start<D, K, C, T>(
    interface: config::Interface,
    channel: Channel,
    parts: Parts<D, K, C, T>,
) -> Handle
where
    D: Device + Send + Sync + 'static,
    K: fib::Kernel + Send + Sync + 'static,
    C: fib::Changes + Send + 'static,
    T: Clock + Send + Sync + 'static,
{
    let (commands, received) = mpsc::channel(COMMANDS);
    let meter = opentelemetry::global::meter("ipgated");
    let dropped = meter
        .u64_counter("ipgated.packets.dropped")
        .with_description("Packets an interface dropped, by reason")
        .build();
    let fragmented = meter
        .u64_counter("ipgated.packets.fragmented")
        .with_description("IPv4 packets an interface cut into fragments")
        .build();
    let shell = Shell {
        name: interface.name,
        device: parts.device,
        fib: Fib::new(parts.kernel),
        changes: Some(parts.changes),
        clock: parts.clock,
        counts: Counts::default(),
        dropped,
        fragmented,
        commands: received,
        link_local: None,
        tap: interface.tap,
        fits: true,
    };
    tokio::spawn(shell.run(interface.link, channel));
    Handle(commands)
}

async fn until<T: Clock>(clock: &T, deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => clock.sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

async fn next_change<C: fib::Changes>(changes: &mut Option<C>) -> Option<Change> {
    match changes {
        Some(changes) => changes.next().await,
        None => std::future::pending().await,
    }
}

fn addresses<V: Version>(ours: &[fib::Address]) -> Vec<V> {
    ours.iter().filter_map(|ours| V::of(ours.address)).collect()
}

impl<D, K, C, T> Shell<D, K, C, T>
where
    D: Device + Send + Sync,
    K: fib::Kernel + Send + Sync,
    C: fib::Changes + Send,
    T: Clock + Send + Sync,
{
    async fn run(mut self, link: config::Link, channel: Channel) {
        self.carrier(false);
        let attaching = urf::packet::Handle::attach(channel);
        let handle = tokio::select! {
            handle = attaching => handle,
            () = self.detached() => return,
        };
        match link {
            config::Link::Ax25(config) => {
                let tap = self.tap;
                self.bound(|| ax25::Ax25::bind(handle.clone(), config.clone(), tap)).await;
            }
            config::Link::Netrom(config) => {
                let tap = self.tap;
                self.bound(|| netrom::Netrom::bind(handle.clone(), config.clone(), tap)).await;
            }
            config::Link::Rose(config) => {
                let tap = self.tap;
                self.bound(|| rose::Rose::bind(handle.clone(), config.clone(), tap)).await;
            }
            config::Link::Arngll(config) => self.arngll(handle, config).await,
        }
    }

    async fn bound<L, F>(&mut self, bind: impl Fn() -> F)
    where
        L: Carry,
        F: Future<Output = Result<L, urf::packet::Error>>,
    {
        self.pace_neighbors(L::Version::FAMILY).await;
        if let Some(mut carrying) = self.retrying(bind).await {
            self.carry(&mut carrying).await;
        }
    }

    async fn retrying<S, F>(&mut self, bind: impl Fn() -> F) -> Option<S>
    where
        F: Future<Output = Result<S, urf::packet::Error>>,
    {
        let mut backoff = Backoff::doubling(FIRST_RETRY, LONGEST_RETRY);
        loop {
            match bind().await {
                Ok(bound) => return Some(bound),
                Err(why) => tracing::warn!("{}: packetd will not bind it: {why}", self.name),
            }
            tokio::select! {
                () = tokio::time::sleep(backoff.wait()) => {}
                () = self.detached() => return None,
            }
        }
    }

    async fn detached(&mut self) {
        loop {
            tokio::select! {
                command = self.commands.recv() => match command {
                    Some(command) => self.command(command),
                    None => return,
                },
                read = self.device.read() => match read {
                    Ok(_) => self.count(Why::Detached),
                    Err(why) => return self.failed(&why),
                },
            }
        }
    }

    async fn carry<L: Carry>(&mut self, carrying: &mut L) {
        let mut bound = carrying.attached(self).await;
        let mut carries = bound && self.fits;
        self.carrier(carries);
        loop {
            let deadline = carrying.deadline();
            tokio::select! {
                read = self.device.read() => match read {
                    Ok(packet) if carries => self.on_device(carrying, packet).await,
                    Ok(_) => self.count(Why::Detached),
                    Err(why) => return self.failed(&why),
                },
                heard = carrying.next() => match heard {
                    Some(heard) => {
                        bound = carrying.heard(self, heard, bound).await;
                        let now = bound && self.fits;
                        if now != carries {
                            self.carrier(now);
                            carries = now;
                        }
                    }
                    None => return tracing::error!("{}: its endpoints have ended", self.name),
                },
                () = until(&self.clock, deadline) => carrying.tick(self).await,
                change = next_change(&mut self.changes) => self.on_change(carrying, change).await,
                command = self.commands.recv() => match command {
                    Some(command) => self.command(command),
                    None => return,
                },
            }
        }
    }

    async fn on_device<L: Carry>(&mut self, carrying: &mut L, packet: Bytes) {
        if self.tap {
            return carrying.framed(self, packet).await;
        }
        self.outbound(carrying, packet).await;
    }

    async fn outbound<L: Carry>(&mut self, carrying: &mut L, packet: Bytes) {
        let Some(destination) = L::Version::destination(&packet) else {
            return self.count(L::Version::NOT);
        };
        let Some(ours) = self.addresses().await else { return self.count(Why::Unrouted) };
        carrying.outbound(self, destination, ours, packet).await;
    }

    fn changed(&mut self, change: Option<Change>) {
        if let Some(change) = change {
            return self.fib.changed(change);
        }
        tracing::warn!("{}: the kernel no longer says when routes change", self.name);
        self.changes = None;
        self.fib.changed(Change::Routes);
        self.fib.changed(Change::Addresses);
    }

    async fn arngll(&mut self, handle: urf::packet::Handle, config: config::Arngll) {
        let config::Family::Ipv6 { identifier, .. } = config.family else {
            let tap = self.tap;
            let bind = || arngll::Arngll::<Ipv4Addr>::bind(handle.clone(), config.clone(), tap);
            return self.bound(bind).await;
        };
        self.mtu(IPV6_MTU);
        let link_local = crate::resolve::link_local(identifier);
        self.link_local = Some(link_local);
        self.own_link_local(link_local).await;
        let tap = self.tap;
        self.bound(|| arngll::Arngll::<Ipv6Addr>::bind(handle.clone(), config.clone(), tap)).await;
    }

    async fn on_change<L: Carry>(&mut self, carrying: &mut L, change: Option<Change>) {
        let readdressed = change.is_none_or(|change| change == Change::Addresses);
        self.changed(change);
        if !readdressed {
            return;
        }
        if let Some(link_local) = self.link_local {
            self.own_link_local(link_local).await;
        }
        carrying.addresses_changed(self).await;
    }

    async fn pace_neighbors(&mut self, family: fib::Family) {
        if !self.tap {
            return;
        }
        if let Err(why) = self.fib.pace_neighbors(family).await {
            tracing::warn!("{}: setting the device's neighbor times: {why}", self.name);
        }
    }

    async fn own_link_local(&mut self, address: Ipv6Addr) {
        if let Err(why) = self.fib.own_link_local(address).await {
            tracing::warn!("{}: giving the device {address}: {why}", self.name);
        }
    }

    fn command(&self, command: Command) {
        match command {
            Command::Counts(reply) => drop(reply.send(self.counts)),
        }
    }

    fn carrier(&self, on: bool) {
        if let Err(why) = self.device.set_carrier(on) {
            tracing::warn!("{}: setting the carrier: {why}", self.name);
        }
    }

    fn failed(&self, why: &std::io::Error) {
        tracing::error!("{}: the device failed: {why}", self.name);
    }
}

impl<D, K, C, T> Services for Shell<D, K, C, T>
where
    D: Device + Send + Sync,
    K: fib::Kernel + Send + Sync,
    C: fib::Changes + Send,
    T: Clock + Send + Sync,
{
    fn now(&self) -> Instant {
        self.clock.now()
    }

    async fn next_hop<V: Version>(&mut self, destination: V) -> Option<V> {
        let destination = destination.into();
        let next_hop = self.fib.next_hop(destination).await;
        next_hop
            .inspect_err(|why| {
                tracing::warn!("{}: no next hop for {destination}: {why}", self.name)
            })
            .ok()
            .and_then(V::of)
    }

    async fn addresses(&mut self) -> Option<Vec<fib::Address>> {
        self.fib
            .addresses()
            .await
            .inspect_err(|why| tracing::warn!("{}: the device's addresses: {why}", self.name))
            .ok()
    }

    fn count_packets(&mut self, why: Why, packets: u64) {
        let reason = self.counts.count(why, packets);
        let labels =
            [KeyValue::new("interface", self.name.to_string()), KeyValue::new("reason", reason)];
        self.dropped.add(packets, &labels);
    }

    fn count_fragmented(&mut self) {
        self.counts.fragmented += 1;
        self.fragmented.add(1, &[KeyValue::new("interface", self.name.to_string())]);
    }

    async fn unreachable(&mut self, error: Option<&[u8]>) {
        self.count(Why::Unreachable);
        if let Some(error) = error.filter(|_| !self.tap) {
            self.write(error).await;
        }
    }

    async fn write(&mut self, packet: &[u8]) {
        if let Err(why) = self.device.write(packet).await {
            tracing::warn!("{}: writing to the device: {why}", self.name);
            self.count(Why::Unwritten);
        }
    }

    fn mtu(&mut self, largest: usize) {
        let mtu = Mtu::new(u16::try_from(largest).unwrap_or(u16::MAX));
        self.fits = mtu.is_some();
        let Some(mtu) = mtu else {
            return tracing::error!(
                "{}: no carrier: it can carry packets of {largest} octets, and IPv4 needs {}",
                self.name,
                Mtu::LEAST
            );
        };
        if let Err(why) = self.device.set_mtu(mtu) {
            tracing::warn!("{}: setting the MTU to {largest}: {why}", self.name);
        }
    }
}

#[cfg(test)]
mod tests;

// SPDX-License-Identifier: ISC

use std::future::Future;
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use bytes::Bytes;
use opentelemetry::KeyValue;
use opentelemetry::metrics::Counter;
use tokio::sync::{mpsc, oneshot};
use tonic::transport::Channel;
use urf::retry::Backoff;
use urf::wire::link::Port;

use crate::ax25::circuits::{self, Circuits};
use crate::ax25::{Dropped, Heard, Side};
use crate::config::{self, Mode, Name};
use crate::device::{Device, Mtu};
use crate::fib::{self, Change, Fib};
use crate::resolve::{Action, Resolve};

const FIRST_RETRY: Duration = Duration::from_millis(100);
const LONGEST_RETRY: Duration = Duration::from_secs(30);
const COMMANDS: usize = 4;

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
    pub(crate) unsent: u64,
    pub(crate) too_long: u64,
    pub(crate) unreadable: u64,
    pub(crate) lost: u64,
    pub(crate) unreachable: u64,
    pub(crate) unrouted: u64,
    pub(crate) detached: u64,
}

#[derive(Debug, Clone, Copy)]
enum Why {
    Side(Dropped),
    Unreadable,
    Lost,
    Unreachable,
    Unrouted,
    Detached,
}

impl Counts {
    fn count(&mut self, why: Why) -> &'static str {
        let (counter, reason) = match why {
            Why::Side(Dropped::NotIpv4) => (&mut self.not_ipv4, "not_ipv4"),
            Why::Side(Dropped::Unsent) => (&mut self.unsent, "unsent"),
            Why::Side(Dropped::TooLong) => (&mut self.too_long, "too_long"),
            Why::Unreadable => (&mut self.unreadable, "unreadable"),
            Why::Lost => (&mut self.lost, "lost"),
            Why::Unreachable => (&mut self.unreachable, "unreachable"),
            Why::Unrouted => (&mut self.unrouted, "unrouted"),
            Why::Detached => (&mut self.detached, "detached"),
        };
        *counter += 1;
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

struct Interface<D, K, C, T> {
    name: Name,
    port: urf::types::port::Name,
    ax25: config::Ax25,
    channel: Channel,
    device: D,
    fib: Fib<K>,
    changes: Option<C>,
    clock: T,
    resolve: Resolve,
    circuits: Circuits,
    counts: Counts,
    dropped: Counter<u64>,
    commands: mpsc::Receiver<Command>,
}

pub(crate) fn start<D, K, C, T>(
    config: config::Interface,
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
    let config::Link::Ax25(ax25) = config.link;
    let dropped = opentelemetry::global::meter("ipgated")
        .u64_counter("ipgated.packets.dropped")
        .with_description("Packets an interface dropped, by reason")
        .build();
    let interface = Interface {
        name: config.name,
        port: config.port,
        resolve: Resolve::new(ax25.id, ax25.arp.clone()),
        circuits: Circuits::default(),
        ax25,
        channel,
        device: parts.device,
        fib: Fib::new(parts.kernel),
        changes: Some(parts.changes),
        clock: parts.clock,
        counts: Counts::default(),
        dropped,
        commands: received,
    };
    tokio::spawn(interface.run());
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

fn addresses(ours: &[fib::Address]) -> Vec<Ipv4Addr> {
    ours.iter().map(|ours| ours.address).collect()
}

impl<D, K, C, T> Interface<D, K, C, T>
where
    D: Device + Send + Sync,
    K: fib::Kernel + Send + Sync,
    C: fib::Changes + Send,
    T: Clock + Send + Sync,
{
    async fn run(mut self) {
        self.carrier(false);
        let attaching = urf::packet::Handle::attach(self.channel.clone());
        let handle = tokio::select! {
            handle = attaching => handle,
            () = self.detached() => return,
        };
        let Some(mut side) = self.bind(handle).await else { return };
        let port = side.port().await;
        self.mtu(port.as_ref());
        self.carrier(true);
        self.serve(&mut side).await;
    }

    async fn bind(&mut self, handle: urf::packet::Handle) -> Option<Side> {
        let mut backoff = Backoff::doubling(FIRST_RETRY, LONGEST_RETRY);
        loop {
            match Side::bind(handle.clone(), self.port.clone(), self.ax25.clone()).await {
                Ok(side) => return Some(side),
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

    async fn serve(&mut self, side: &mut Side) {
        let mut bound = true;
        loop {
            let deadline = [self.resolve.deadline(), self.circuits.deadline()];
            let deadline = deadline.into_iter().flatten().min();
            tokio::select! {
                read = self.device.read() => match read {
                    Ok(packet) if bound => self.outbound(side, packet).await,
                    Ok(_) => self.count(Why::Detached),
                    Err(why) => return self.failed(&why),
                },
                heard = side.next() => match heard {
                    Some(Heard::Bound(now)) if now != bound => bound = self.rebound(side, now).await,
                    Some(heard) => self.heard(side, heard).await,
                    None => return tracing::error!("{}: its endpoints have ended", self.name),
                },
                () = until(&self.clock, deadline) => self.tick(side).await,
                change = next_change(&mut self.changes) => self.changed(change),
                command = self.commands.recv() => match command {
                    Some(command) => self.command(command),
                    None => return,
                },
            }
        }
    }

    async fn rebound(&mut self, side: &mut Side, bound: bool) -> bool {
        if bound {
            let port = side.port().await;
            self.mtu(port.as_ref());
        } else {
            self.resolve.forget_waiting();
            self.circuits.lost();
            side.lose_circuits();
        }
        self.carrier(bound);
        bound
    }

    async fn outbound(&mut self, side: &mut Side, packet: Bytes) {
        let Ok(header) = urf::codec::ip::parse(&packet) else {
            return self.count(Why::Side(Dropped::NotIpv4));
        };
        let Some(ours) = self.addresses().await else { return self.count(Why::Unrouted) };
        if fib::broadcast(header.dst, &ours) {
            let sent = side.broadcast(packet).await;
            return self.sent(sent);
        }
        let next_hop = match self.fib.next_hop(header.dst).await {
            Ok(next_hop) => next_hop,
            Err(why) => {
                tracing::warn!("{}: no next hop for {}: {why}", self.name, header.dst);
                return self.count(Why::Unrouted);
            }
        };
        let now = self.clock.now();
        let actions = self.resolve.packet(now, &addresses(&ours), next_hop, packet);
        self.act(side, actions).await;
    }

    async fn heard(&mut self, side: &mut Side, heard: Heard) {
        let now = self.clock.now();
        let steered = match heard {
            Heard::Connected(to) => self.circuits.connected(now, to),
            Heard::Answered(from) => self.circuits.answered(now, from),
            Heard::Failed(to) => {
                let ours = self.addresses().await.unwrap_or_default();
                self.circuits.failed(now, &addresses(&ours), to)
            }
            Heard::Closed(to) => self.circuits.closed(to),
            Heard::Carried { from, packet } => {
                self.circuits.carried(now, from);
                self.write(&packet).await;
                Vec::new()
            }
            heard => return self.heard_unconnected(side, heard).await,
        };
        self.steer(side, steered).await;
    }

    async fn heard_unconnected(&mut self, side: &mut Side, heard: Heard) {
        match heard {
            Heard::Packet(packet) => self.write(&packet).await,
            Heard::Arp(arp) => {
                let ours = self.addresses().await.unwrap_or_default();
                let actions = self.resolve.heard(self.clock.now(), &addresses(&ours), arp);
                self.act(side, actions).await;
            }
            Heard::Unreadable => self.count(Why::Unreadable),
            Heard::PortChanged(port) => self.mtu(Some(&port)),
            Heard::Lost(_) => self.count(Why::Lost),
            Heard::Bound(_)
            | Heard::Connected(_)
            | Heard::Answered(_)
            | Heard::Failed(_)
            | Heard::Closed(_)
            | Heard::Carried { .. } => {}
        }
    }

    async fn tick(&mut self, side: &mut Side) {
        let now = self.clock.now();
        let ours = self.addresses().await.unwrap_or_default();
        let actions = self.resolve.tick(now, &addresses(&ours));
        self.act(side, actions).await;
        let idle = self.circuits.tick(now);
        self.steer(side, idle).await;
    }

    async fn act(&mut self, side: &mut Side, actions: Vec<Action>) {
        for action in actions {
            let sent = match action {
                Action::Ask(request) => side.ask(request).await,
                Action::Answer { to, arp } => side.answer(to, arp).await,
                Action::Send { to, packet } if self.ax25.mode_to(to) == Mode::Vc => {
                    self.on_circuit(side, to, packet).await;
                    Ok(())
                }
                Action::Send { to, packet } => side.send(to, packet).await,
                Action::Write(unreachable) => {
                    self.count(Why::Unreachable);
                    self.write(&unreachable).await;
                    Ok(())
                }
            };
            self.sent(sent);
        }
    }

    async fn on_circuit(&mut self, side: &mut Side, to: urf::types::station::Id, packet: Bytes) {
        let ours = self.addresses().await.unwrap_or_default();
        let steered = self.circuits.packet(self.clock.now(), &addresses(&ours), to, packet);
        self.steer(side, steered).await;
    }

    async fn steer(&mut self, side: &mut Side, actions: Vec<circuits::Action>) {
        for action in actions {
            match action {
                circuits::Action::Connect(to) => side.connect(to),
                circuits::Action::Send { to, packet } => {
                    let sent = side.write(to, packet);
                    self.sent(sent);
                }
                circuits::Action::Disconnect(to) => side.disconnect(to),
                circuits::Action::Write(unreachable) => {
                    self.count(Why::Unreachable);
                    self.write(&unreachable).await;
                }
            }
        }
    }

    async fn addresses(&mut self) -> Option<Vec<fib::Address>> {
        self.fib
            .addresses()
            .await
            .inspect_err(|why| tracing::warn!("{}: the device's addresses: {why}", self.name))
            .ok()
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

    fn command(&self, command: Command) {
        match command {
            Command::Counts(reply) => drop(reply.send(self.counts)),
        }
    }

    fn sent(&mut self, sent: Result<(), Dropped>) {
        if let Err(dropped) = sent {
            self.count(Why::Side(dropped));
        }
    }

    fn count(&mut self, why: Why) {
        let reason = self.counts.count(why);
        let labels =
            [KeyValue::new("interface", self.name.to_string()), KeyValue::new("reason", reason)];
        self.dropped.add(1, &labels);
    }

    async fn write(&mut self, packet: &[u8]) {
        if let Err(why) = self.device.write(packet).await {
            tracing::warn!("{}: writing to the device: {why}", self.name);
        }
    }

    fn mtu(&self, port: Option<&Port>) {
        let Some(port) = port else {
            return tracing::warn!("{}: packetd does not describe port {}", self.name, self.port);
        };
        let largest = u16::try_from(port.largest_frame).unwrap_or(u16::MAX);
        let Some(mtu) = Mtu::new(largest) else {
            return tracing::warn!(
                "{}: port {} carries {largest} octets, fewer than IPv4's {}",
                self.name,
                self.port,
                Mtu::LEAST
            );
        };
        if let Err(why) = self.device.set_mtu(mtu) {
            tracing::warn!("{}: setting the MTU to {largest}: {why}", self.name);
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

#[cfg(test)]
mod tests;

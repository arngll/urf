// SPDX-License-Identifier: ISC

use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::time::{Duration, Instant};

use bytes::Bytes;
use protocol::flexnet::discovery::{Discovery, Found, Sender};
use protocol::flexnet::peer::{Caller, Effects, LinkRequest, News, Peer, Role, Tick};
use protocol::flexnet::polls::{Poll, Polls};
use protocol::flexnet::routes::{self, Table};
use protocol::flexnet::through::{MAX_UI_INFO, Onward, Passing};
use protocol::netrom::routing::Via;
use tokio::sync::oneshot;
use tracing::{debug, info};
use urf::ax25::codec::{Frame, Ui};
use urf::ax25::wire::Path;
use urf::flexnet::codec::{FLXNET, Message, Ticks};
use urf::flexnet::{Addresses, Rules};
use urf::station;
use urf_protocol::ax25::Pid;

use crate::api::route::Way;
use crate::identity::{FlexnetNode, Neighbor};
use crate::neighbor::{Links, NeighborLink, Polled};
use crate::port;
use crate::served::{self, Picked};
use crate::session;
use crate::switch::{
    self, Calling, CameUp, FromLink, LinkKey, Owner, PassingFrame, Tapped, Unlinked,
};

mod through;

use through::{FarEnd, Joined, Unanswered};

const TICK: Duration = Duration::from_millis(100);

#[derive(Clone)]
pub(crate) struct Handle {
    node: Addresses,
    commands: crossbeam_channel::Sender<Command>,
}

pub(crate) enum Command {
    Report(Report),
    Neighbors(Vec<Neighbor>),
    Quiesce(crossbeam_channel::Sender<()>),
    Shutdown,
}

pub(crate) enum Report {
    Resolve(station::Id, oneshot::Sender<Option<Reached>>),
    Destinations(oneshot::Sender<Vec<Destination>>),
    Links(oneshot::Sender<Vec<NeighborLink>>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Destination {
    pub(crate) addresses: Addresses,
    pub(crate) cost: NonZeroU32,
    pub(crate) via: Via<port::Num>,
    pub(crate) held_down: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reached {
    Directly(Via<port::Num>),
    Through(Via<port::Num>),
}

impl Reached {
    pub(crate) fn neighbor(self) -> Via<port::Num> {
        match self {
            Self::Directly(neighbor) | Self::Through(neighbor) => neighbor,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NoFlexnet;

impl Handle {
    pub(crate) fn node(&self) -> Addresses {
        self.node
    }

    pub(crate) async fn resolve(&self, address: station::Id) -> Result<Option<Reached>, NoFlexnet> {
        let report = |reply| Command::Report(Report::Resolve(address, reply));
        served::ask(&self.commands, report).await.ok_or(NoFlexnet)
    }

    pub(crate) async fn destinations(&self) -> Result<Vec<Destination>, NoFlexnet> {
        let report = |reply| Command::Report(Report::Destinations(reply));
        served::ask(&self.commands, report).await.ok_or(NoFlexnet)
    }

    pub(crate) async fn links(&self) -> Result<Vec<NeighborLink>, NoFlexnet> {
        let report = |reply| Command::Report(Report::Links(reply));
        served::ask(&self.commands, report).await.ok_or(NoFlexnet)
    }

    pub(crate) fn neighbors_are(&self, neighbors: Vec<Neighbor>) {
        let _ = self.commands.send(Command::Neighbors(neighbors));
    }

    pub(crate) fn quiesce(&self) -> crossbeam_channel::Receiver<()> {
        let (down, heard) = crossbeam_channel::bounded(1);
        let _ = self.commands.send(Command::Quiesce(down));
        heard
    }

    pub(crate) fn shutdown(&self) {
        let _ = self.commands.send(Command::Shutdown);
    }
}

pub(crate) struct Setup {
    pub(crate) switch: switch::Handle,
    pub(crate) node: FlexnetNode,
    pub(crate) neighbors: Vec<Neighbor>,
    pub(crate) tap: crossbeam_channel::Receiver<FromLink>,
}

pub(crate) fn start(setup: Setup) -> std::io::Result<(Handle, std::thread::JoinHandle<()>)> {
    served::spawn("flexnet", build(setup, Instant::now()), Flexnet::run)
}

pub(crate) fn build(setup: Setup, now: Instant) -> (Handle, Flexnet) {
    let (commands, commands_rx) = crossbeam_channel::unbounded();
    let node = setup.node.addresses;
    (Handle { node, commands }, Flexnet::new(setup, commands_rx, now))
}

#[derive(Debug, Clone, Copy, Default)]
enum Link {
    Called {
        since: Ticks,
    },
    #[default]
    Answered,
    Up,
}

pub(crate) struct Flexnet {
    switch: switch::Handle,
    node: Addresses,
    table: Table,
    peers: BTreeMap<Via<port::Num>, Peer>,
    discovery: Discovery<port::Num>,
    links: Links<Link>,
    neighbors: Vec<Neighbor>,
    joined: Vec<Joined>,
    polls: Polls<port::Num>,
    tap: crossbeam_channel::Receiver<FromLink>,
    commands: crossbeam_channel::Receiver<Command>,
    quiescing: served::Quiescing,
    began: Instant,
    now: Instant,
    next_tick: Instant,
}

impl Flexnet {
    fn new(setup: Setup, commands: crossbeam_channel::Receiver<Command>, now: Instant) -> Self {
        let Setup { switch, node, neighbors: configured, tap } = setup;
        let began = Ticks(0);
        let Addresses { callsign, ssids } = node.addresses;
        let neighbors = node.neighbors.iter().map(|neighbor| neighbor.at.id);
        let table = Table::new(callsign, ssids, neighbors, began);
        let peers = node.neighbors.iter().map(|neighbor| {
            let remote = neighbor.at.id;
            let peer = Peer::new(callsign, ssids, remote, neighbor.role, began);
            (neighbor.at, peer.held_to(neighbor.rules))
        });
        let relaxed = node.neighbors.iter().filter(|neighbor| neighbor.rules == Rules::Relaxed);
        switch.relaxed_flexnet_neighbors_are(relaxed.map(|neighbor| neighbor.at).collect());
        let finds =
            |port: &port::Num| switch.mac(*port).is_some_and(|mac| mac.finds_flexnet_neighbors());
        let finding = switch.radio_ports().into_iter().filter(finds);
        let discovery = Discovery::new(node.addresses.lowest(), finding);
        let flexnet = Self {
            switch,
            node: node.addresses,
            table,
            peers: peers.collect(),
            discovery,
            links: Links::new(Owner::Flexnet, node.addresses.lowest()),
            neighbors: configured,
            joined: Vec::new(),
            polls: Polls::default(),
            tap,
            commands,
            quiescing: served::Quiescing::default(),
            began: now,
            now,
            next_tick: now,
        };
        flexnet.tell_ports_neighbors();
        flexnet
    }

    fn run(mut self) {
        info!(address = %self.node.lowest(), "flexnet started");
        served::run(&mut self);
        info!("flexnet stopped");
    }

    fn ticks(&self) -> Ticks {
        let ticks = self.now.saturating_duration_since(self.began).as_millis() / TICK.as_millis();
        Ticks(u32::try_from(ticks).unwrap_or(u32::MAX))
    }

    fn tend(&mut self) {
        self.poll_links();
        self.pump_joined();
        if self.now >= self.next_tick {
            self.next_tick = self.began + TICK * self.ticks().0.saturating_add(1);
            if self.may_transmit() {
                self.tick_discovery();
                self.tick_peers();
            }
        }
        self.flush_links();
        if self.quiescing.is_asked() && !self.links.have_more_to_send() {
            self.quiescing.finished();
        }
    }

    fn may_transmit(&self) -> bool {
        self.switch.ports_started() && !self.quiescing.is_asked()
    }

    fn tick_discovery(&mut self) {
        let now = self.ticks();
        let is_up = |via| matches!(self.links.own(via), Some(Link::Up));
        for via in self.discovery.forget_silent(now, is_up) {
            self.forget_neighbor(via);
        }
        let can_send = |port| self.switch.can_send(port);
        for port in self.discovery.announcements_due(now, can_send) {
            self.announce(port);
        }
    }

    fn announce(&self, port: port::Num) {
        let frame = Frame::ui(*FLXNET, self.node.lowest(), &[], Pid::FlexNet, b"");
        self.switch.transmit_on_port(port, &frame, None);
        debug!(%port, "FlexNet: announced the node");
    }

    fn tick_peers(&mut self) {
        let now = self.ticks();
        let state = |(&via, peer): (&Via<port::Num>, &Peer)| {
            let waiting = self.links.unsent(via);
            (via, waiting, peer.permits(now, waiting))
        };
        let states: Vec<_> = self.peers.iter().map(state).collect();
        for (via, waiting, permits) in states {
            let ceiling = self.table.owed_ceiling(via.id);
            let owed = self.table.owed(via.id, permits);
            self.drive(via, |peer, now| peer.tick(Tick { now, waiting, ceiling, owed: &owed }));
        }
    }

    fn drive(&mut self, via: Via<port::Num>, event: impl FnOnce(&mut Peer, Ticks) -> Effects) {
        let now = self.ticks();
        if let Some(peer) = self.peers.get_mut(&via) {
            let effects = event(peer, now);
            self.apply(via, effects);
        }
    }

    fn apply(&mut self, via: Via<port::Num>, effects: Effects) {
        let Effects { messages, table, link } = effects;
        let ranges_change = table.iter().any(|news| matches!(news, News::Forget | News::Range(_)));
        for news in table {
            self.tell_table(via.id, news);
        }
        if ranges_change {
            self.tell_ports_neighbors();
        }
        for message in messages {
            debug!(to = %via.id, ?message, "FlexNet message sent");
            self.links.queue(via, Bytes::from(message.encode()));
        }
        match link {
            Some(LinkRequest::Place) => self.place(via),
            Some(LinkRequest::Leave) => {
                info!(neighbor = %via.id, port = %via.port,
                    "FlexNet: leaving a link whose neighbor sent no hello we can use");
                self.links.leave(via);
            }
            Some(LinkRequest::Drop) => {
                info!(neighbor = %via.id, port = %via.port, "FlexNet: dropping the link to a neighbor");
                self.links.forget(via);
            }
            None => {}
        }
    }

    fn tell_table(&mut self, neighbor: station::Id, news: News) {
        match news {
            News::Forget => self.table.forget(neighbor),
            News::Range(ssids) => self.table.hello(neighbor, ssids),
            News::Cost(cost) => self.table.link_cost(neighbor, cost),
            News::Announced(entries) => self.table.announced(neighbor, &entries),
            News::Ceiling(ceiling) => self.table.ceiling(neighbor, ceiling),
            News::Pause => self.table.pause(neighbor),
            News::Resume => self.table.resume(neighbor),
            News::CeilingSent(ceiling) => self.table.ceiling_sent(neighbor, ceiling),
            News::Sent(entries) => self.table.sent(neighbor, &entries),
        }
    }

    fn place(&mut self, via: Via<port::Num>) {
        if self.links.ride(via, &self.switch) {
            return;
        }
        if !self.links.open(via, &self.switch, None) {
            return self.drive(via, Peer::went_down);
        }
        let since = self.ticks();
        if let Some(link) = self.links.own_mut(via) {
            *link = Link::Called { since };
        }
    }

    fn poll_links(&mut self) {
        let Polled { up, reset, lost, ended } = self.links.poll();
        for via in up.into_iter().chain(reset) {
            self.link_up(via);
        }
        for via in lost.into_iter().chain(ended) {
            self.link_lost(via);
        }
    }

    fn link_up(&mut self, via: Via<port::Num>) {
        let now = self.ticks();
        let Some(link) = self.links.own_mut(via) else {
            return;
        };
        let caller = match std::mem::replace(link, Link::Up) {
            Link::Called { since } => Caller::Local { took: now - since },
            Link::Answered => Caller::Remote,
            Link::Up => return,
        };
        info!(neighbor = %via.id, port = %via.port, ?caller, "FlexNet: link to neighbor up");
        self.drive(via, |peer, now| {
            peer.came_up(now, caller);
            Effects::default()
        });
    }

    fn link_lost(&mut self, via: Via<port::Num>) {
        self.links.forget(via);
        self.drive(via, Peer::went_down);
    }

    fn flush_links(&mut self) {
        for via in self.links.waiting() {
            if self.links.flush(via) {
                self.link_lost(via);
            }
        }
    }

    fn neighbor_at(&self, key: LinkKey) -> Option<Via<port::Num>> {
        let via = key.far_end();
        (key.local == self.node.lowest() && self.peers.contains_key(&via)).then_some(via)
    }

    fn on_link_up(&mut self, via: Via<port::Num>, how: CameUp) {
        if let Some(peer) = self.peers.get_mut(&via) {
            peer.link_is_new();
        }
        if self.links.own(via).is_none() {
            self.links.ride(via, &self.switch);
        }
        self.poll_links();
        if how == CameUp::Called {
            return;
        }
        match self.links.own_mut(via) {
            Some(Link::Up) => self.drive(via, Peer::was_reset),
            Some(link) => *link = Link::Answered,
            None => {}
        }
    }

    fn on_frame(&mut self, via: Via<port::Num>, tapped: Tapped) {
        if let Some(session) = tapped.session {
            self.links.adopt(tapped.key, session);
        }
        self.poll_links();
        let Some(rules) = self.peers.get(&via).map(Peer::rules) else {
            return;
        };
        match Message::parse_under(rules, &tapped.data) {
            Ok(message) => {
                debug!(from = %via.id, ?message, "FlexNet message");
                self.drive(via, |peer, now| peer.read(now, &message));
            }
            Err(error) => debug!(from = %via.id, %error, "FlexNet message that cannot be read"),
        }
    }

    fn on_link(&mut self, from_link: FromLink) {
        match from_link {
            FromLink::Frame(tapped) => {
                if let Some(via) = self.neighbor_at(tapped.key) {
                    self.on_frame(via, tapped);
                } else {
                    debug!(from = %tapped.key.remote, port = %tapped.key.port,
                        local = %tapped.key.local,
                        "FlexNet message from a station that is no neighbor; dropped");
                }
            }
            FromLink::Up(key, how) => {
                if let Some(via) = self.neighbor_at(key) {
                    self.on_link_up(via, how);
                }
            }
            FromLink::Call(call) => self.on_call(*call),
            FromLink::Passing(frame) => self.on_passing(*frame),
            FromLink::Broadcast { via, .. } => self.on_announcement(via),
            FromLink::StartedOver(_) | FromLink::ChannelClear(_) | FromLink::User(_) => {}
        }
    }

    fn on_announcement(&mut self, from: Via<port::Num>) {
        if !self.may_transmit() {
            return;
        }
        let now = self.ticks();
        let sender = self.sender(from);
        if let Some(found) = self.discovery.heard(now, from, sender) {
            self.announce(from.port);
            self.add_neighbor(from, found);
        }
    }

    fn sender(&self, from: Via<port::Num>) -> Sender {
        if self.node.contains(from.id) {
            Sender::OurNode
        } else if self.discovery.has_found(from) {
            Sender::FoundHere
        } else if self.neighbor_with(from.id).is_some() {
            Sender::OtherNeighbor
        } else {
            Sender::new_to_node_with(self.peers.len())
        }
    }

    fn add_neighbor(&mut self, via: Via<port::Num>, Found { role, first_call }: Found) {
        let caller = match role {
            Role::Active => self.node.lowest(),
            Role::Passive => via.id,
        };
        info!(neighbor = %via.id, port = %via.port, %caller, "FlexNet: found a neighbor");
        let Addresses { callsign, ssids } = self.node;
        self.table.add_neighbor(via.id);
        self.peers.insert(via, Peer::new(callsign, ssids, via.id, role, first_call));
        self.tell_ports_neighbors();
    }

    fn forget_neighbor(&mut self, via: Via<port::Num>) {
        info!(neighbor = %via.id, port = %via.port,
            "FlexNet: forgot a neighbor that has no link up and does not announce itself");
        self.links.forget(via);
        self.table.remove_neighbor(via.id);
        self.peers.remove(&via);
        self.tell_ports_neighbors();
    }

    fn on_call(&mut self, call: Calling) {
        let Calling { key, modulus, passing, held, abandoned } = call;
        let (caller, called) = (key.remote, key.local);
        let Some((port, onward)) = self.onward(&passing) else {
            debug!(%caller, %called, "FlexNet: no way onward for a call through the node");
            return held.let_go();
        };
        let neighbor_there = |station| self.direct_neighbor(port, station);
        if port == key.port
            && let Some(neighbor) = passing.goes_back_to(&onward, neighbor_there)
        {
            debug!(%caller, %called, %neighbor, %port,
                "FlexNet: dropped a call that would go back to the neighbor it came from");
            return held.let_go();
        }
        let onward_key = LinkKey { port, remote: called, local: caller };
        let route = switch::Route::along(onward.repeated, onward.ahead);
        let link = match self.switch.dial_through(onward_key, route, modulus) {
            Ok(link) => link,
            Err(why) => {
                debug!(%caller, %called, %port, ?why, "FlexNet: a call through the node refused");
                return;
            }
        };
        info!(%caller, %called, %port, "FlexNet: a call through the node");
        let (attachment, call) = session::attach();
        let unanswered = Unanswered::new(held, abandoned, attachment);
        self.joined.push(Joined::holding(
            (FarEnd(caller), call),
            (FarEnd(called), link),
            unanswered,
        ));
    }

    fn on_passing(&mut self, PassingFrame { heard_on, passing, frame }: PassingFrame) {
        match frame {
            Unlinked::Ui(ui) if ui.info().len() > MAX_UI_INFO => {
                debug!(source = %ui.path().src_id(), destination = %ui.path().dst_id(),
                    "FlexNet: dropped a UI frame that is too long to pass on");
            }
            Unlinked::Ui(ui) => self.on_ui(&passing, ui),
            Unlinked::FinalDm(dm) => self.on_final_dm(heard_on, &passing, dm),
        }
    }

    fn on_ui(&mut self, passing: &Passing, frame: Ui) {
        let (source, destination) = (*frame.path().src_id(), *frame.path().dst_id());
        let Some((port, onward)) = self.onward(passing) else {
            debug!(%source, %destination, "FlexNet: no way onward for a UI frame");
            return;
        };
        if frame.poll_final().is_set() {
            self.polls.remember(self.ticks(), Poll { source, destination, port });
        }
        let route = switch::Route::along(onward.repeated, onward.ahead);
        self.switch.send_through(port, &route, frame.into());
    }

    fn on_final_dm(&mut self, heard_on: port::Num, passing: &Passing, dm: Frame) {
        let (from, to) = (*dm.src_id(), *dm.dst_id());
        let Some((port, onward)) = self.onward(passing) else {
            debug!(%from, %to, "FlexNet: no way onward for a DM");
            return;
        };
        let poll = Poll { source: to, destination: from, port: heard_on };
        if !self.polls.take(self.ticks(), &poll) {
            debug!(%from, %to, port = %heard_on,
                "FlexNet: dropped a DM that answers no poll the node sent on");
            return;
        }
        let route = switch::Route::along(onward.repeated, onward.ahead);
        self.switch.send_through(port, &route, dm);
    }

    fn onward(&self, passing: &Passing) -> Option<(port::Num, Onward)> {
        let next = passing.next_station();
        let heard = || {
            let port = self.switch.last_heard_on(next)?;
            Some(Way { port, via: Path::DIRECT, by_flexnet: false })
        };
        let Way { port, via, .. } = self.way_to(next).or_else(heard)?;
        let onward = passing.onward(&via, |station| self.way_to(station).is_some())?;
        Some((port, onward))
    }

    fn way_to(&self, station: station::Id) -> Option<Way> {
        let directly = || self.neighbor_with(station).map(Reached::Directly);
        Way::known(station, &self.neighbors, self.resolve(station).or_else(directly))
    }

    fn neighbor_with(&self, address: station::Id) -> Option<Via<port::Num>> {
        let has_it = |via: &&Via<port::Num>| {
            self.switch.mac(via.port).and_then(|mac| mac.neighbor_of(address)) == Some(via.id)
        };
        self.peers.keys().find(has_it).copied()
    }

    fn direct_neighbor(&self, port: port::Num, station: station::Id) -> Option<station::Id> {
        let mac = self.switch.mac(port)?;
        let neighbor = mac.neighbor_of(station)?;
        (mac.path_to(neighbor) == Path::DIRECT).then_some(neighbor)
    }

    fn pump_joined(&mut self) {
        self.joined.retain_mut(|joined| {
            drop(joined.given_up(Unanswered::was_abandoned));
            let over = joined.pump();
            if let Some((unanswered, answer)) = joined.answered() {
                unanswered.answer(answer);
            }
            !over
        });
    }

    fn on_report(&self, report: Report) {
        match report {
            Report::Resolve(address, reply) => drop(reply.send(self.resolve(address))),
            Report::Destinations(reply) => drop(reply.send(self.destinations())),
            Report::Links(reply) => drop(reply.send(self.links.listed())),
        }
    }

    fn resolve(&self, address: station::Id) -> Option<Reached> {
        let neighbor = self.table.resolve(address)?.via;
        let at = self.reached_at(neighbor)?;
        if self.table.range_of(neighbor).is_some_and(|range| range.contains(address)) {
            Some(Reached::Directly(at))
        } else {
            Some(Reached::Through(at))
        }
    }

    fn tell_ports_neighbors(&self) {
        let range = |id: station::Id| {
            let only_itself = Addresses { callsign: id.callsign(), ssids: id.ssid().into() };
            self.table.range_of(id).unwrap_or(only_itself)
        };
        let ranges = self.peers.keys().map(|&via| (via, range(via.id))).collect();
        self.switch.flexnet_neighbors_are(&ranges);
    }

    fn reached_at(&self, neighbor: station::Id) -> Option<Via<port::Num>> {
        self.peers.keys().find(|via| via.id == neighbor).copied()
    }

    fn destinations(&self) -> Vec<Destination> {
        let named = |routes::Destination { lowest, route, held_down }| {
            Some(Destination {
                addresses: Addresses { callsign: lowest.callsign(), ssids: route.ssids },
                cost: route.cost,
                via: self.reached_at(route.via)?,
                held_down,
            })
        };
        self.table.destinations().filter_map(named).collect()
    }
}

impl served::Thread for Flexnet {
    type Tap = FromLink;
    type Command = Command;
    type Key = ();

    fn deadline(&self) -> Option<Instant> {
        Some(self.next_tick)
    }

    fn pick(&self, timeout: Duration) -> Picked<FromLink, Command, ()> {
        served::pick(&self.tap, &self.commands, &[], &[], timeout)
    }

    fn step(&mut self, picked: Picked<FromLink, Command, ()>, now: Instant) -> bool {
        self.now = now;
        self.table.tick(self.ticks());
        match picked {
            Picked::Tap(from_link) => self.on_link(from_link),
            Picked::Command(Command::Report(report)) => self.on_report(report),
            Picked::Command(Command::Neighbors(neighbors)) => self.neighbors = neighbors,
            Picked::Command(Command::Quiesce(down)) => self.quiescing.ask(down),
            Picked::Command(Command::Shutdown) | Picked::CommandsGone | Picked::TapGone => {
                return false;
            }
            Picked::Session(..) | Picked::Aborted(..) | Picked::Nothing => {}
        }
        self.tend();
        true
    }
}

#[cfg(test)]
mod tests;

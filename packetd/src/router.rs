// SPDX-License-Identifier: ISC

//! The NET/ROM router: one thread that owns the routing table, the
//! circuits, and the node's links to its neighbors.
//!
//! Everything NET/ROM in the daemon passes through here.  Frames
//! tapped off links come in as [`switch::Tapped`]; the table says
//! whether each is for this node, for a neighbor, or spent, and a
//! frame for this node goes to its circuit.  NODES broadcasts heard
//! come by the same tap and teach the routing table; on the
//! broadcast interval the table is aged and what it knows goes out on
//! every port that does NET/ROM.  A frame for a neighbor, ours or
//! forwarded, goes down the link to that neighbor: the one its NET/ROM
//! arrived on, or one the router places for it and holds until it is
//! up.  The router never waits on a link: a link that has all it can
//! hold has the frame queued for it, and NET/ROM's own retransmission
//! covers what is lost.
//!
//! A circuit's session is served the way a link thread serves one: the
//! router holds the [`session::Attachment`], writes what the circuit
//! delivers when the session has room, and chokes the circuit when it
//! has none, so a session that stops reading stops the far end and
//! nothing else.  A connect request is offered to the listeners as a
//! [`Incoming::Circuit`] before it is accepted, so a node nobody
//! serves is refused with the acknowledgment's choke.  The session
//! server reaches the router through its [`Handle`]: to place a
//! circuit, to advertise an application, and to read the table.
//!
//! INP3 lives here too, where the node does it: a configured INP3
//! neighbor has its link placed at start and a probe on it, and a
//! neighbor that probes us is INP3 by that.  RTT messages to us are
//! reflected; our own reflections measure the interlink, which once
//! established is told everything, and RIFs off links teach the table.
//! Every ten seconds the neighbors are told of new nodes and routes
//! that got worse, and the negatives are then forgotten; every five
//! minutes of routes that got better; every hour of everything.  A
//! neighbor whose probe goes unanswered is lost: its routes go, and
//! the others are told at once.
//!
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md)

use std::collections::{BTreeMap, BTreeSet};
use std::num::{NonZeroU8, NonZeroUsize};
use std::time::{Duration, Instant};

use bytes::Bytes;
use protocol::netrom::inp3::{self, Flags, Measured, Metric, Probe, ProbeParams, Rif, RttMessage};
use protocol::netrom::routing::{
    Inp3Params, News, Peer, Port as PortPolicy, Routed, Scope, Table, Via, inp3_quality,
};
use protocol::netrom::transport::{
    self, Asked, Circuit, CircuitId, Circuits, Demuxed, Effects, Indication,
};
use protocol::timers::Attempt;
use tracing::{debug, info, warn};
use urf::netrom::codec::frame::Frame;
use urf::netrom::codec::header::{self, NetworkHeader, TransportHeader};
use urf::netrom::codec::nodes::Nodes;
use urf::netrom::routing::{Obsolescence, Quality};
use urf::netrom::wire::{Inp3Settings, NegativeLimit, OptionName, Setting};
use urf::netrom::{self, Alias};
use urf::packet::wire::{self, Bounded, Settings};
use urf::station;
use urf_protocol::ax25::Pid;
use urf_protocol::netrom::Opcode;

use crate::config::{Broadcast, Inp3Config, NetromConfig, PortNetrom};
use crate::identity::StaticRoute;
use crate::listener::{Called, Incoming, Kind, NotTaken};
use crate::neighbor::{Linked, Links, NeighborLink, RELINK_TRIES, Turn};
use crate::port;
use crate::served::{self, Picked, Piece, Served, Serving};
use crate::session::{self, Attachment, Clear, Established, Progress, Received, Request, Sending};
use crate::switch::{self, FromLink, LinkKey, Owner, Tapped};
use crate::timers::Timers;

/// The most frames held for a neighbor whose link is not ready.
const LINK_QUEUE: usize = 64;

/// Pieces a circuit may have waiting for its window before the router
/// stops taking the session's writes.
const CIRCUIT_QUEUE: usize = 8;

/// T1's floor for a circuit, and what it is before a round trip is
/// measured.  A far end may hold its acknowledgment for its T2 before
/// sending it on its own, and a T1 shorter than that sends the last
/// frame of every burst again: LinBPQ holds it for L4DELAY, 10 s by
/// default (config.c), Linux for 5 s (NR_DEFAULT_T2) and JNOS2 for
/// 3 s (Nr4acktime).  The floor is the longest of them.
const MIN_RTO: Duration = Duration::from_secs(10);
/// T1's ceiling for a circuit, however far it backs off.
const MAX_RTO: Duration = Duration::from_secs(600);

/// What our RTT messages say we are.
const SOFTWARE: [u8; 9] = *b"PKTD0001 ";

/// A round trip longer than this is not believed (LinBPQ).
const BELIEVABLE_RTT: Duration = Duration::from_secs(60);

const RELINK: Duration = Duration::from_secs(30);

// ---------------------------------------------------------------------------
// The handle
// ---------------------------------------------------------------------------

/// The session server's way to the router.
#[derive(Clone)]
pub(crate) struct Handle {
    commands: crossbeam_channel::Sender<Command>,
    node: station::Id,
}

/// The router is gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NoRouter;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FirstHop {
    pub(crate) neighbor: station::Id,
    pub(crate) port: Option<port::Num>,
}

pub(crate) struct Call {
    pub(crate) called: netrom::wire::Called,
    pub(crate) from: Option<station::Id>,
    pub(crate) user: station::Id,
    pub(crate) through: Option<FirstHop>,
    pub(crate) settings: Settings<Setting>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NotPlaced {
    /// No way to the node: the circuit was not placed.
    NoRoute,
    Full,
    SeveralPorts,
    Stopping,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NotSent {
    NoRoute,
    TooLong { most: usize },
    NoRoom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Reached {
    pub(crate) node: station::Id,
    pub(crate) origin: station::Id,
    pub(crate) window: transport::Window,
}

type Placed = tokio::sync::oneshot::Receiver<Result<Reached, NotPlaced>>;

pub(crate) enum Command {
    Connect {
        call: Call,
        session: Box<Attachment>,
        placed: tokio::sync::oneshot::Sender<Result<Reached, NotPlaced>>,
    },
    Addresses(Addresses),
    Report(Report),
    PortsStarted,
    Announce,
    Route(RouteCommand),
    Datagram {
        destination: station::Id,
        family: netrom::wire::ClientFamily,
        info: Bytes,
        sent: tokio::sync::oneshot::Sender<Result<(), NotSent>>,
    },
    Quiesce(crossbeam_channel::Sender<()>),
    Shutdown,
}

pub(crate) enum Report {
    Routes(tokio::sync::oneshot::Sender<Snapshot>),
    Links(tokio::sync::oneshot::Sender<Vec<NeighborLink>>),
}

pub(crate) enum Addresses {
    Advertise { address: station::Id, alias: Alias, quality: Quality },
    Withdraw { address: station::Id, alias: Alias },
    Further(BTreeSet<station::Id>),
}

pub(crate) enum RouteCommand {
    Lock { route: StaticRoute, told: crossbeam_channel::Sender<()> },
    Unlock(Via<port::Num>),
    Forget { node: station::Id, reply: tokio::sync::oneshot::Sender<bool> },
}

/// The table, as `Routes` reports it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Snapshot {
    pub(crate) destinations: Vec<Destination>,
    pub(crate) neighbors: Vec<Neighbor>,
}

/// One route to one node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Destination {
    pub(crate) station: station::Id,
    pub(crate) aliases: Vec<Alias>,
    pub(crate) neighbor: station::Id,
    pub(crate) port: port::Num,
    pub(crate) quality: Quality,
    /// Whose word the route is, and what that protocol says of it.
    pub(crate) word: Word,
}

/// What a route's protocol says of it: NET/ROM counts down to
/// forgetting it, INP3 measures it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Word {
    Netrom { obsolescence: Obsolescence },
    Inp3 { hops: u8, time: Duration },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Neighbor {
    pub(crate) station: station::Id,
    pub(crate) port: port::Num,
    pub(crate) quality: Quality,
    pub(crate) locked: bool,
    pub(crate) inp3: bool,
}

impl Handle {
    pub(crate) fn node(&self) -> station::Id {
        self.node
    }

    pub(crate) fn connect(&self, call: Call) -> Result<(session::Session, Placed), NoRouter> {
        let (attachment, session) = session::attach();
        let (place, placed) = tokio::sync::oneshot::channel();
        self.commands
            .send(Command::Connect { call, session: Box::new(attachment), placed: place })
            .map_err(|_| NoRouter)?;
        Ok((session, placed))
    }

    /// Advertise `address` as an application of this node, under
    /// `alias`, at `quality`.
    pub(crate) fn advertise(&self, address: station::Id, alias: Alias, quality: Quality) {
        let advertise = Addresses::Advertise { address, alias, quality };
        let _ = self.commands.send(Command::Addresses(advertise));
    }

    pub(crate) fn withdraw(&self, address: station::Id, alias: Alias) {
        let withdraw = Addresses::Withdraw { address, alias };
        let _ = self.commands.send(Command::Addresses(withdraw));
    }

    pub(crate) fn ports_started(&self) {
        let _ = self.commands.send(Command::PortsStarted);
    }

    pub(crate) fn announce(&self) {
        let _ = self.commands.send(Command::Announce);
    }

    pub(crate) fn addresses_are(&self, addresses: BTreeSet<station::Id>) {
        let _ = self.commands.send(Command::Addresses(Addresses::Further(addresses)));
    }

    /// The table as it stands.
    pub(crate) async fn routes(&self) -> Result<Snapshot, NoRouter> {
        let report = |reply| Command::Report(Report::Routes(reply));
        served::ask(&self.commands, report).await.ok_or(NoRouter)
    }

    pub(crate) async fn links(&self) -> Result<Vec<NeighborLink>, NoRouter> {
        let report = |reply| Command::Report(Report::Links(reply));
        served::ask(&self.commands, report).await.ok_or(NoRouter)
    }

    pub(crate) fn lock(&self, route: StaticRoute) {
        let (told, switch_told) = crossbeam_channel::bounded(1);
        if self.commands.send(Command::Route(RouteCommand::Lock { route, told })).is_ok() {
            let _ = switch_told.recv();
        }
    }

    pub(crate) fn unlock(&self, via: Via<port::Num>) {
        let _ = self.commands.send(Command::Route(RouteCommand::Unlock(via)));
    }

    pub(crate) async fn forget(&self, node: station::Id) -> Result<bool, NoRouter> {
        let forget = |reply| Command::Route(RouteCommand::Forget { node, reply });
        served::ask(&self.commands, forget).await.ok_or(NoRouter)
    }

    pub(crate) async fn send_datagram(
        &self,
        destination: station::Id,
        family: netrom::wire::ClientFamily,
        info: Bytes,
    ) -> Result<Result<(), NotSent>, NoRouter> {
        let datagram = |sent| Command::Datagram { destination, family, info, sent };
        served::ask(&self.commands, datagram).await.ok_or(NoRouter)
    }

    pub(crate) fn quiesce(&self) -> crossbeam_channel::Receiver<()> {
        let (down, heard) = crossbeam_channel::bounded(1);
        let _ = self.commands.send(Command::Quiesce(down));
        heard
    }

    /// Close every circuit and stop.
    pub(crate) fn shutdown(&self) {
        let _ = self.commands.send(Command::Shutdown);
    }
}

// ---------------------------------------------------------------------------
// Starting
// ---------------------------------------------------------------------------

/// What the router is given at start.
pub(crate) struct Setup {
    pub(crate) switch: switch::Handle,
    pub(crate) node: station::Id,
    /// The name this node is known by, from its configuration.  An
    /// application that advertises one of its own replaces it.
    pub(crate) alias: Alias,
    pub(crate) addresses: BTreeSet<station::Id>,
    pub(crate) config: NetromConfig,
    pub(crate) routes: Vec<StaticRoute>,
    /// The NET/ROM policy of each port that does NET/ROM.
    pub(crate) ports: BTreeMap<port::Num, PortNetrom>,
    /// Where links send NET/ROM.
    pub(crate) tap: crossbeam_channel::Receiver<FromLink>,
}

/// Start the router on a thread of its own.
pub(crate) fn start(setup: Setup) -> std::io::Result<(Handle, std::thread::JoinHandle<()>)> {
    served::spawn("router", build(setup, Instant::now()), Router::run)
}

/// The router, built at `now` and not started, and the way to it.
pub(crate) fn build(setup: Setup, now: Instant) -> (Handle, Router) {
    let (commands, commands_rx) = crossbeam_channel::unbounded();
    (Handle { commands, node: setup.node }, Router::new(setup, commands_rx, now))
}

fn started(
    config: &NetromConfig,
    ports: &BTreeMap<port::Num, PortNetrom>,
    now: Instant,
) -> Timers<Timer> {
    let mut timers = Timers::default();
    timers.set(Timer::Nodes(NodesTimer::Age), now + config.broadcast_interval);
    for &port in ports.keys() {
        let interval = interval_on(port, ports, config.broadcast_interval);
        timers.set(Timer::Nodes(NodesTimer::Broadcast(port)), now + interval);
    }
    if let Some(inp3) = &config.inp3 {
        timers.set(Timer::Inp3(Inp3Timer::Negative), now + inp3.negative_delay);
        timers.set(Timer::Inp3(Inp3Timer::Positive), now + inp3.positive_delay);
        timers.set(Timer::Inp3(Inp3Timer::Refresh), now + inp3.rif_interval);
    }
    timers
}

fn interval_on(
    port: port::Num,
    ports: &BTreeMap<port::Num, PortNetrom>,
    node: Duration,
) -> Duration {
    ports.get(&port).and_then(|netrom| netrom.broadcast_interval).unwrap_or(node)
}

fn worth(route: &StaticRoute, ports: &BTreeMap<port::Num, PortNetrom>, node: Quality) -> Quality {
    let on_port = || ports.get(&route.port).and_then(|port| port.quality);
    route.quality.or_else(on_port).unwrap_or(node)
}

fn tuned(params: &transport::Params, settings: &[Setting]) -> transport::Params {
    let mut params = params.clone();
    for setting in settings {
        match *setting {
            Setting::Window(k) => {
                let k = u8::try_from(k.get()).ok().and_then(transport::Window::new);
                params.window = k.unwrap_or(transport::Window::MAX);
            }
            Setting::T1(t1) => {
                params.min_rto = t1;
                params.max_rto = params.max_rto.max(t1);
            }
            Setting::N2(n2) => params.n2 = u8::try_from(n2.get()).unwrap_or(u8::MAX),
            Setting::Busy(busy) => params.busy = Some(busy),
            Setting::Idle(idle) => params.idle = idle,
            Setting::Paclen(paclen) => {
                let paclen = usize::try_from(paclen.get()).ok().and_then(NonZeroUsize::new);
                params.paclen = session::held_to_providers(paclen, params.paclen);
            }
            Setting::Stream(_) => {}
        }
    }
    params
}

fn sending(circuit: &Circuit) -> Sending {
    Sending {
        round_trip: circuit.round_trip(),
        window: Some(circuit.at_once()),
        unsent: circuit.unsent(),
        unacknowledged: circuit.outstanding().into(),
        sequence: circuit.sequence(),
    }
}

fn reported_call(circuit: &Circuit, timers: &Timers<Timer>) -> session::Call {
    let id = circuit.local();
    let t1 = timers.deadline(Timer::T1(id));
    session::Call::Netrom(session::NetromCall {
        t1,
        t2: timers.deadline(Timer::T2(id)),
        busy: timers.deadline(Timer::Busy(id)),
        idle: timers.deadline(Timer::Idle(id)),
        tries: session::tries(t1, circuit.retries()),
    })
}

fn value(circuit: &Circuit, name: OptionName) -> Option<Setting> {
    let params = circuit.params();
    match name {
        OptionName::Window => Bounded::new(circuit.at_once().get().into()).map(Setting::Window),
        OptionName::T1 => Some(Setting::T1(params.min_rto)),
        OptionName::N2 => Bounded::new(params.n2.into()).map(Setting::N2),
        OptionName::Busy => Some(Setting::Busy(params.busy.unwrap_or(params.min_rto))),
        OptionName::Idle => Some(Setting::Idle(params.idle)),
        OptionName::Paclen => {
            u32::try_from(circuit.paclen().get()).ok().and_then(Bounded::new).map(Setting::Paclen)
        }
        OptionName::Stream | OptionName::Unspecified => None,
    }
}

// ---------------------------------------------------------------------------
// The router
// ---------------------------------------------------------------------------

impl Serving<CircuitId> for Router {
    fn served_mut(&mut self, id: CircuitId) -> Option<&mut Served> {
        self.served.get_mut(&id)
    }

    fn served_all(&self) -> impl Iterator<Item = (CircuitId, &Served)> {
        self.served.iter().map(|(id, served)| (*id, served))
    }

    fn served_remove(&mut self, id: CircuitId) -> Option<Served> {
        self.served.remove(&id)
    }

    fn room(&mut self, id: CircuitId, has_room: bool) {
        self.drive(id, |c| c.room(has_room));
    }

    /// The session let go of its circuit: the circuit comes down.
    fn session_gone(&mut self, id: CircuitId) {
        self.served.remove(&id);
        self.drive(id, Circuit::disconnect);
    }

    fn abort(&mut self, id: CircuitId, _clear: Option<Clear>) {
        self.drive(id, Circuit::abort);
    }
}

/// A circuit's session, as the router serves it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Timer {
    T1(CircuitId),
    T2(CircuitId),
    Busy(CircuitId),
    Idle(CircuitId),
    Nodes(NodesTimer),
    Inp3(Inp3Timer),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum NodesTimer {
    Age,
    Broadcast(port::Num),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Inp3Timer {
    /// INP3: new nodes are told.
    Negative,
    /// INP3: routes that got better are told.
    Positive,
    /// INP3: everything is told again.
    Refresh,
}

#[derive(Default)]
struct Inp3Link {
    probe: Option<Probe>,
    due: Option<News>,
    worse_since: Option<Instant>,
}

impl Inp3Link {
    fn gives_up_at(&self, limit: NegativeLimit) -> Option<Instant> {
        self.worse_since?.checked_add(limit.get()?)
    }
}

pub(crate) struct Router {
    switch: switch::Handle,
    node: station::Id,
    ttl: u8,
    /// INP3, where the node does it.
    inp3: Option<Inp3Config>,
    params: transport::Params,
    node_quality: Quality,
    broadcast_interval: Duration,
    ports: BTreeMap<port::Num, PortNetrom>,
    announced_on: BTreeSet<port::Num>,
    table: Table<port::Num>,
    circuits: Circuits,
    links: Links<Inp3Link>,
    measured: BTreeMap<Via<port::Num>, Inp3Settings>,
    served: BTreeMap<CircuitId, Served>,
    first_hops: BTreeMap<CircuitId, Via<port::Num>>,
    holding: served::Holding<CircuitId, (), Setting>,
    timers: Timers<Timer>,
    tap: crossbeam_channel::Receiver<FromLink>,
    commands: crossbeam_channel::Receiver<Command>,
    /// The neighbors the switch was last told of.
    told_switch: BTreeSet<Via<port::Num>>,
    quiescing: served::Quiescing,
    /// The time of the step in hand, from which every deadline and
    /// timestamp the step's handlers make is reckoned.
    now: Instant,
}

impl Router {
    fn new(setup: Setup, commands: crossbeam_channel::Receiver<Command>, now: Instant) -> Self {
        let config = setup.config;
        let mut table = Table::new(protocol::netrom::routing::Params {
            node: setup.node,
            alias: setup.alias,
            obsolescence_init: config.obsolescence_init,
            min_quality: config.min_quality,
            max_destinations: NonZeroUsize::from(config.max_destinations),
            inp3: config.inp3.as_ref().map(|inp3| Inp3Params {
                max_hops: inp3.max_hops,
                max_time: inp3.max_rtt,
                ..Inp3Params::default()
            }),
        });
        table.addresses_are(setup.addresses);
        let mut links = Links::new(Owner::Netrom, setup.node);
        let mut measured = BTreeMap::new();
        for route in &setup.routes {
            let via = route.via();
            table.lock(via, worth(route, &setup.ports, config.quality));
            links.keep(via);
            if let (Some(settings), Some(_)) = (route.inp3, &config.inp3) {
                measured.insert(via, settings);
            }
        }
        let timers = started(&config, &setup.ports, now);
        let mut router = Self {
            switch: setup.switch,
            node: setup.node,
            ttl: config.ttl,
            inp3: config.inp3.clone(),
            params: transport::Params {
                window: config.window,
                paclen: NonZeroUsize::from(config.paclen),
                n2: config.n2,
                ack_delay: config.ack_delay,
                min_rto: MIN_RTO,
                max_rto: MAX_RTO,
                busy: None,
                idle: None,
            },
            node_quality: config.quality,
            broadcast_interval: config.broadcast_interval,
            ports: setup.ports,
            announced_on: BTreeSet::new(),
            table,
            circuits: Circuits::default(),
            links,
            measured,
            served: BTreeMap::new(),
            first_hops: BTreeMap::new(),
            holding: served::Holding::default(),
            timers,
            tap: setup.tap,
            commands,
            told_switch: BTreeSet::new(),
            quiescing: served::Quiescing::default(),
            now,
        };
        router.tell_switch_neighbors();
        router
    }

    /// A port's policy, for a port that does NET/ROM.
    fn policy(&self, port: port::Num) -> Option<PortPolicy> {
        let p = self.ports.get(&port)?;
        Some(PortPolicy { quality: p.quality.unwrap_or(self.node_quality), normalize: p.normalize })
    }

    /// Tell the switch the neighbors the table has now, when they
    /// have changed, so a link one opens to the node is taken for
    /// NET/ROM rather than greeted.
    fn tell_switch_neighbors(&mut self) {
        let unchanged = self.table.neighbors().map(|n| &n.via).eq(&self.told_switch);
        if !unchanged {
            self.told_switch = self.table.neighbors().map(|n| n.via).collect();
            self.switch.neighbors_are(Owner::Netrom, self.told_switch.clone());
        }
    }

    fn run(mut self) {
        info!(node = %self.node, "router started");
        self.begin();
        served::run(&mut self);
        info!("router stopped");
    }

    /// What the router does as it starts: configured neighbors have
    /// their links placed now, and INP3 ones are measured once up.
    pub(crate) fn begin(&mut self) {
        for via in self.links.kept().clone() {
            self.keep_up(via);
        }
        self.tend();
    }

    /// What the router polls rather than waits on: the links' readers
    /// and what waits to go down them, and the probes; then what is
    /// held for them.
    fn tend(&mut self) {
        self.poll_links();
        self.flush_all();
        self.let_go_of_unused();
        self.poll_probes();
        self.give_up_slow_links();
        self.owe_all(News::Worse);
        self.poll_answers();
        self.poll_aborts();
        self.deliver_pending();
        self.quiesce();
        self.cut_streams(None);
        self.report_links_beneath();
        self.announce();
        self.tell_switch_neighbors();
    }

    fn quiesce(&mut self) {
        if !self.quiescing.is_asked() {
            return;
        }
        let up: Vec<CircuitId> = self.circuits.iter().map(Circuit::local).collect();
        for id in up {
            if !self.served.get(&id).is_some_and(Served::has_asked) {
                self.drive(id, Circuit::disconnect);
            }
        }
        if self.circuits.is_empty() && !self.links.have_more_to_send() {
            self.quiescing.finished();
        }
    }
}

impl served::Thread for Router {
    type Tap = FromLink;
    type Command = Command;
    type Key = CircuitId;

    /// What is waited on: the tap, the commands, and every served
    /// circuit's requests while its window has room for them.
    fn pick(&self, timeout: Duration) -> Picked<FromLink, Command, Self::Key> {
        let requests =
            self.requests(|id| self.circuits.get(id).is_some_and(|c| c.queued() < CIRCUIT_QUEUE));
        served::pick(&self.tap, &self.commands, &self.aborts(), &requests, timeout)
    }

    /// The next time the router has something to do unwoken: a timer,
    /// a probe, or a stream to cut.
    fn deadline(&self) -> Option<Instant> {
        let probes = self
            .links
            .owns()
            .flat_map(|(via, inp3)| {
                [
                    inp3.probe.as_ref().map(Probe::next_deadline),
                    inp3.gives_up_at(self.negative_limit(via)),
                ]
            })
            .flatten()
            .min();
        [self.timers.next(), self.links.next_relink(), probes, self.next_cut()]
            .into_iter()
            .flatten()
            .min()
    }

    /// What one wake does at `now`: what woke the router, the timers
    /// due, and what it polls.  False once the router has stopped.
    fn step(&mut self, picked: Picked<FromLink, Command, Self::Key>, now: Instant) -> bool {
        self.now = now;
        match picked {
            Picked::Tap(FromLink::Frame(tapped)) => self.on_tapped(tapped),
            Picked::Tap(FromLink::Broadcast { via, info }) => self.on_nodes(via, &info),
            Picked::TapGone => {
                info!("the switch is gone; router stopping");
                return false;
            }
            Picked::Command(Command::Shutdown) | Picked::CommandsGone => {
                self.shutdown();
                return false;
            }
            Picked::Command(command) => self.on_command(command),
            Picked::Session(id, Ok(Request::Data { data, .. })) => {
                self.served.get_mut(&id).into_iter().for_each(Served::took);
                self.drive(id, |c| c.send(now, data));
            }
            Picked::Session(id, Ok(Request::Netrom(tuning))) => self.tune(id, tuning),
            Picked::Session(
                id,
                Ok(
                    request @ (Request::Qualified(_)
                    | Request::Ax25(_)
                    | Request::Rose(_)
                    | Request::Interrupt(_)
                    | Request::Reset { .. }),
                ),
            ) => {
                debug!(circuit = %id, ?request, "not NET/ROM's; dropped");
            }
            Picked::Session(id, Ok(Request::Flush)) => self.drive(id, Circuit::flush),
            Picked::Session(id, Ok(Request::Disconnect(_))) => {
                self.drive(id, Circuit::disconnect);
            }
            Picked::Session(id, Err(session::Gone)) => self.session_gone(id),
            Picked::Aborted(id, clear) => self.aborted(id, clear),
            Picked::Tap(FromLink::Up(key, _)) => self.link_started_over(key.far_end()),
            Picked::Tap(FromLink::ChannelClear(port)) => self.cut_streams(Some(port)),
            Picked::Tap(
                FromLink::StartedOver(_)
                | FromLink::Call(_)
                | FromLink::Passing(_)
                | FromLink::User(_),
            )
            | Picked::Nothing => {}
        }
        self.fire_timers();
        self.tend();
        true
    }
}

impl Router {
    fn tune(&mut self, id: CircuitId, tuning: session::Tuning<Setting>) {
        self.fit(id);
        if let (Some(circuit), session::Ask::Set(setting)) = (self.circuits.get(id), &tuning.ask) {
            let (now, mut params) = (self.now, circuit.params().clone());
            match setting {
                Setting::Paclen(_) => params.paclen = self.params.paclen,
                Setting::T1(_) => params.max_rto = self.params.max_rto,
                Setting::Window(_)
                | Setting::N2(_)
                | Setting::Busy(_)
                | Setting::Idle(_)
                | Setting::Stream(_) => {}
            }
            let params = tuned(&params, std::slice::from_ref(setting));
            self.drive(id, |c| c.retune(now, params));
        }
        let name = tuning.ask.name();
        tuning.answer(self.circuits.get(id).and_then(|circuit| value(circuit, name)));
    }

    // --- inputs ---

    /// A NET/ROM frame off a link.
    fn on_tapped(&mut self, tapped: Tapped) {
        let via = tapped.key.far_end();
        debug!(from = %via.id, port = %via.port, len = tapped.data.len(),
            session = tapped.session.is_some(), "NET/ROM frame off a link");
        let Some(policy) = self.policy(via.port) else {
            crate::metrics::record_frame_dropped("netrom_off");
            return;
        };
        if let Some(session) = tapped.session {
            self.links.adopt(tapped.key, session);
            self.flush(via);
            if self.measured.contains_key(&via) {
                self.start_probe(via);
            }
        }
        self.links.heard(via);
        // A RIF is an I-frame whose first byte is 0xFF.
        if tapped.data.first() == Some(&inp3::RIF_SIGNATURE) {
            match Rif::parse(&tapped.data) {
                Ok(rif) => {
                    debug!(from = %via.id, rips = rif.rips.len(), "RIF heard");
                    self.table.heard_rif(via, &rif);
                }
                Err(e) => debug!(from = %via.id, error = %e, "RIF that does not parse"),
            }
            return;
        }
        let frame = match Frame::parse(&tapped.data) {
            Ok(frame) => frame,
            Err(e) => {
                debug!(from = %via.id, port = %via.port, error = %e, "not a NET/ROM frame");
                return;
            }
        };
        if frame.network.destination().id() == inp3::l3rtt() {
            self.on_rtt(via, frame);
            return;
        }
        self.table.learn(frame.network.origin().id(), via, policy);
        self.route(via, frame);
    }

    fn route(&mut self, via: Via<port::Num>, frame: Frame) {
        match self.table.route(frame) {
            Routed::Local(frame) => self.on_local(via, &frame),
            Routed::Forward { via: next, frame } => {
                self.send_via(next, Bytes::from(frame.encode()));
            }
            Routed::Expired => {
                debug!(from = %via.id, "frame with no hops left dropped");
                crate::metrics::record_frame_dropped("netrom_ttl");
            }
            Routed::NoRoute => {
                debug!(from = %via.id, "frame for a node with no route dropped");
                crate::metrics::record_frame_dropped("netrom_no_route");
            }
        }
    }

    // --- INP3 ---

    fn probe_params(&self, inp3: &Inp3Config) -> ProbeParams {
        ProbeParams {
            interval: inp3.rtt_interval,
            timeout: inp3.rtt_timeout,
            retries: inp3.rtt_retries,
            max_rtt: BELIEVABLE_RTT,
            alias: self.table.alias(),
            software: SOFTWARE,
            flags: Flags {
                inp: true,
                max_rtt: Some(inp3.max_rtt),
                max_hops: Some(inp3.max_hops),
                ip: None,
            },
        }
    }

    /// Measure the neighbor at `via`, if the node does INP3, the
    /// port does NET/ROM, and it is not measured already.
    fn start_probe(&mut self, via: Via<port::Num>) {
        let Some(inp3) = &self.inp3 else {
            return;
        };
        if self.policy(via.port).is_none() {
            return;
        }
        let params = self.probe_params(inp3);
        let Some(Inp3Link { probe: probe @ None, .. }) = self.links.own_mut(via) else {
            return;
        };
        info!(neighbor = %via.id, port = %via.port, "INP3: measuring the interlink");
        *probe = Some(Probe::new(params, self.now));
        self.poll_probes();
    }

    fn stop_probe(&mut self, via: Via<port::Num>) -> bool {
        let was_measured =
            self.links.own_mut(via).is_some_and(|inp3| std::mem::take(inp3).probe.is_some());
        self.table.interlink_lost(via);
        was_measured
    }

    fn link_started_over(&mut self, via: Via<port::Num>) {
        if self.stop_probe(via) {
            self.start_probe(via);
        }
    }

    /// An RTT message: ours reflected, which measures the interlink,
    /// or the neighbor's, which is reflected and makes it INP3 at
    /// once, as LinBPQ does, at a provisional transport time, so that
    /// what it tells us before ours is measured is taken; the
    /// measurement moves what was learned meanwhile.
    fn on_rtt(&mut self, via: Via<port::Num>, frame: Frame) {
        let message = match RttMessage::parse(frame.info()) {
            Ok(message) => message,
            Err(e) => {
                debug!(from = %via.id, error = %e, "RTT message that does not parse");
                return;
            }
        };
        if frame.network.origin().id() == self.node {
            self.own_probe_reflected(via, &message);
        } else {
            self.neighbor_asks(via, &message, frame);
        }
    }

    /// Our RTT message came back from `via`: the probe measures the
    /// round trip, and what it makes of it goes into the table.
    fn own_probe_reflected(&mut self, via: Via<port::Num>, message: &RttMessage) {
        let now = self.now;
        let Some(probe) = self.links.own_mut(via).and_then(|inp3| inp3.probe.as_mut()) else {
            return;
        };
        match probe.reflected(now, message) {
            Some(Measured::Established) => {
                let peer = peer_of(probe, probe.transport_time());
                info!(neighbor = %via.id, transport = ?peer.transport(), "INP3: interlink established");
                if let Some(policy) = self.policy(via.port) {
                    self.table.measured(via, peer, policy);
                }
                self.owe(via, News::Better);
            }
            Some(Measured::Changed) => {
                let transport = probe.transport_time();
                debug!(neighbor = %via.id, ?transport, "INP3: transport time moved");
                self.table.transport_changed(via, transport);
            }
            Some(Measured::Same) | None => {}
        }
    }

    /// The neighbor at `via` sent its own RTT message, so it does
    /// INP3: probe it if we are not, take it as INP3 until we have
    /// measured it, and send the message back.
    fn neighbor_asks(&mut self, via: Via<port::Num>, message: &RttMessage, frame: Frame) {
        if self.links.own(via).is_none_or(|inp3| inp3.probe.is_none()) {
            self.start_probe(via);
        }
        let not_yet_inp3 = self.table.neighbors().all(|n| n.via != via || n.inp3.is_none());
        if let Some(probe) = self.links.own_mut(via).and_then(|inp3| inp3.probe.as_mut()) {
            probe.request(message);
            if not_yet_inp3 {
                // Half of what it measured of us, until we have measured it.
                let provisional = probe.neighbor_srtt().map_or(Duration::ZERO, |srtt| srtt / 2);
                let peer = peer_of(probe, provisional);
                debug!(neighbor = %via.id, transport = ?peer.transport(), "INP3: neighbor asks; taken as INP3");
                if let Some(policy) = self.policy(via.port) {
                    self.table.interlink(via, peer, policy);
                }
            }
        }
        let Some(back) = frame.forwarded() else {
            return;
        };
        let carried = self.info_carried(via);
        let Some(len) = fitted_rtt(via, carried, back.info()).map(<[u8]>::len) else {
            return;
        };
        self.send_via(via, Bytes::from(back.with_info_cut_to(len).encode()));
    }

    /// Our RTT message to a neighbor: an Information frame to L3RTT.
    fn send_rtt(&mut self, via: Via<port::Num>, message: &RttMessage) {
        let text = message.encode();
        let Some(text) = fitted_rtt(via, self.own_info_carried(via), &text) else {
            self.stop_probe(via);
            return;
        };
        let frame = Frame::new(
            NetworkHeader::new(self.node.into(), inp3::l3rtt().into(), inp3::RTT_TTL),
            &TransportHeader::new(0, 0, 0, 0, Opcode::Information),
            text,
        );
        self.queue_via(via, Bytes::from(frame.encode()));
    }

    /// What the probes want: messages sent, neighbors lost.
    fn poll_probes(&mut self) {
        let now = self.now;
        let mut to_send = Vec::new();
        let mut lost = Vec::new();
        for (via, inp3) in self.links.owns_mut() {
            let Some(probe) = &mut inp3.probe else {
                continue;
            };
            for action in probe.tick(now) {
                match action {
                    inp3::Action::Send(message) => to_send.push((via, message)),
                    inp3::Action::Lost => lost.push(via),
                }
            }
        }
        for (via, message) in to_send {
            self.send_rtt(via, &message);
        }
        for via in lost {
            info!(neighbor = %via.id, "INP3: neighbor lost, no answer to RTT");
            self.link_lost(via);
        }
    }

    /// What a broadcast on `port` is framed at: the smaller of the
    /// port's paclen and what NET/ROM was told to
    /// use, a broadcast being neither's to exceed.  An operator who
    /// lowers a slow or noisy port's paclen means it for these
    /// most of all, a broadcast being the frame most likely to be
    /// lost there.  A port that has gone leaves NET/ROM's own.
    fn broadcast_paclen(&self, port: port::Num) -> usize {
        let netrom = self.params.paclen.get();
        self.switch.mac(port).map_or(netrom, |mac| usize::from(mac.paclen().get()).min(netrom))
    }

    fn scope(&self, port: port::Num) -> Scope {
        match self.ports.get(&port).map(|p| p.broadcast).unwrap_or_default() {
            Broadcast::All => Scope::Everything,
            Broadcast::Own => Scope::OurOwn,
        }
    }

    fn owe(&mut self, via: Via<port::Num>, news: News) {
        if let Some(inp3) = self.links.own_mut(via) {
            inp3.due = inp3.due.max(Some(news));
        }
        self.ask_for_a_turn(via);
        self.flush(via);
    }

    fn owe_all(&mut self, news: News) {
        let linked: Vec<Via<port::Num>> = self.links.owns().map(|(via, _)| via).collect();
        for via in linked {
            self.owe(via, news);
        }
    }

    fn ask_for_a_turn(&mut self, via: Via<port::Num>) {
        if !self.answered() {
            return;
        }
        let Some(due) = self.links.own(via).and_then(|inp3| inp3.due) else {
            return;
        };
        let first = self.table.first_news(via, due, self.scope(via.port));
        let Some(inp3) = self.links.own_mut(via) else {
            return;
        };
        inp3.due = first.and(inp3.due);
        inp3.worse_since = first
            .filter(|first| *first == News::Worse)
            .map(|_| inp3.worse_since.unwrap_or(self.now));
        match first {
            Some(News::Worse) => self.links.turn_first(via),
            Some(News::New | News::Better | News::Repeated) => self.links.turn_in_order(via),
            None => {}
        }
    }

    fn negative_limit(&self, via: Via<port::Num>) -> NegativeLimit {
        self.measured.get(&via).copied().unwrap_or_default().negative_limit
    }

    fn give_up_slow_links(&mut self) {
        let now = self.now;
        let late: Vec<Via<port::Num>> = self
            .links
            .owns()
            .filter(|(via, inp3)| {
                inp3.gives_up_at(self.negative_limit(*via)).is_some_and(|at| at <= now)
            })
            .map(|(via, _)| via)
            .collect();
        for via in late {
            info!(neighbor = %via.id, port = %via.port,
                "INP3: the link takes no word of a lost route; the interlink starts over");
            self.link_lost(via);
        }
    }

    /// A frame for this node: to its circuit.
    fn on_local(&mut self, via: Via<port::Num>, frame: &Frame) {
        let origin = frame.network.origin().id();
        let dialled = frame.network.destination().id();
        self.on_transport(via, (origin, dialled), transport_of(via.port, origin, frame));
    }

    fn on_transport(
        &mut self,
        via: Via<port::Num>,
        (origin, dialled): (station::Id, station::Id),
        carried: Option<(TransportHeader, bytes::Bytes)>,
    ) {
        let Some((transport, info)) = carried else { return };
        if transport.opcode() == Opcode::Datagram {
            return self.datagram(origin, dialled, &transport, info);
        }
        self.fit(CircuitId::new(transport.circuit_index(), transport.circuit_id()));
        let demuxed =
            self.circuits.on_frame(self.now, origin, dialled, &transport, info, &self.params);
        self.demuxed(via, origin, dialled, demuxed);
    }

    fn datagram(
        &self,
        origin: station::Id,
        dialled: station::Id,
        transport: &TransportHeader,
        info: Bytes,
    ) {
        let family =
            transport.family().and_then(|f| netrom::wire::ClientFamily::new(f.family, f.id));
        let delivered = family.is_some_and(|family| {
            let received = netrom::wire::Received {
                at: jiff::Timestamp::now(),
                source: origin,
                destination: dialled,
                family,
                info,
            };
            self.switch.listeners().deliver_datagram(received)
        });
        if !delivered {
            crate::metrics::record_frame_dropped("netrom_datagram_unclaimed");
        }
    }

    /// What a frame from `origin`, heard from `via` for `dialled`, found.
    fn demuxed(
        &mut self,
        via: Via<port::Num>,
        origin: station::Id,
        dialled: station::Id,
        demuxed: Demuxed,
    ) {
        match demuxed {
            Demuxed::Asked(id, asked) => self.asked(id, via, dialled, asked),
            Demuxed::AskedAnew { ended, circuit, asked } => {
                info!(circuit = %ended.circuit, %origin, "the far end has forgotten the circuit");
                self.apply(ended.circuit, ended.local_node, origin, ended.effects);
                self.asked(circuit, via, dialled, asked);
            }
            Demuxed::On { circuit, local_node, effects } => {
                if let Some(served) = self.served.get_mut(&circuit) {
                    served.heard(self.now);
                }
                self.apply(circuit, local_node, origin, effects);
            }
            Demuxed::Unknown { named, answer } => self.unknown(via, origin, dialled, named, answer),
        }
    }

    /// A node's request for a circuit, heard from `via` for `dialled`:
    /// offered to the listeners.
    fn asked(&mut self, id: CircuitId, via: Via<port::Num>, dialled: station::Id, asked: Asked) {
        let Asked { node, user, window } = &asked;
        info!(circuit = %id, %node, %user, %window, %dialled, "circuit asked for");
        if self.quiescing.is_asked() {
            return self.drive(id, Circuit::refuse);
        }
        self.offer(id, via, dialled, asked);
    }

    /// A frame from `origin` named `named`, no circuit of ours: it is
    /// told so, when there is an answer to tell it with, from what it
    /// dialled, back the way frames to it go.
    fn unknown(
        &mut self,
        via: Via<port::Num>,
        origin: station::Id,
        dialled: station::Id,
        named: CircuitId,
        answer: Option<TransportHeader>,
    ) {
        debug!(from = %origin, circuit = %named, ?answer, "frame for no circuit of ours");
        let Some(transport) = answer else {
            return;
        };
        let frame = Frame::new(
            NetworkHeader::new(dialled.into(), origin.into(), self.ttl),
            &transport,
            &[],
        );
        let hop = self.table.hop(origin).map_or(via, |hop| hop.via());
        self.send_by(Some(hop), origin, &frame);
    }

    /// A NODES broadcast heard: a NET/ROM UI frame to the NODES
    /// address.
    fn on_nodes(&mut self, via: Via<port::Num>, info: &[u8]) {
        let Some(policy) = self.policy(via.port) else {
            return;
        };
        let nodes = match Nodes::parse(info) {
            Ok(nodes) => nodes,
            Err(e) => {
                debug!(from = %via.id, error = %e, "NODES that does not parse");
                return;
            }
        };
        debug!(from = %via.id, port = %via.port, entries = nodes.entries.len(), "NODES heard");
        self.table.heard_nodes(via, policy, &nodes);
    }

    fn on_addresses(&mut self, addresses: Addresses) {
        match addresses {
            Addresses::Advertise { address, alias, quality } => {
                info!(%address, %alias, %quality, "advertising");
                self.table.advertise(address, alias, quality);
            }
            Addresses::Withdraw { address, alias } => {
                self.table.withdraw(address, alias);
            }
            Addresses::Further(addresses) => {
                self.table.addresses_are(addresses);
            }
        }
    }

    fn on_report(&self, report: Report) {
        match report {
            Report::Routes(reply) => drop(reply.send(self.snapshot())),
            Report::Links(reply) => drop(reply.send(self.links.listed())),
        }
    }

    fn on_command(&mut self, command: Command) {
        match command {
            Command::Connect { call, session, placed } => {
                let _ = placed.send(self.connect(&call, *session));
            }
            Command::Addresses(addresses) => self.on_addresses(addresses),
            Command::Report(report) => self.on_report(report),
            Command::PortsStarted => self.place_every_kept(),
            Command::Announce => self.announced_on.clear(),
            Command::Route(command) => self.on_route(command),
            Command::Datagram { destination, family, info, sent } => {
                let _ = sent.send(self.send_datagram(destination, family, &info));
            }
            Command::Quiesce(down) => self.quiescing.ask(down),
            Command::Shutdown => unreachable!("handled by the loop"),
        }
    }

    fn send_datagram(
        &mut self,
        destination: station::Id,
        family: netrom::wire::ClientFamily,
        info: &[u8],
    ) -> Result<(), NotSent> {
        let via = self.table.hop(destination).map(|hop| hop.via()).ok_or(NotSent::NoRoute)?;
        if let Some(most) = self.own_info_carried(via).filter(|&most| info.len() > most) {
            return Err(NotSent::TooLong { most });
        }
        let network = NetworkHeader::new(self.node.into(), destination.into(), self.ttl);
        let frame = Frame::new(network, &TransportHeader::datagram(family.family(), 0, 0), info);
        self.send_via(via, Bytes::from(frame.encode())).then_some(()).ok_or(NotSent::NoRoom)
    }

    fn connect(&mut self, call: &Call, session: Attachment) -> Result<Reached, NotPlaced> {
        if self.quiescing.is_asked() {
            return Err(NotPlaced::Stopping);
        }
        let first_hop = call.through.map(|hop| self.first_hop(hop)).transpose()?;
        let node = self.node_called(call.called, first_hop)?;
        let user = call.user;
        let params = tuned(&self.params, &call.settings);
        let origin = self.origin(call.from);
        let reached = Reached { node, origin, window: params.window };
        if first_hop.is_none() && self.table.is_our_own(node) {
            info!(%node, %user, "a circuit to ourselves, over the loopback");
            self.hand_over(reached, user, session, call.settings.clone());
            return Ok(reached);
        }
        if first_hop.is_none() && self.table.hop(node).is_none() {
            info!(%node, %user, "no route for a circuit");
            return Err(NotPlaced::NoRoute);
        }
        let Ok((id, effects)) = self.circuits.connect(node, user, origin, params) else {
            warn!(%node, %user, "every NET/ROM circuit name is in use");
            return Err(NotPlaced::Full);
        };
        self.served.insert(id, Served::new(session));
        if let Some(via) = first_hop {
            self.first_hops.insert(id, via);
        }
        self.send_as_asked(id, &call.settings);
        self.fit(id);
        info!(circuit = %id, %node, %user, "circuit requested");
        if let Some(via) = self.hop(id, node)
            && self.links.is_up(via)
            && let Some(served) = self.served.get(&id)
        {
            served.progress(Progress::Linked(self.links.key(via)));
        }
        self.apply(id, origin, node, effects);
        Ok(reached)
    }

    fn origin(&self, from: Option<station::Id>) -> station::Id {
        from.filter(|&at| self.table.is_our_own(at)).unwrap_or(self.node)
    }

    fn first_hop(&self, hop: FirstHop) -> Result<Via<port::Num>, NotPlaced> {
        if let Some(port) = hop.port {
            let via = Via { id: hop.neighbor, port };
            return if self.ports.contains_key(&port) { Ok(via) } else { Err(NotPlaced::NoRoute) };
        }
        let mut known = self.table.neighbors().map(|n| n.via).filter(|via| via.id == hop.neighbor);
        let via = known.next().ok_or(NotPlaced::NoRoute)?;
        if known.next().is_some() { Err(NotPlaced::SeveralPorts) } else { Ok(via) }
    }

    fn node_called(
        &self,
        called: netrom::wire::Called,
        through: Option<Via<port::Num>>,
    ) -> Result<station::Id, NotPlaced> {
        let alias = match called {
            netrom::wire::Called::Alias(alias) => alias,
            netrom::wire::Called::Node(node) => return Ok(node),
        };
        let here = || self.table.advertised_here(alias).filter(|_| through.is_none());
        here().or_else(|| self.table.advertising(alias, through)).ok_or(NotPlaced::NoRoute)
    }

    fn hand_over(
        &self,
        Reached { node, origin, window }: Reached,
        user: station::Id,
        session: Attachment,
        asked: Settings<Setting>,
    ) {
        let through = LinkKey { port: port::LOCAL, remote: self.node, local: self.node };
        let refused = session::Closed::Normal;
        crate::loopback::hand_over(
            self.switch.listeners(),
            session,
            node,
            refused,
            asked,
            |held| Incoming::Circuit {
                node: origin,
                user,
                dialled: node,
                window: window.get(),
                through,
                held,
            },
        );
    }

    fn hop(&self, id: CircuitId, remote: station::Id) -> Option<Via<port::Num>> {
        let given = self.first_hops.get(&id).copied();
        given.or_else(|| self.table.hop(remote).map(|hop| hop.via()))
    }

    fn link_beneath(&self, id: CircuitId, remote: station::Id) -> Option<LinkKey> {
        self.hop(id, remote).map(|via| self.links.key(via))
    }

    fn on_route(&mut self, command: RouteCommand) {
        match command {
            RouteCommand::Lock { route, told } => {
                let via = route.via();
                self.table.lock(via, worth(&route, &self.ports, self.node_quality));
                if !self.links.is_kept(via) {
                    self.keep_up(via);
                }
                match (route.inp3, &self.inp3) {
                    (Some(settings), Some(_)) => self.measure(via, settings),
                    _ => {
                        self.measured.remove(&via);
                    }
                }
                self.tell_switch_neighbors();
                let _ = told.send(());
            }
            RouteCommand::Unlock(via) => {
                self.table.unlock(via);
                self.measured.remove(&via);
                self.links.keep_no_longer(via);
            }
            RouteCommand::Forget { node, reply } => {
                let _ = reply.send(self.table.forget(node));
            }
        }
    }

    fn measure(&mut self, via: Via<port::Num>, settings: Inp3Settings) {
        self.measured.insert(via, settings);
        if self.links.is_up(via) {
            self.start_probe(via);
        }
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            destinations: self
                .table
                .destinations()
                .flat_map(|d| {
                    // An INP3 route is reported at the quality it is
                    // worth, and by its hops and time.
                    let inp3 = d.inp3_routes().iter().filter_map(move |r| {
                        let Metric::Reachable { time, hops } = r.metric else {
                            return None;
                        };
                        Some(Destination {
                            station: d.id,
                            aliases: d.aliases().collect(),
                            neighbor: r.via.id,
                            port: r.via.port,
                            quality: inp3_quality(r.metric)?,
                            word: Word::Inp3 { hops: hops.get(), time: time.duration() },
                        })
                    });
                    let netrom = d.routes().iter().map(move |r| Destination {
                        station: d.id,
                        aliases: d.aliases().collect(),
                        neighbor: r.via.id,
                        port: r.via.port,
                        quality: r.quality,
                        word: Word::Netrom { obsolescence: r.obsolescence },
                    });
                    inp3.chain(netrom)
                })
                .collect(),
            neighbors: self
                .table
                .neighbors()
                .map(|n| Neighbor {
                    station: n.via.id,
                    port: n.via.port,
                    quality: n.quality,
                    locked: n.locked,
                    inp3: self.measured.contains_key(&n.via),
                })
                .collect(),
        }
    }

    // --- circuits ---

    /// Do something with a circuit, and what it produces.
    fn drive(&mut self, id: CircuitId, act: impl FnOnce(&mut Circuit) -> Effects) {
        self.fit(id);
        let Some(circuit) = self.circuits.get(id) else {
            return;
        };
        let (local, remote) = (circuit.local_node(), circuit.remote_node());
        if let Some(effects) = self.circuits.drive(id, act) {
            self.apply(id, local, remote, effects);
        }
    }

    fn fit(&mut self, id: CircuitId) {
        let Some(node) = self.circuits.get(id).map(Circuit::remote_node) else {
            return;
        };
        let least = match self.first_hops.get(&id) {
            Some(&via) => self.own_info_carried(via),
            None => self.table.ways(node).filter_map(|via| self.own_info_carried(via)).min(),
        };
        if let Some(info) = least {
            self.circuits.fit(id, NonZeroUsize::new(info).unwrap_or(NonZeroUsize::MIN));
        }
        if let Some(info) = self.hop(id, node).and_then(|via| self.stream_info_carried(via)) {
            self.circuits.fit_stream(id, NonZeroUsize::new(info).unwrap_or(NonZeroUsize::MIN));
        }
        self.circuits.set_hold_limit(id, self.hold_limit(id, node));
    }

    fn fit_streams(&mut self) {
        let is_stream = |circuit: &&Circuit| circuit.cut_size().is_some();
        let streams: Vec<CircuitId> =
            self.circuits.iter().filter(is_stream).map(Circuit::local).collect();
        for id in streams {
            self.fit(id);
            let size = self.circuits.get(id).and_then(Circuit::cut_size);
            if let (Some(size), Some(served)) = (size, self.served.get_mut(&id)) {
                served.report_cut_size(size);
            }
        }
    }

    fn send_as_asked(&mut self, id: CircuitId, settings: &[Setting]) {
        if wire::Kind::of(settings) == wire::Kind::Stream
            && let Some(circuit) = self.circuits.get(id)
        {
            let hold_limit = self.hold_limit(id, circuit.remote_node());
            self.circuits.send_as_stream(id, hold_limit);
        }
    }

    fn hold_limit(&self, id: CircuitId, remote: station::Id) -> Duration {
        self.hop(id, remote)
            .and_then(|via| self.switch.t2_on(via.port))
            .unwrap_or(self.params.ack_delay)
    }

    fn may_cut(&self, circuit: &Circuit, cleared: Option<port::Num>) -> bool {
        self.hop(circuit.local(), circuit.remote_node())
            .is_none_or(|via| self.links.may_cut(via, cleared, &self.switch, self.now))
    }

    fn next_cut(&self) -> Option<Instant> {
        let may_cut = self.circuits.iter().filter(|circuit| self.may_cut(circuit, None));
        may_cut.filter_map(Circuit::next_cut).min()
    }

    fn cut_streams(&mut self, cleared: Option<port::Num>) {
        self.fit_streams();
        let now = self.now;
        let due: Vec<CircuitId> = self
            .circuits
            .iter()
            .filter(|circuit| circuit.next_cut().is_some_and(|at| at <= now))
            .filter(|circuit| self.may_cut(circuit, cleared))
            .map(Circuit::local)
            .collect();
        for id in due {
            self.drive(id, |c| c.cut(now));
        }
    }

    fn info_carried(&self, via: Via<port::Num>) -> Option<usize> {
        let unit = self.links.unit_carried(via, &self.switch)?;
        Some(unit.saturating_sub(Frame::HEADERS_LEN))
    }

    fn own_info_carried(&self, via: Via<port::Num>) -> Option<usize> {
        let unit = self.links.own_unit_carried(via, &self.switch)?;
        Some(unit.saturating_sub(Frame::HEADERS_LEN))
    }

    fn stream_info_carried(&self, via: Via<port::Num>) -> Option<usize> {
        let unit = self.links.stream_unit_carried(via, &self.switch)?;
        Some(unit.saturating_sub(Frame::HEADERS_LEN))
    }

    /// What a circuit produced: frames to its node, timers, and word
    /// to its session.  The node stays active in the table while any
    /// circuit to it is open, so a full table does not evict the route
    /// the circuit is using.
    fn apply(&mut self, id: CircuitId, local: station::Id, remote: station::Id, effects: Effects) {
        let now = self.now;
        debug!(
            circuit = %id, %remote, frames = effects.transmit.len(),
            t1 = ?effects.timers.t1, t2 = ?effects.timers.t2,
            indications = effects.indications.len(), "circuit effects"
        );
        if !effects.transmit.is_empty() {
            self.report_asking(id);
        }
        self.timers.change(Timer::T1(id), effects.timers.t1, now);
        self.timers.change(Timer::T2(id), effects.timers.t2, now);
        self.timers.change(Timer::Busy(id), effects.timers.busy, now);
        self.timers.change(Timer::Idle(id), effects.timers.idle, now);
        self.report_figures(id, &effects);
        for out in effects.transmit {
            let frame = Frame::new(
                NetworkHeader::new(local.into(), remote.into(), self.ttl),
                &out.header,
                &out.info,
            );
            self.send_by(self.hop(id, remote), remote, &frame);
        }
        for indication in effects.indications {
            match indication {
                Indication::Connected { window } => {
                    info!(circuit = %id, %remote, %window, "circuit up");
                    let through = self.link_beneath(id, remote);
                    let window = window.into();
                    self.deliver(id, Received::Connected(Established::Netrom { window, through }));
                }
                Indication::Data { data, more_follows } => {
                    let piece = Piece { data, qualified: false, more: more_follows };
                    self.hand(id, |served| served.piece(piece));
                }
                Indication::Closed(why) => {
                    info!(circuit = %id, %remote, %why, "circuit closed");
                    self.timers.cancel(Timer::T1(id));
                    self.timers.cancel(Timer::T2(id));
                    self.timers.cancel(Timer::Busy(id));
                    self.timers.cancel(Timer::Idle(id));
                    let why = match why {
                        transport::Closed::Timeout
                        | transport::Closed::Idle
                        | transport::Closed::Local
                            if self.quiescing.is_asked() =>
                        {
                            session::Closed::DaemonShutdown
                        }
                        transport::Closed::Timeout => session::Closed::Timeout,
                        transport::Closed::Idle => session::Closed::Idle,
                        transport::Closed::Reset => session::Closed::Reset,
                        transport::Closed::CutOff => session::Closed::LinkFailure,
                        transport::Closed::Local => session::Closed::Local,
                        transport::Closed::Refused | transport::Closed::Peer => {
                            session::Closed::Normal
                        }
                    };
                    self.holding.abandon(id, why);
                    self.session_closed(id, why);
                }
            }
        }
        self.settle(id);
    }

    fn report_figures(&mut self, id: CircuitId, effects: &Effects) {
        let Some(served) = self.served.get_mut(&id) else {
            return;
        };
        effects.transmit.iter().for_each(|out| served.sent(out.header.nak()));
        match self.circuits.get(id) {
            Some(circuit) => {
                served.report_call(Some(reported_call(circuit, &self.timers)));
                served.acknowledged(circuit.messages_acknowledged());
                if let Some(size) = circuit.cut_size() {
                    served.report_cut_size(size);
                }
                served.report(circuit.sent_again(), sending(circuit));
            }
            None => served.report_frames(),
        }
    }

    fn report_links_beneath(&mut self) {
        for circuit in self.circuits.iter() {
            let id = circuit.local();
            let through = self.link_beneath(id, circuit.remote_node());
            if let Some(through) = through
                && let Some(served) = self.served.get_mut(&id)
            {
                served.report_through(through);
            }
        }
    }

    fn established(&self, id: CircuitId) -> Option<Established> {
        let circuit = self.circuits.get(id)?;
        let through = self.link_beneath(id, circuit.remote_node());
        Some(Established::Netrom { window: circuit.window().into(), through })
    }

    fn asking(&self, via: Via<port::Num>) -> impl Iterator<Item = &Served> {
        self.served.iter().filter_map(move |(id, served)| {
            let circuit = self.circuits.get(*id)?;
            circuit.attempt()?;
            (self.hop(*id, circuit.remote_node())? == via).then_some(served)
        })
    }

    fn report_asking(&self, id: CircuitId) {
        if let Some(Attempt { number, of }) = self.circuits.get(id).and_then(Circuit::attempt)
            && let Some(served) = self.served.get(&id)
        {
            served.progress(Progress::Attempt { number, of });
        }
    }

    fn settle(&mut self, id: CircuitId) {
        let in_use = self.circuits.iter().map(Circuit::remote_node).collect();
        self.table.set_active(&in_use);
        if self.circuits.get(id).is_none() {
            self.first_hops.remove(&id);
        }
    }

    /// Offer a node's request to the listeners: taken, it is accepted;
    /// not, it is refused.
    fn offer(
        &mut self,
        id: CircuitId,
        via: Via<port::Num>,
        dialled: station::Id,
        Asked { node, user, window }: Asked,
    ) {
        let held = self.holding.hold(id, ());
        let call = Incoming::Circuit {
            node,
            user,
            dialled,
            window: window.get(),
            through: self.links.key(via),
            held,
        };
        if let Err(why) = self.switch.listeners().offer(call) {
            info!(%node, %user, %dialled, ?why, "nobody listens for the circuit");
            self.not_taken(id, why);
        }
    }

    fn not_taken(&mut self, id: CircuitId, why: NotTaken) {
        self.holding.release(id);
        match why {
            NotTaken::Refused => self.drive(id, Circuit::refuse),
            NotTaken::Dropped => {
                self.circuits.forget(id);
                self.settle(id);
            }
        }
    }

    fn poll_answers(&mut self) {
        while let Some(answer) = self.holding.next() {
            match answer {
                served::Answer::Accept(id, (), reply, settings) => {
                    reply.send(self.accept_held(id, &settings));
                }
                served::Answer::Refuse(id, (), _) => self.drive(id, Circuit::refuse),
            }
        }
    }

    fn accept_held(&mut self, id: CircuitId, settings: &[Setting]) -> Option<session::Session> {
        if !self.circuits.get(id).is_some_and(Circuit::awaits_accept) {
            return None;
        }
        let (attachment, session) = session::attach();
        self.served.insert(id, Served::new(attachment));
        let params = tuned(&self.params, settings);
        self.send_as_asked(id, settings);
        self.drive(id, |c| {
            c.run_as(params);
            c.accept()
        });
        if let Some(established) = self.established(id) {
            self.deliver(id, Received::Connected(established));
        }
        Some(session)
    }

    // --- links ---

    fn send_by(&mut self, hop: Option<Via<port::Num>>, node: station::Id, frame: &Frame) {
        if let Some(via) = hop {
            self.send_via(via, Bytes::from(frame.encode()));
        } else {
            warn!(%node, "no route; frame dropped");
            crate::metrics::record_frame_dropped("netrom_no_route");
        }
    }

    /// The link to a neighbor, placed if there is none; whether there
    /// is one to send on.
    fn open_link(&mut self, via: Via<port::Num>) -> bool {
        self.place_link(via, None)
    }

    /// A frame down the link to a neighbor, placing the link if there
    /// is none and queueing while it is not ready.
    fn send_via(&mut self, via: Via<port::Num>, bytes: Bytes) -> bool {
        if self.links.queued(via) >= LINK_QUEUE {
            warn!(neighbor = %via.id, "link queue full; frame dropped");
            crate::metrics::record_frame_dropped("netrom_link_full");
            return false;
        }
        self.queue_via(via, bytes)
    }

    fn queue_via(&mut self, via: Via<port::Num>, bytes: Bytes) -> bool {
        if !self.open_link(via) {
            crate::metrics::record_frame_dropped("netrom_no_link");
            return false;
        }
        self.links.queue(via, bytes);
        self.flush(via);
        true
    }

    // --- timers ---

    fn fire_timers(&mut self) {
        let now = self.now;
        while let Some(timer) = self.timers.take_due(now) {
            debug!(?timer, "timer fired");
            match timer {
                Timer::T1(id) => self.drive(id, |c| c.t1_expired(now)),
                Timer::T2(id) => self.drive(id, Circuit::t2_expired),
                Timer::Busy(id) => self.drive(id, |c| c.busy_expired(now)),
                Timer::Idle(id) => self.drive(id, Circuit::idle_expired),
                Timer::Nodes(timer) => self.fire_nodes(timer),
                Timer::Inp3(timer) => self.fire_inp3(timer),
            }
        }
        self.relink_due();
    }

    fn fire_nodes(&mut self, timer: NodesTimer) {
        let again = match timer {
            NodesTimer::Age => {
                self.table.age();
                self.table.forget_unused_neighbors(|via| self.links.own(via).is_some());
                self.broadcast_interval
            }
            NodesTimer::Broadcast(port) => {
                if !self.answered() {
                    debug!(node = %self.node, %port, "nothing answers at the node; no NODES");
                }
                self.announced_on.remove(&port);
                interval_on(port, &self.ports, self.broadcast_interval)
            }
        };
        self.timers.set(Timer::Nodes(timer), self.now + again);
    }

    fn fire_inp3(&mut self, timer: Inp3Timer) {
        let Some(inp3) = &self.inp3 else {
            return;
        };
        let (negative, positive, refresh) =
            (inp3.negative_delay, inp3.positive_delay, inp3.rif_interval);
        let again = match timer {
            Inp3Timer::Negative => {
                self.owe_all(News::New);
                negative
            }
            Inp3Timer::Positive => {
                self.owe_all(News::Better);
                positive
            }
            Inp3Timer::Refresh => {
                self.table.age_inp3_aliases();
                let neighbors: Vec<_> = self.table.neighbors().map(|n| n.via).collect();
                neighbors.into_iter().for_each(|via| self.table.refresh(via));
                self.owe_all(News::Repeated);
                refresh
            }
        };
        self.timers.set(Timer::Inp3(timer), self.now + again);
    }

    /// Whether anything answers at the node's NET/ROM callsign.
    ///
    /// NODES and RIFs name the node by that callsign, and a neighbor
    /// that hears them places circuits there, so a node nothing
    /// answers at announces nothing.
    fn answered(&self) -> bool {
        self.switch.listeners().listens_at(Kind::Netrom, Called::Station(self.node))
    }

    fn announce(&mut self) {
        let can_send: BTreeSet<port::Num> =
            self.ports.keys().copied().filter(|&port| self.switch.can_send(port)).collect();
        self.announced_on.retain(|port| can_send.contains(port));
        if !self.answered() {
            return;
        }
        for (&port, policy) in &self.ports {
            if !can_send.contains(&port) || self.announced_on.contains(&port) {
                continue;
            }
            let paclen = self.broadcast_paclen(port);
            let bodies = match policy.broadcast {
                Broadcast::All => self.table.nodes_for(port, paclen),
                Broadcast::Own => self.table.own_nodes(paclen),
            };
            for body in bodies {
                let frame = urf::ax25::codec::Frame::ui(
                    switch::nodes_address(),
                    self.node,
                    &[],
                    Pid::NetRom,
                    &body,
                );
                self.switch.transmit_on_port(port, &frame, None);
            }
            debug!(%port, "NODES sent");
        }
        self.announced_on = can_send;
    }

    /// Every circuit told packetd is going, every link let go.
    fn shutdown(&mut self) {
        for (_, mut served) in std::mem::take(&mut self.served) {
            served.finish(session::Closed::DaemonShutdown);
        }
        let ids: Vec<CircuitId> = self.circuits.iter().map(Circuit::local).collect();
        for id in ids {
            self.drive(id, Circuit::disconnect);
        }
        self.links.clear();
    }
}

/// The table's record of an INP3 neighbor: `transport`,
/// and the limits it stated in its RTT message's flags.
fn peer_of(probe: &Probe, transport: Duration) -> Peer {
    let flags = probe.neighbor().map(|about| &about.flags);
    let max_hops = flags.and_then(|flags| flags.max_hops);
    let max_rtt = flags.and_then(|flags| flags.max_rtt);
    Peer::new(transport, max_hops, max_rtt)
}

fn fitted_rtt(via: Via<port::Num>, carried: Option<usize>, text: &[u8]) -> Option<&[u8]> {
    let Some(carried) = carried else {
        return Some(text);
    };
    let fitted = inp3::fitted(text, carried);
    if fitted.is_none() {
        warn!(neighbor = %via.id, port = %via.port, carried,
            "INP3: an RTT message is longer than the link carries, and is not sent");
    }
    fitted
}

fn transport_of(
    port: port::Num,
    origin: station::Id,
    frame: &Frame,
) -> Option<(TransportHeader, Bytes)> {
    match frame.transport() {
        Ok(read) => Some(read),
        // Worth an operator's attention rather than a debug line:
        // the neighbor is speaking NET/ROM and waiting, and the
        // only answer it would otherwise get is a timeout.
        Err(header::Error::ServiceByNumber { service }) => {
            warn!(
                from = %origin, %port, service,
                "a node asked for a NET/ROM service by number \
                 (LinBPQ's CREQX); this station addresses a service \
                 by callsign"
            );
            crate::metrics::record_frame_dropped("netrom_service_by_number");
            None
        }
        Err(e) => {
            debug!(from = %origin, %port, error = %e, "not a NET/ROM transport header");
            None
        }
    }
}

impl Linked<Inp3Link> for Router {
    const FIRST_TRIES: Option<NonZeroU8> = Some(RELINK_TRIES);

    fn links(&mut self) -> &mut Links<Inp3Link> {
        &mut self.links
    }

    fn switch(&self) -> &switch::Handle {
        &self.switch
    }

    fn now(&self) -> Instant {
        self.now
    }

    fn relink_after(&self) -> Duration {
        RELINK
    }

    fn uses(&self, via: Via<port::Num>) -> bool {
        self.circuits.iter().any(|c| self.hop(c.local(), c.remote_node()) == Some(via))
    }

    fn turn(&mut self, via: Via<port::Num>, turn: Turn) {
        let Some(inp3) = self.links.own_mut(via) else {
            return;
        };
        inp3.worse_since = None;
        let Some(due) = inp3.due else {
            return;
        };
        if !self.answered() || self.quiescing.is_asked() {
            return;
        }
        let on_port = self.broadcast_paclen(via.port);
        let on_link = self.links.own_unit_carried(via, &self.switch).unwrap_or(on_port);
        let (scope, paclen) = (self.scope(via.port), on_port.min(on_link));
        if let Some(rif) = self.table.next_rif(via, due, scope, paclen) {
            debug!(neighbor = %via.id, ?due, rips = rif.rips.len(), "RIF sent");
            turn.send(Bytes::from(rif.encode()));
            self.ask_for_a_turn(via);
        } else if let Some(inp3) = self.links.own_mut(via) {
            inp3.due = None;
        }
    }

    fn link_up(&mut self, via: Via<port::Num>) {
        info!(neighbor = %via.id, port = %via.port, "link to neighbor up");
        let linked = Progress::Linked(self.links.key(via));
        self.asking(via).for_each(|served| served.progress(linked));
        self.flush(via);
        if self.measured.contains_key(&via) {
            self.start_probe(via);
        }
    }

    fn link_lost(&mut self, via: Via<port::Num>) {
        self.links.forget(via);
        let on_it: Vec<(CircuitId, station::Id)> = self
            .circuits
            .iter()
            .filter(|c| c.attempt().is_none())
            .map(|c| (c.local(), c.remote_node()))
            .filter(|&(id, remote)| self.hop(id, remote) == Some(via))
            .collect();
        for (id, remote) in on_it {
            self.first_hops.remove(&id);
            if !self.table.has_way_besides(remote, via) {
                self.drive(id, Circuit::cut_off);
            }
        }
        self.table.link_lost(via);
        self.table.interlink_lost(via);
        self.relink_later(via);
    }
}

#[cfg(test)]
mod tests;

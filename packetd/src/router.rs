// SPDX-License-Identifier: MIT

//! The NET/ROM router: one thread that owns the routing table, the
//! circuits, and the node's links to its neighbours.
//!
//! Everything NET/ROM in the daemon passes through here.  Frames
//! tapped off links come in as [`switch::Tapped`]; the table says
//! whether each is for this node, for a neighbour, or spent, and a
//! frame for this node goes to its circuit.  NODES broadcasts heard
//! come by the datagram table and teach the routing table; on the
//! broadcast interval the table is aged and what it knows goes out on
//! every port that does NET/ROM.  A frame for a neighbour, ours or
//! forwarded, goes down the link to that neighbour: the one its NET/ROM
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
//! neighbour has its link placed at start and a probe on it, and a
//! neighbour that probes us is INP3 by that.  RTT messages to us are
//! reflected; our own reflections measure the interlink, which once
//! established is told everything, and RIFs off links teach the table.
//! Every ten seconds the neighbours are told of new nodes and routes
//! that got worse, and the negatives are then forgotten; every five
//! minutes of routes that got better; every hour of everything.  A
//! neighbour whose probe goes unanswered is lost: its routes go, and
//! the others are told at once.
//!
//! Design: [architecture](../docs/design/ax25-netrom-architecture.md)

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::{Duration, Instant};

use bytes::Bytes;
use protocol::ax25::Pid;
use protocol::netrom::frame::Frame;
use protocol::netrom::header::{self, NetworkHeader, Opcode, TransportHeader};
use protocol::netrom::inp3::{
    self, Flags, Measured, Probe, ProbeParams, Rif, RttMessage, TargetTime,
};
use protocol::netrom::routing::{
    Alias, Hop, Inp3Params, Nodes, Peer, Port as PortPolicy, Quality, Routed, Table, Telling, Via,
    inp3_quality,
};
use protocol::netrom::transport::{
    self, Circuit, CircuitId, Circuits, Demuxed, Effects, Indication, TimerChange,
};
use protocol::station;
use tracing::{debug, info, warn};

use crate::config::{Inp3Config, NetromConfig, PortNetrom};
use crate::datagram::{Addressing, Datagram};
use crate::listener::Incoming;
use crate::port;
use crate::session::{self, Attachment, NotTaken, Received, Request};
use crate::switch::{self, Tapped};

/// The most frames held for a neighbour whose link is not ready.
const LINK_QUEUE: usize = 64;

/// Pieces a circuit may have waiting for its window before the router
/// stops taking the session's writes.
const CIRCUIT_QUEUE: usize = 8;

/// How often the router looks at what it polls: the neighbour links'
/// readers and the NODES heard.
const POLL: Duration = Duration::from_millis(200);

/// The first NODES broadcast goes out this long after start, so the
/// ports are up to send it.
const FIRST_BROADCAST: Duration = Duration::from_secs(2);

/// T1's floor and ceiling for a circuit.
const MIN_RTO: Duration = Duration::from_secs(3);
const MAX_RTO: Duration = Duration::from_secs(600);

/// What our RTT messages say we are.
const SOFTWARE: [u8; 9] = *b"UKZA0001 ";

/// A round trip longer than this is not believed (LinBPQ).
const BELIEVABLE_RTT: Duration = Duration::from_secs(60);

// ---------------------------------------------------------------------------
// The handle
// ---------------------------------------------------------------------------

/// The session server's way to the router.
#[derive(Clone)]
pub(crate) struct Handle {
    commands: crossbeam_channel::Sender<Command>,
}

/// The router is gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NoRouter;

/// Whose word the route to a node is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Routing {
    Netrom,
    Inp3,
}

enum Command {
    /// A circuit to `node` for `user`; what becomes of it is said on
    /// the attachment, and whose word the route is on `routing`.
    Connect {
        node: station::Id,
        user: station::Id,
        session: Attachment,
        routing: tokio::sync::oneshot::Sender<Option<Routing>>,
    },
    Advertise {
        callsign: station::Id,
        alias: Alias,
        quality: Quality,
    },
    Withdraw {
        callsign: station::Id,
    },
    Routes {
        reply: tokio::sync::oneshot::Sender<Snapshot>,
    },
    Shutdown,
}

/// The table, as `Routes` reports it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Snapshot {
    pub(crate) destinations: Vec<Destination>,
    pub(crate) neighbours: Vec<Neighbour>,
}

/// One route to one node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Destination {
    pub(crate) station: station::Id,
    pub(crate) alias: Alias,
    pub(crate) neighbour: station::Id,
    pub(crate) port: port::Id,
    pub(crate) quality: Quality,
    /// Whose word the route is, and what that protocol says of it.
    pub(crate) word: Word,
}

/// What a route's protocol says of it: NET/ROM counts down to
/// forgetting it, INP3 measures it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Word {
    Netrom { obsolescence: u8 },
    Inp3 { hops: u8, time: TargetTime },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Neighbour {
    pub(crate) station: station::Id,
    pub(crate) port: port::Id,
    pub(crate) quality: Quality,
    pub(crate) locked: bool,
}

impl Handle {
    /// Open a circuit to `node` for `user`.  The session hears
    /// `Connected`, or `Closed` with why not; the other answer says
    /// whose word the route was, or that there was none.
    pub(crate) fn connect(
        &self,
        node: station::Id,
        user: station::Id,
    ) -> Result<
        (
            session::Session,
            tokio::sync::oneshot::Receiver<Option<Routing>>,
        ),
        NoRouter,
    > {
        let (attachment, session) = session::attach();
        let (routing, routed) = tokio::sync::oneshot::channel();
        self.commands
            .send(Command::Connect {
                node,
                user,
                session: attachment,
                routing,
            })
            .map_err(|_| NoRouter)?;
        Ok((session, routed))
    }

    /// Advertise `callsign` as an application of this node, under
    /// `alias`, at `quality`.
    pub(crate) fn advertise(&self, callsign: station::Id, alias: Alias, quality: Quality) {
        let _ = self.commands.send(Command::Advertise {
            callsign,
            alias,
            quality,
        });
    }

    /// No longer advertise `callsign`.
    pub(crate) fn withdraw(&self, callsign: station::Id) {
        let _ = self.commands.send(Command::Withdraw { callsign });
    }

    /// The table as it stands.
    pub(crate) async fn routes(&self) -> Result<Snapshot, NoRouter> {
        let (reply, answer) = tokio::sync::oneshot::channel();
        self.commands
            .send(Command::Routes { reply })
            .map_err(|_| NoRouter)?;
        answer.await.map_err(|_| NoRouter)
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
    pub(crate) config: NetromConfig,
    /// Each port's NET/ROM policy.
    pub(crate) ports: BTreeMap<port::Id, PortNetrom>,
    /// Where links send NET/ROM.
    pub(crate) tap: crossbeam_channel::Receiver<Tapped>,
}

/// Start the router on a thread of its own.
pub(crate) fn start(setup: Setup) -> std::io::Result<(Handle, std::thread::JoinHandle<()>)> {
    let (commands, commands_rx) = crossbeam_channel::unbounded();
    let nodes_rx = setup.switch.datagrams().subscribe(crate::datagram::Filter {
        protocols: [crate::datagram::Protocol::Ax25Ui].into_iter().collect(),
        ports: crate::listener::Ports::Every,
    });
    let thread = std::thread::Builder::new()
        .name("router".into())
        .spawn(move || Router::new(setup, commands_rx, nodes_rx).run())?;
    Ok((Handle { commands }, thread))
}

// ---------------------------------------------------------------------------
// The router
// ---------------------------------------------------------------------------

/// A link to a neighbour, as the router has it.
struct Link {
    /// The router's end, once the link exists.
    session: Option<(session::Reader, session::Writer)>,
    /// The link is up: what is queued may go.
    up: bool,
    /// Frames waiting for the link.
    queued: VecDeque<Bytes>,
    /// The INP3 measurement of the neighbour, where it is one.
    probe: Option<Probe>,
}

impl Link {
    fn new() -> Self {
        Self {
            session: None,
            up: false,
            queued: VecDeque::new(),
            probe: None,
        }
    }
}

/// A circuit's session, as the router serves it.
struct Served {
    attachment: Attachment,
    /// What the circuit delivered while the session had no room.
    pending: VecDeque<Bytes>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Timer {
    T1(CircuitId),
    T2(CircuitId),
    Broadcast,
    /// INP3: new nodes and routes that got worse are told.
    Inp3Negative,
    /// INP3: routes that got better are told.
    Inp3Positive,
    /// INP3: everything is told again.
    Inp3Refresh,
}

impl Timer {
    fn circuit(self) -> Option<(CircuitId, u8)> {
        match self {
            Self::T1(id) => Some((id, 1)),
            Self::T2(id) => Some((id, 2)),
            Self::Broadcast | Self::Inp3Negative | Self::Inp3Positive | Self::Inp3Refresh => None,
        }
    }
}

/// The timers, by deadline, with a way back from a circuit's to its
/// deadline so it can be stopped or moved.
#[derive(Default)]
struct Timers {
    by_deadline: BTreeMap<(Instant, u64), Timer>,
    of_circuit: BTreeMap<(CircuitId, u8), (Instant, u64)>,
    seq: u64,
}

impl Timers {
    fn set(&mut self, timer: Timer, at: Instant) {
        self.cancel(timer);
        self.seq += 1;
        self.by_deadline.insert((at, self.seq), timer);
        if let Some(key) = timer.circuit() {
            self.of_circuit.insert(key, (at, self.seq));
        }
    }

    fn cancel(&mut self, timer: Timer) {
        match timer.circuit() {
            Some(key) => {
                if let Some(deadline) = self.of_circuit.remove(&key) {
                    self.by_deadline.remove(&deadline);
                }
            }
            None => self.by_deadline.retain(|_, t| *t != timer),
        }
    }

    fn change(&mut self, timer: Timer, change: Option<TimerChange>, now: Instant) {
        match change {
            Some(TimerChange::Start(after)) => self.set(timer, now + after),
            Some(TimerChange::Stop) => self.cancel(timer),
            None => {}
        }
    }

    fn next(&self) -> Option<Instant> {
        self.by_deadline.keys().next().map(|(at, _)| *at)
    }

    fn expired(&mut self, now: Instant) -> Vec<Timer> {
        let mut fired = Vec::new();
        while let Some((&(at, seq), &timer)) = self.by_deadline.iter().next() {
            if at > now {
                break;
            }
            self.by_deadline.remove(&(at, seq));
            if let Some(key) = timer.circuit() {
                self.of_circuit.remove(&key);
            }
            fired.push(timer);
        }
        fired
    }
}

struct Router {
    switch: switch::Handle,
    node: station::Id,
    ttl: u8,
    /// INP3, where the node does it.
    inp3: Option<Inp3Config>,
    /// Configured INP3 neighbours: links placed at start and probed.
    inp3_neighbours: BTreeSet<Via<port::Id>>,
    params: transport::Params,
    node_quality: Quality,
    broadcast_interval: Duration,
    ports: BTreeMap<port::Id, PortNetrom>,
    table: Table<port::Id>,
    circuits: Circuits,
    links: BTreeMap<Via<port::Id>, Link>,
    served: BTreeMap<CircuitId, Served>,
    timers: Timers,
    tap: crossbeam_channel::Receiver<Tapped>,
    commands: crossbeam_channel::Receiver<Command>,
    nodes_heard: tokio::sync::mpsc::Receiver<Datagram>,
    nodes_call: station::Id,
    /// The neighbours the switch was last told of.
    told_switch: BTreeSet<Via<port::Id>>,
}

impl Router {
    fn new(
        setup: Setup,
        commands: crossbeam_channel::Receiver<Command>,
        nodes_heard: tokio::sync::mpsc::Receiver<Datagram>,
    ) -> Self {
        let config = setup.config;
        let mut table = Table::new(protocol::netrom::routing::Params {
            node: setup.node,
            alias: setup.alias,
            obsolescence_init: config.obsolescence_init,
            min_quality: config.min_quality,
            max_destinations: usize::from(config.max_destinations),
            inp3: config.inp3.as_ref().map(|inp3| Inp3Params {
                max_hops: inp3.max_hops,
                max_time: TargetTime::from_duration(inp3.max_rtt),
                ..Inp3Params::default()
            }),
        });
        let mut inp3_neighbours = BTreeSet::new();
        for route in &config.routes {
            let via = Via {
                id: route.neighbor,
                port: route.port,
            };
            table.lock(via, route.quality);
            if route.inp3 && config.inp3.is_some() {
                inp3_neighbours.insert(via);
            }
        }
        let now = Instant::now();
        let mut timers = Timers::default();
        timers.set(Timer::Broadcast, now + FIRST_BROADCAST);
        if let Some(inp3) = &config.inp3 {
            timers.set(Timer::Inp3Negative, now + inp3.negative_delay);
            timers.set(Timer::Inp3Positive, now + inp3.positive_delay);
            timers.set(Timer::Inp3Refresh, now + inp3.rif_interval);
        }
        Self {
            switch: setup.switch,
            node: setup.node,
            ttl: config.ttl,
            inp3: config.inp3.clone(),
            inp3_neighbours,
            params: transport::Params {
                window: config.window,
                paclen: usize::from(config.paclen),
                n2: config.n2,
                ack_delay: config.ack_delay,
                srtt: None,
                min_rto: MIN_RTO,
                max_rto: MAX_RTO,
            },
            node_quality: config.quality,
            broadcast_interval: config.broadcast_interval,
            ports: setup.ports,
            table,
            circuits: Circuits::default(),
            links: BTreeMap::new(),
            served: BTreeMap::new(),
            timers,
            tap: setup.tap,
            commands,
            nodes_heard,
            nodes_call: station::Id::try_from("NODES").expect("a callsign"),
            told_switch: BTreeSet::new(),
        }
    }

    /// A port's policy, for a port that does NET/ROM.
    fn policy(&self, port: port::Id) -> Option<PortPolicy> {
        let p = self.ports.get(&port)?;
        if !p.enabled {
            return None;
        }
        Some(PortPolicy {
            quality: p.quality.unwrap_or(self.node_quality),
            normalize: p.normalize,
        })
    }

    /// Tell the switch the neighbours the table has now, when they
    /// have changed, so a link one opens to the node is taken for
    /// NET/ROM rather than greeted.
    fn tell_switch_neighbours(&mut self) {
        let now: BTreeSet<Via<port::Id>> = self.table.neighbors().map(|n| n.via).collect();
        if now != self.told_switch {
            self.switch.netrom_neighbours_are(now.clone());
            self.told_switch = now;
        }
    }

    fn run(mut self) {
        info!(node = %self.node, "router started");
        // Configured INP3 neighbours: their links are placed now, and
        // measured once up.
        for via in self.inp3_neighbours.clone() {
            self.open_link(via);
        }
        loop {
            self.poll_links();
            self.poll_probes();
            self.poll_nodes_heard();
            self.deliver_pending();
            self.tell_switch_neighbours();

            // What is waited on: the tap, the commands, and every
            // served circuit's requests while its window has room for
            // them.  The links' readers and the NODES heard are polled.
            let requests: Vec<(CircuitId, crossbeam_channel::Receiver<Request>)> = self
                .served
                .iter()
                .filter(|(id, _)| {
                    self.circuits
                        .get(**id)
                        .is_some_and(|c| c.queued() < CIRCUIT_QUEUE)
                })
                .map(|(id, s)| (*id, s.attachment.requests().clone()))
                .collect();
            let now = Instant::now();
            let probes = self
                .links
                .values()
                .filter_map(|l| l.probe.as_ref().map(Probe::next_deadline))
                .min();
            let timeout = [self.timers.next(), probes]
                .into_iter()
                .flatten()
                .min()
                .map_or(POLL, |at| at.saturating_duration_since(now))
                .min(POLL);
            let picked = {
                let mut select = crossbeam_channel::Select::new();
                let tap = select.recv(&self.tap);
                let commands = select.recv(&self.commands);
                let first = requests
                    .first()
                    .map(|(_, rx)| select.recv(rx))
                    .unwrap_or(usize::MAX);
                for (_, rx) in requests.iter().skip(1) {
                    select.recv(rx);
                }
                match select.ready_timeout(timeout) {
                    Ok(i) if i == tap => Picked::Tap,
                    Ok(i) if i == commands => Picked::Command,
                    Ok(i) => Picked::Circuit(requests[i - first].0),
                    Err(_) => Picked::Nothing,
                }
            };
            match picked {
                Picked::Tap => match self.tap.try_recv() {
                    Ok(tapped) => self.on_tapped(tapped),
                    Err(crossbeam_channel::TryRecvError::Disconnected) => {
                        info!("the switch is gone; router stopping");
                        break;
                    }
                    Err(crossbeam_channel::TryRecvError::Empty) => {}
                },
                Picked::Command => match self.commands.try_recv() {
                    Ok(Command::Shutdown) | Err(crossbeam_channel::TryRecvError::Disconnected) => {
                        self.shutdown();
                        break;
                    }
                    Ok(command) => self.on_command(command),
                    Err(crossbeam_channel::TryRecvError::Empty) => {}
                },
                Picked::Circuit(id) => {
                    let request = requests
                        .iter()
                        .find(|(i, _)| *i == id)
                        .map(|(_, rx)| rx.try_recv());
                    match request {
                        Some(Ok(Request::Data { data, .. })) => {
                            let now = Instant::now();
                            self.drive(id, |c| c.send(now, data));
                        }
                        Some(Ok(Request::Disconnect)) => self.drive(id, Circuit::disconnect),
                        Some(Err(crossbeam_channel::TryRecvError::Disconnected)) => {
                            // The session let go.
                            self.served.remove(&id);
                            self.drive(id, Circuit::disconnect);
                        }
                        Some(Err(crossbeam_channel::TryRecvError::Empty)) | None => {}
                    }
                }
                Picked::Nothing => {}
            }
            self.fire_timers();
        }
        info!("router stopped");
    }

    // --- inputs ---

    /// A NET/ROM frame off a link.
    fn on_tapped(&mut self, tapped: Tapped) {
        let via = Via {
            id: tapped.key.0,
            port: tapped.port,
        };
        debug!(from = %via.id, port = %via.port, len = tapped.data.len(),
            session = tapped.session.is_some(), "NET/ROM frame off a link");
        if let Some(session) = tapped.session {
            let link = self.links.entry(via).or_insert_with(Link::new);
            link.session = Some(session.split());
            link.up = true;
            self.flush(via);
            if self.inp3_neighbours.contains(&via) {
                self.start_probe(via);
            }
        }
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
            // Worth an operator's attention rather than a debug line:
            // the neighbour is speaking NET/ROM and waiting, and the
            // only answer it would otherwise get is a timeout.
            Err(header::Error::ServiceByNumber { service }) => {
                warn!(
                    from = %via.id, port = %via.port, service,
                    "a neighbour asked for a NET/ROM service by number \
                     (LinBPQ's CREQX); this station addresses a service \
                     by callsign"
                );
                crate::metrics::record_frame_dropped("netrom_service_by_number");
                return;
            }
            Err(e) => {
                debug!(from = %via.id, port = %via.port, error = %e, "not a NET/ROM frame");
                return;
            }
        };
        if frame.network.destination().id() == inp3::l3rtt() {
            self.on_rtt(via, frame);
            return;
        }
        let origin = frame.network.origin().id();
        if let Some(policy) = self.policy(via.port) {
            self.table.learn(origin, via, policy);
        }
        match self.table.route(frame) {
            Routed::Local(frame) => self.on_local(via.port, frame),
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
            alias: self.table.params().alias,
            software: SOFTWARE,
            flags: Flags {
                inp: true,
                max_rtt: Some(inp3.max_rtt.as_secs() as u32),
                max_hops: Some(inp3.max_hops),
                ip: None,
            },
        }
    }

    /// Measure the neighbour at `via`, if the node does INP3, the
    /// port does NET/ROM, and it is not measured already.
    fn start_probe(&mut self, via: Via<port::Id>) {
        let Some(inp3) = &self.inp3 else {
            return;
        };
        if self.policy(via.port).is_none() {
            return;
        }
        let params = self.probe_params(inp3);
        let link = self.links.entry(via).or_insert_with(Link::new);
        if link.probe.is_some() {
            return;
        }
        info!(neighbour = %via.id, port = %via.port, "INP3: measuring the interlink");
        link.probe = Some(Probe::new(params, Instant::now()));
        self.poll_probes();
    }

    /// An RTT message: ours reflected, which measures the interlink,
    /// or the neighbour's, which is reflected and makes it INP3 at
    /// once, as LinBPQ does, at a provisional transport time, so that
    /// what it tells us before ours is measured is taken; the
    /// measurement moves what was learned meanwhile.
    fn on_rtt(&mut self, via: Via<port::Id>, frame: Frame) {
        let message = match RttMessage::parse(&frame.info) {
            Ok(message) => message,
            Err(e) => {
                debug!(from = %via.id, error = %e, "RTT message that does not parse");
                return;
            }
        };
        if frame.network.origin().id() == self.node {
            let now = Instant::now();
            let Some(probe) = self.links.get_mut(&via).and_then(|l| l.probe.as_mut()) else {
                return;
            };
            match probe.reflected(now, &message) {
                Some(Measured::Established) => {
                    let peer = peer_of(probe, probe.transport_time());
                    info!(neighbour = %via.id, transport = peer.transport, "INP3: interlink established");
                    if let Some(policy) = self.policy(via.port) {
                        self.table.interlink(via, peer, policy);
                    }
                    self.tell_rifs(via, Telling::Everything);
                }
                Some(Measured::Changed(change)) => {
                    debug!(neighbour = %via.id, change, "INP3: transport time moved");
                    self.table.transport_changed(via, change);
                }
                Some(Measured::Same) | None => {}
            }
            return;
        }
        // The neighbour's: it does INP3.
        if self.links.get(&via).is_none_or(|l| l.probe.is_none()) {
            self.start_probe(via);
        }
        let not_yet_inp3 = self
            .table
            .neighbors()
            .all(|n| n.via != via || n.inp3.is_none());
        if let Some(probe) = self.links.get_mut(&via).and_then(|l| l.probe.as_mut()) {
            probe.request(&message);
            if not_yet_inp3 {
                // Half of what it measured of us, until we have measured it.
                let provisional = probe.neighbour_srtt().map_or(1, |srtt| srtt / 2);
                let peer = peer_of(probe, provisional);
                debug!(neighbour = %via.id, transport = peer.transport, "INP3: neighbour asks; taken as INP3");
                if let Some(policy) = self.policy(via.port) {
                    self.table.interlink(via, peer, policy);
                }
            }
        }
        let Some(back) = frame.forwarded() else {
            return;
        };
        self.send_via(via, Bytes::from(back.encode()));
    }

    /// Our RTT message to a neighbour: an Information frame to L3RTT.
    fn send_rtt(&mut self, via: Via<port::Id>, message: &RttMessage) {
        let frame = Frame {
            network: NetworkHeader::new(self.node.into(), inp3::l3rtt().into(), inp3::RTT_TTL),
            transport: TransportHeader::new(0, 0, 0, 0, Opcode::Information),
            info: Bytes::copy_from_slice(&message.encode()),
        };
        self.send_via(via, Bytes::from(frame.encode()));
    }

    /// What the probes want: messages sent, neighbours lost.
    fn poll_probes(&mut self) {
        let now = Instant::now();
        let mut to_send = Vec::new();
        let mut lost = Vec::new();
        for (via, link) in &mut self.links {
            let Some(probe) = &mut link.probe else {
                continue;
            };
            for action in probe.tick(now) {
                match action {
                    inp3::Action::Send(message) => to_send.push((*via, message)),
                    inp3::Action::Lost => lost.push(*via),
                }
            }
        }
        for (via, message) in to_send {
            self.send_rtt(via, &message);
        }
        for via in lost {
            info!(neighbour = %via.id, "INP3: neighbour lost, no answer to RTT");
            if self.table.interlink_lost(via) {
                self.tell_all_rifs(Telling::Negative { always: true });
                self.table.forget_negative();
            }
        }
    }

    /// What a broadcast on `port` is framed at: the smaller of what
    /// the port may hold in one frame and what NET/ROM was told to
    /// use, a broadcast being neither's to exceed.  An operator who
    /// lowers a slow or noisy port's frame size means it for these
    /// most of all, a broadcast being the frame most likely to be
    /// lost there.  A port that has gone leaves NET/ROM's own.
    fn broadcast_paclen(&self, port: port::Id) -> usize {
        let netrom = self.params.paclen;
        self.switch.mac(port).map_or(netrom, |mac| {
            usize::from(mac.default_params().max_info_len()).min(netrom)
        })
    }

    /// Tell a neighbour what the table has for it.
    fn tell_rifs(&mut self, via: Via<port::Id>, telling: Telling) {
        let rifs = self
            .table
            .rifs_for(via, telling, self.broadcast_paclen(via.port));
        for rif in rifs {
            debug!(neighbour = %via.id, ?telling, rips = rif.rips.len(), "RIF sent");
            self.send_via(via, Bytes::from(rif.encode()));
        }
    }

    /// Tell every INP3 neighbour; what was new is then old news.
    fn tell_all_rifs(&mut self, telling: Telling) {
        let neighbours: Vec<Via<port::Id>> = self
            .table
            .neighbors()
            .filter(|n| n.inp3.is_some())
            .map(|n| n.via)
            .collect();
        for via in neighbours {
            self.tell_rifs(via, telling);
        }
        if telling == Telling::New {
            self.table.forget_new();
        }
    }

    /// A frame for this node: to its circuit.
    fn on_local(&mut self, port: port::Id, frame: Frame) {
        let origin = frame.network.origin().id();
        let dialled = frame.network.destination().id();
        let now = Instant::now();
        match self
            .circuits
            .on_frame(now, origin, &frame.transport, frame.info, &self.params)
        {
            Demuxed::On(id, effects) => {
                self.apply(id, origin, Some(dialled), effects, Some(port));
            }
            Demuxed::Unknown(named) => {
                debug!(from = %origin, circuit = %named, "frame for no circuit of ours");
            }
        }
    }

    /// A NODES broadcast heard: a NET/ROM UI frame to the NODES
    /// address.
    fn on_datagram(&mut self, heard: Datagram) {
        let Addressing::Ax25 { src, dst, pid, .. } = heard.addressing else {
            return;
        };
        if dst != self.nodes_call || pid != protocol::ax25::Pid::NetRom {
            return;
        }
        let Some(policy) = self.policy(heard.port) else {
            return;
        };
        let nodes = match Nodes::parse(&heard.payload) {
            Ok(nodes) => nodes,
            Err(e) => {
                debug!(from = %src, error = %e, "NODES that does not parse");
                return;
            }
        };
        let via = Via {
            id: src,
            port: heard.port,
        };
        debug!(from = %src, port = %heard.port, entries = nodes.entries.len(), "NODES heard");
        self.table.heard_nodes(via, policy, &nodes);
    }

    fn on_command(&mut self, command: Command) {
        match command {
            Command::Connect {
                node,
                user,
                session,
                routing,
            } => {
                // A name no node has is an alias, of an application
                // advertised by one, when the table has it.
                let node = match self.table.hop(node) {
                    Some(_) => node,
                    None => self
                        .table
                        .find(&node.to_string())
                        .map_or(node, |destination| destination.id),
                };
                // A callsign this node answers at has no hop and needs
                // none: the circuit is served here rather than asked
                // of a neighbour who would only send it back.  The
                // table knows what this node advertises; the switch
                // knows everything the station is called, including a
                // service that answers on no advertised alias.
                if self.table.is_local(node)
                    || self
                        .switch
                        .answers_at(&crate::listener::Address::Station(node))
                {
                    let _ = routing.send(Some(Routing::Netrom));
                    let me = self.node;
                    info!(%node, %user, "a circuit to ourselves, over the loopback");
                    crate::loopback::hand_over(&self.switch, session, node, |s| {
                        crate::listener::Incoming::Circuit {
                            port: port::LOCAL,
                            node: me,
                            user,
                            dialled: node,
                            by_inp3: false,
                            session: s,
                        }
                    });
                    return;
                }
                let hop = self.table.hop(node);
                let _ = routing.send(hop.map(|hop| match hop {
                    Hop::Inp3(_) => Routing::Inp3,
                    Hop::Netrom(_) => Routing::Netrom,
                }));
                if hop.is_none() {
                    info!(%node, %user, "no route for a circuit");
                    session.send_closed(session::Closed::NoRoute);
                    return;
                }
                let (id, effects) =
                    self.circuits
                        .connect(node, user, self.node, self.params.clone());
                self.served.insert(
                    id,
                    Served {
                        attachment: session,
                        pending: VecDeque::new(),
                    },
                );
                info!(circuit = %id, %node, %user, "circuit requested");
                self.apply(id, node, None, effects, None);
            }
            Command::Advertise {
                callsign,
                alias,
                quality,
            } => {
                info!(%callsign, %alias, %quality, "advertising");
                self.table.advertise(callsign, alias, quality);
            }
            Command::Withdraw { callsign } => self.table.withdraw(callsign),
            Command::Routes { reply } => {
                let _ = reply.send(self.snapshot());
            }
            Command::Shutdown => unreachable!("handled by the loop"),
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
                        Some(Destination {
                            station: d.id,
                            alias: d.alias,
                            neighbour: r.via.id,
                            port: r.via.port,
                            quality: inp3_quality(r.time, r.hops)?,
                            word: Word::Inp3 {
                                hops: r.hops,
                                time: r.time,
                            },
                        })
                    });
                    let netrom = d.routes().iter().map(move |r| Destination {
                        station: d.id,
                        alias: d.alias,
                        neighbour: r.via.id,
                        port: r.via.port,
                        quality: r.quality,
                        word: Word::Netrom {
                            obsolescence: r.obsolescence,
                        },
                    });
                    inp3.chain(netrom)
                })
                .collect(),
            neighbours: self
                .table
                .neighbors()
                .map(|n| Neighbour {
                    station: n.via.id,
                    port: n.via.port,
                    quality: n.quality,
                    locked: n.locked,
                })
                .collect(),
        }
    }

    // --- circuits ---

    /// Do something with a circuit, and what it produces.
    fn drive(&mut self, id: CircuitId, act: impl FnOnce(&mut Circuit) -> Effects) {
        let Some(remote) = self.circuits.get(id).map(Circuit::remote_node) else {
            return;
        };
        if let Some(effects) = self.circuits.drive(id, act) {
            self.apply(id, remote, None, effects, None);
        }
    }

    /// What a circuit produced: frames to its node, timers, and word
    /// to its session.  The node stays active in the table while any
    /// circuit to it is open, so a full table does not evict the route
    /// the circuit is using.
    fn apply(
        &mut self,
        id: CircuitId,
        remote: station::Id,
        dialled: Option<station::Id>,
        effects: Effects,
        heard_on: Option<port::Id>,
    ) {
        let now = Instant::now();
        debug!(
            circuit = %id, %remote, frames = effects.transmit.len(),
            t1 = ?effects.timers.t1, t2 = ?effects.timers.t2,
            indications = effects.indications.len(), "circuit effects"
        );
        for out in effects.transmit {
            let frame = Frame {
                network: NetworkHeader::new(self.node.into(), remote.into(), self.ttl),
                transport: out.header,
                info: out.info,
            };
            self.send_to(remote, frame);
        }
        self.timers.change(Timer::T1(id), effects.timers.t1, now);
        self.timers.change(Timer::T2(id), effects.timers.t2, now);
        for indication in effects.indications {
            match indication {
                Indication::ConnectRequest { node, user, window } => {
                    info!(circuit = %id, %node, %user, %window, dialled = ?dialled, "circuit asked for");
                    let hop = self.table.hop(node);
                    let by_inp3 = matches!(hop, Some(Hop::Inp3(_)));
                    // The port its frames arrived on; failing that,
                    // the port this node answers it on.
                    let Some(port) = heard_on.or_else(|| hop.map(|h| h.via().port)) else {
                        warn!(circuit = %id, %node, "a circuit from a node on no port");
                        continue;
                    };
                    self.offer(id, port, node, user, dialled.unwrap_or(self.node), by_inp3);
                }
                Indication::Connected { window } => {
                    info!(circuit = %id, %remote, %window, "circuit up");
                    self.tell(id, Received::Connected);
                }
                Indication::Data { data, .. } => self.deliver(id, data),
                Indication::Closed(why) => {
                    info!(circuit = %id, %remote, %why, "circuit closed");
                    self.timers.cancel(Timer::T1(id));
                    self.timers.cancel(Timer::T2(id));
                    if let Some(served) = self.served.remove(&id) {
                        served.attachment.send_closed(match why {
                            transport::Closed::Timeout => session::Closed::Timeout,
                            transport::Closed::Refused
                            | transport::Closed::Peer
                            | transport::Closed::Local => session::Closed::Normal,
                        });
                    }
                }
            }
        }
        let in_use = self.circuits.iter().any(|c| c.remote_node() == remote);
        self.table.set_active(remote, in_use);
    }

    /// Offer a node's request to the listeners: taken, it is accepted;
    /// not, it is refused.
    fn offer(
        &mut self,
        id: CircuitId,
        port: port::Id,
        node: station::Id,
        user: station::Id,
        dialled: station::Id,
        by_inp3: bool,
    ) {
        let (attachment, session) = session::attach();
        let call = Incoming::Circuit {
            port,
            node,
            user,
            dialled,
            by_inp3,
            session,
        };
        match self.switch.listeners().offer(call) {
            Ok(()) => {
                self.served.insert(
                    id,
                    Served {
                        attachment,
                        pending: VecDeque::new(),
                    },
                );
                self.drive(id, Circuit::accept);
                self.tell(id, Received::Connected);
            }
            Err(_) => {
                info!(%node, %user, %dialled, "nobody listens for the circuit; refused");
                self.drive(id, Circuit::refuse);
            }
        }
    }

    /// Say something to a circuit's session, if it has room to hear.
    fn tell(&mut self, id: CircuitId, what: Received) {
        let slot = match self.served.get(&id) {
            Some(served) => served.attachment.room(),
            None => return,
        };
        match slot {
            Ok(Some(slot)) => {
                slot.send(what);
            }
            Ok(None) => warn!(circuit = %id, "session not reading; not told"),
            Err(session::Gone) => self.session_gone(id),
        }
    }

    /// Data the circuit delivered: to the session while it has room,
    /// and kept, with the circuit choked, while it has none.
    fn deliver(&mut self, id: CircuitId, data: Bytes) {
        let Some(served) = self.served.get_mut(&id) else {
            return;
        };
        if !served.pending.is_empty() {
            served.pending.push_back(data);
            return;
        }
        match served.attachment.room() {
            Ok(Some(slot)) => {
                slot.send(Received::Data {
                    pid: Pid::NoLayer3,
                    data,
                });
            }
            Ok(None) => {
                served.pending.push_back(data);
                self.drive(id, |c| c.room(false));
            }
            Err(session::Gone) => self.session_gone(id),
        }
    }

    /// What was kept goes on as the sessions make room, and a circuit
    /// whose session caught up is unchoked.
    fn deliver_pending(&mut self) {
        let waiting: Vec<CircuitId> = self
            .served
            .iter()
            .filter(|(_, s)| !s.pending.is_empty())
            .map(|(id, _)| *id)
            .collect();
        for id in waiting {
            let mut gone = false;
            let mut emptied = false;
            if let Some(served) = self.served.get_mut(&id) {
                while let Some(data) = served.pending.pop_front() {
                    match served.attachment.room() {
                        Ok(Some(slot)) => {
                            slot.send(Received::Data {
                                pid: Pid::NoLayer3,
                                data,
                            });
                        }
                        Ok(None) => {
                            served.pending.push_front(data);
                            break;
                        }
                        Err(session::Gone) => {
                            gone = true;
                            break;
                        }
                    }
                }
                emptied = served.pending.is_empty();
            }
            if gone {
                self.session_gone(id);
            } else if emptied {
                self.drive(id, |c| c.room(true));
            }
        }
    }

    /// The session let go of its circuit: the circuit comes down.
    fn session_gone(&mut self, id: CircuitId) {
        self.served.remove(&id);
        self.drive(id, Circuit::disconnect);
    }

    // --- links ---

    /// A frame from this node to `node`, by the best route.
    fn send_to(&mut self, node: station::Id, frame: Frame) {
        match self.table.hop(node).map(|hop| hop.via()) {
            Some(via) => self.send_via(via, Bytes::from(frame.encode())),
            None => {
                warn!(%node, "no route; frame dropped");
                crate::metrics::record_frame_dropped("netrom_no_route");
            }
        }
    }

    /// A link to a neighbour, placed if there is none.  Whether there
    /// is one to send on.
    fn open_link(&mut self, via: Via<port::Id>) -> bool {
        let link = self.links.entry(via).or_insert_with(Link::new);
        if link.session.is_some() {
            return true;
        }
        let local = self
            .switch
            .mac(via.port)
            .map(|mac| mac.local_id())
            .and_then(|id| self.switch.identity(id, Some(via.port)));
        let Some(local) = local else {
            warn!(port = %via.port, "no port to reach a neighbour on");
            return false;
        };
        match self.switch.call_for_netrom(via.id, local) {
            Ok(session) => {
                info!(neighbour = %via.id, port = %via.port, "placing a link to a neighbour");
                link.session = Some(session.split());
                link.up = false;
                true
            }
            Err(why) => {
                warn!(neighbour = %via.id, port = %via.port, ?why, "cannot place a link");
                false
            }
        }
    }

    /// A frame down the link to a neighbour, placing the link if there
    /// is none and queueing while it is not ready.
    fn send_via(&mut self, via: Via<port::Id>, bytes: Bytes) {
        if !self.open_link(via) {
            crate::metrics::record_frame_dropped("netrom_no_link");
            return;
        }
        let link = self.links.get_mut(&via).expect("opened");
        if link.queued.len() >= LINK_QUEUE {
            warn!(neighbour = %via.id, "link queue full; frame dropped");
            crate::metrics::record_frame_dropped("netrom_link_full");
            return;
        }
        link.queued.push_back(bytes);
        self.flush(via);
    }

    /// What is queued for a neighbour goes down its link while the link
    /// takes it.
    fn flush(&mut self, via: Via<port::Id>) {
        let Some(link) = self.links.get_mut(&via) else {
            return;
        };
        if !link.up {
            return;
        }
        let Some((_, writer)) = &link.session else {
            return;
        };
        let mut gone = false;
        while let Some(bytes) = link.queued.pop_front() {
            match writer.try_send(Pid::NetRom, bytes) {
                Ok(()) => {}
                Err(NotTaken::Full(bytes)) => {
                    link.queued.push_front(bytes);
                    break;
                }
                Err(NotTaken::Gone) => {
                    gone = true;
                    break;
                }
            }
        }
        if gone {
            self.link_lost(via);
        }
    }

    /// What the neighbour links have said: up, or gone.
    fn poll_links(&mut self) {
        let mut came_up = Vec::new();
        let mut lost = Vec::new();
        for (via, link) in &mut self.links {
            let Some((reader, _)) = &mut link.session else {
                continue;
            };
            loop {
                match reader.try_recv() {
                    Ok(Some(Received::Connected)) => {
                        link.up = true;
                        came_up.push(*via);
                    }
                    // Neither reaches an owner: data goes by the tap, and
                    // a reset is the session's.
                    Ok(Some(Received::Data { .. } | Received::Reset(_))) => {}
                    Ok(Some(Received::Closed(_))) | Err(session::Gone) => {
                        lost.push(*via);
                        break;
                    }
                    Ok(None) => break,
                }
            }
        }
        for via in came_up {
            info!(neighbour = %via.id, port = %via.port, "link to neighbour up");
            self.flush(via);
            if self.inp3_neighbours.contains(&via) {
                self.start_probe(via);
            }
        }
        for via in lost {
            self.link_lost(via);
        }
    }

    fn link_lost(&mut self, via: Via<port::Id>) {
        if let Some(link) = self.links.remove(&via) {
            info!(neighbour = %via.id, port = %via.port, queued = link.queued.len(), "link to neighbour gone");
        }
        self.table.link_lost(via);
        if self.table.interlink_lost(via) {
            self.tell_all_rifs(Telling::Negative { always: true });
            self.table.forget_negative();
        }
    }

    fn poll_nodes_heard(&mut self) {
        while let Ok(heard) = self.nodes_heard.try_recv() {
            self.on_datagram(heard);
        }
    }

    // --- timers ---

    fn fire_timers(&mut self) {
        let now = Instant::now();
        for timer in self.timers.expired(now) {
            debug!(?timer, "timer fired");
            match timer {
                Timer::T1(id) => self.drive(id, |c| c.t1_expired(now)),
                Timer::T2(id) => self.drive(id, Circuit::t2_expired),
                Timer::Broadcast => {
                    self.table.age();
                    self.broadcast();
                    self.timers
                        .set(Timer::Broadcast, now + self.broadcast_interval);
                }
                Timer::Inp3Negative => {
                    self.tell_all_rifs(Telling::New);
                    self.tell_all_rifs(Telling::Negative { always: false });
                    self.table.forget_negative();
                    if let Some(inp3) = &self.inp3 {
                        self.timers
                            .set(Timer::Inp3Negative, now + inp3.negative_delay);
                    }
                }
                Timer::Inp3Positive => {
                    self.tell_all_rifs(Telling::Positive);
                    if let Some(inp3) = &self.inp3 {
                        self.timers
                            .set(Timer::Inp3Positive, now + inp3.positive_delay);
                    }
                }
                Timer::Inp3Refresh => {
                    self.tell_all_rifs(Telling::Everything);
                    if let Some(inp3) = &self.inp3 {
                        self.timers.set(Timer::Inp3Refresh, now + inp3.rif_interval);
                    }
                }
            }
        }
    }

    /// NODES on every port that does NET/ROM.
    fn broadcast(&mut self) {
        let ports: Vec<port::Id> = self
            .ports
            .iter()
            .filter(|(_, p)| p.enabled)
            .map(|(id, _)| *id)
            .collect();
        for port in ports {
            let Some(src) = self.switch.mac(port).map(|mac| mac.local_id()) else {
                continue;
            };
            for body in self.table.nodes_for(port, self.broadcast_paclen(port)) {
                let frame =
                    protocol::ax25::Frame::ui(self.nodes_call, src, &[], Pid::NetRom, &body);
                self.switch
                    .transmit_on_port(port, Bytes::from(frame.encode()));
            }
            debug!(%port, "NODES sent");
        }
    }

    /// Every circuit told the engine is going, every link let go.
    fn shutdown(&mut self) {
        for (_, served) in std::mem::take(&mut self.served) {
            served
                .attachment
                .send_closed(session::Closed::EngineShutdown);
        }
        let ids: Vec<CircuitId> = self.circuits.iter().map(Circuit::local).collect();
        for id in ids {
            self.drive(id, Circuit::disconnect);
        }
        self.links.clear();
    }
}

enum Picked {
    Tap,
    Command,
    Circuit(CircuitId),
    Nothing,
}

/// The table's record of an INP3 neighbour: `transport` in 10 ms,
/// and the limits it stated in its RTT message's flags.
fn peer_of(probe: &Probe, transport: u32) -> Peer {
    Peer {
        transport: transport.clamp(1, 60_000) as u16,
        max_hops: probe.neighbour().and_then(|a| a.flags.max_hops),
        max_time: probe
            .neighbour()
            .and_then(|a| a.flags.max_rtt)
            .map(|secs| TargetTime::from_duration(Duration::from_secs(u64::from(secs)))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(s: &str) -> CircuitId {
        CircuitId::new(s.len() as u8, 1)
    }

    fn test_mac(
        name: &str,
        max_info_len: u16,
    ) -> (
        std::sync::Arc<port::Mac>,
        crossbeam_channel::Receiver<Bytes>,
    ) {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mac = std::sync::Arc::new(port::Mac::new(
            name.into(),
            "tw".into(),
            "2m".into(),
            station::Id::try_from("NJ7P-1").expect("a station"),
            std::vec![],
            std::vec![],
            None,
            protocol::ax25::state::NegotiatedParams::from_config(
                protocol::ax25::state::WindowSize::new(4, protocol::ax25::Modulus::Mod8).unwrap(),
                max_info_len,
                Duration::from_millis(3000),
                Duration::from_millis(500),
                Duration::from_secs(180),
                10,
                protocol::ax25::state::NegotiatedParams::DEFAULT_XID_MAX_RETRIES,
            ),
            std::num::NonZeroU32::new(1200).unwrap(),
            Duration::from_secs(600),
            BTreeMap::new(),
            tx,
        ));
        (mac, rx)
    }

    /// A router whose two ports hold 60 and 500 bytes of information,
    /// with NET/ROM told 236, and four neighbours on the small port so
    /// that what it has to say will not fit one frame.
    fn test_router() -> (
        Router,
        port::Id,
        port::Id,
        crossbeam_channel::Receiver<Bytes>,
    ) {
        test_router_holding(400)
    }

    /// [`test_router`], with room for `max_destinations`.
    fn test_router_holding(
        max_destinations: u16,
    ) -> (
        Router,
        port::Id,
        port::Id,
        crossbeam_channel::Receiver<Bytes>,
    ) {
        let small = port::Id::new(1).expect("a port");
        let large = port::Id::new(2).expect("a port");
        let (small_mac, small_rx) = test_mac("hf", 60);
        let (large_mac, _large_rx) = test_mac("vhf", 500);
        let ports: BTreeMap<port::Id, std::sync::Arc<port::Mac>> =
            BTreeMap::from([(small, small_mac), (large, large_mac)]);
        let (mgmt, _mgmt_rx) = crossbeam_channel::unbounded();
        let switch = switch::Handle::new(
            std::sync::Arc::new(ports),
            station::Id::try_from("NJ7P-1").expect("a station"),
            mgmt,
        );
        let (_commands, commands_rx) = crossbeam_channel::unbounded();
        let (_nodes, nodes_rx) = tokio::sync::mpsc::channel(1);
        let setup = Setup {
            switch,
            node: station::Id::try_from("NJ7P-1").expect("a station"),
            alias: Alias::BLANK,
            config: NetromConfig {
                callsign: None,
                quality: Quality::new(192).expect("a quality"),
                broadcast_interval: Duration::from_secs(300),
                ttl: 7,
                min_quality: 10,
                max_destinations,
                obsolescence_init: 6,
                window: protocol::netrom::transport::Window::new(4).expect("a window"),
                paclen: 236,
                n2: 5,
                ack_delay: Duration::from_millis(1000),
                routes: ["VK2AAA", "VK2BBB", "VK2CCC", "VK2DDD"]
                    .into_iter()
                    .map(|call| crate::config::StaticRoute {
                        neighbor: station::Id::try_from(call).expect("a station"),
                        port: small,
                        quality: Quality::new(200).expect("a quality"),
                        inp3: false,
                    })
                    .collect(),
                inp3: None,
            },
            ports: BTreeMap::from([
                (small, PortNetrom::default()),
                (large, PortNetrom::default()),
            ]),
            tap: crossbeam_channel::never(),
        };
        (
            Router::new(setup, commands_rx, nodes_rx),
            small,
            large,
            small_rx,
        )
    }

    #[test]
    fn a_destination_with_a_circuit_up_is_not_evicted_from_a_full_table() {
        // Four locked neighbours and room for two more: a better node
        // heard must push one out, and it is not the one in use.
        let (mut router, small, _large, _frames) = test_router_holding(6);
        let call = |s: &str| station::Id::try_from(s).expect("a station");
        let via = Via {
            id: call("VK2AAA"),
            port: small,
        };
        let policy = PortPolicy {
            quality: Quality::new(200).expect("a quality"),
            normalize: false,
        };
        let heard = |router: &mut Router, entries: &[(&str, u8)]| {
            let nodes = Nodes {
                alias: Alias::BLANK,
                entries: entries
                    .iter()
                    .map(|&(node, quality)| protocol::netrom::routing::NodesEntry {
                        destination: call(node),
                        alias: Alias::BLANK,
                        best_neighbor: via.id,
                        quality: Some(Quality::new(quality).expect("a quality")),
                    })
                    .collect(),
            };
            router.table.heard_nodes(via, policy, &nodes);
        };
        heard(&mut router, &[("W1AW", 50), ("K1ABC", 150)]);
        let (session, _user_end) = session::attach();
        let (routing, _routed) = tokio::sync::oneshot::channel();
        router.on_command(Command::Connect {
            node: call("W1AW"),
            user: call("N7LEM"),
            session,
            routing,
        });

        heard(&mut router, &[("N0NEW", 250)]);

        let known = |node: &str| router.table.find(node).is_some();
        assert_eq!(
            (known("W1AW"), known("K1ABC"), known("N0NEW")),
            (true, false, true)
        );
    }

    /// A circuit to a callsign this node answers at is served here.
    ///
    /// It used to be refused as "no route": the connect path only ever
    /// asked the table for a hop, and a local callsign has none.
    #[test]
    fn a_circuit_to_a_callsign_we_answer_at_is_served_over_the_loopback() {
        let call = |s: &str| station::Id::try_from(s).expect("a station");
        let (mut router, _small, _large, _frames) = test_router();
        // A service of ours, advertised as this node answers for it.
        router.table.advertise(
            call("NJ7P-2"),
            Alias::new("CHAT").expect("an alias"),
            Quality::new(200).expect("a quality"),
        );
        let (_listener, calls) = router.switch.listeners().register(
            crate::listener::Kind::Netrom,
            crate::listener::Address::Station(call("NJ7P-2")),
            crate::listener::Ports::Every,
            std::num::NonZeroUsize::new(4).unwrap(),
        );

        let (session, mut caller) = session::attach();
        let (routing, routed) = tokio::sync::oneshot::channel();
        router.on_command(Command::Connect {
            node: call("NJ7P-2"),
            user: call("N7LEM"),
            session,
            routing,
        });

        assert_eq!(
            routed.blocking_recv().expect("the caller is answered"),
            Some(Routing::Netrom),
            "a loopback circuit is a NET/ROM circuit like any other"
        );

        let crate::listener::Incoming::Circuit {
            port,
            node,
            user,
            dialled,
            ..
        } = calls.try_take().expect("offered to the service's listener")
        else {
            panic!("a circuit over the loopback is a Circuit");
        };
        assert_eq!(port, port::LOCAL, "it arrived on the loopback");
        assert_eq!(node, call("NJ7P-1"), "this node is the one asking");
        assert_eq!(user, call("N7LEM"));
        assert_eq!(dialled, call("NJ7P-2"));

        // And the caller is connected, not refused.
        let mut waited = std::time::Duration::ZERO;
        let connected = loop {
            if let Some(received) = caller.try_recv() {
                break received;
            }
            assert!(waited < std::time::Duration::from_secs(5), "nothing said");
            std::thread::sleep(std::time::Duration::from_millis(5));
            waited += std::time::Duration::from_millis(5);
        };
        assert_eq!(connected, session::Received::Connected);
    }

    /// A service that answers on no advertised alias is still ours.
    ///
    /// The table holds what this node advertises; a process attached
    /// over the session interface registers a listener and advertises
    /// nothing, so a circuit to it used to be refused as "no route"
    /// even though the station answers there.
    #[test]
    fn a_circuit_to_a_service_we_answer_for_but_do_not_advertise_is_served_here() {
        let call = |s: &str| station::Id::try_from(s).expect("a station");
        let (mut router, _small, _large, _frames) = test_router();
        assert!(
            !router.table.is_local(call("NJ7P-4")),
            "nothing advertises it, which is the point"
        );
        let (_listener, calls) = router.switch.listeners().register(
            crate::listener::Kind::Netrom,
            crate::listener::Address::Station(call("NJ7P-4")),
            crate::listener::Ports::Every,
            std::num::NonZeroUsize::new(4).unwrap(),
        );

        let (session, _caller) = session::attach();
        let (routing, _routed) = tokio::sync::oneshot::channel();
        router.on_command(Command::Connect {
            node: call("NJ7P-4"),
            user: call("N7LEM"),
            session,
            routing,
        });

        let crate::listener::Incoming::Circuit { port, dialled, .. } = calls
            .try_take()
            .expect("offered to the listener that answers there")
        else {
            panic!("a circuit over the loopback is a Circuit");
        };
        assert_eq!(port, port::LOCAL);
        assert_eq!(dialled, call("NJ7P-4"));
    }

    #[test]
    fn a_broadcast_is_framed_at_the_smaller_of_the_ports_room_and_netroms() {
        // A NODES or RIF frame is neither the port's to overrun nor
        // NET/ROM's, so it is framed at whichever says less.  The
        // splitters honour what they are given, which routing.rs
        // asserts; this is what they are given.
        let (router, small, large, _frames) = test_router();
        assert_eq!(router.broadcast_paclen(small), 60, "the port says less");
        assert_eq!(router.broadcast_paclen(large), 236, "NET/ROM says less");
        let gone = port::Id::new(9).expect("a port");
        assert_eq!(
            router.broadcast_paclen(gone),
            236,
            "a port that has gone leaves NET/ROM's own"
        );
    }

    #[test]
    fn a_nodes_broadcast_is_split_to_fit_the_port_it_goes_out_on() {
        // What the port says beats what NET/ROM says, and it is the
        // frames on the air that must fit, not only the number the
        // splitter was handed.
        let (mut router, small, _large, frames) = test_router();
        router.broadcast();
        let sent: std::vec::Vec<protocol::ax25::Frame> = frames
            .try_iter()
            .map(|bytes| protocol::ax25::Frame::parse(&bytes).expect("a frame"))
            .collect();
        assert!(
            sent.len() > 1,
            "four neighbours do not fit one 60-byte frame: {} frames",
            sent.len()
        );
        for frame in &sent {
            assert_eq!(frame.pid(), Some(Pid::NetRom));
            assert!(
                frame.info().len() <= router.broadcast_paclen(small),
                "a NODES frame of {} bytes on a port that holds 60",
                frame.info().len()
            );
        }
    }

    #[test]
    fn timers_fire_in_deadline_order_and_a_circuits_timer_is_replaced_or_stopped() {
        let mut timers = Timers::default();
        let now = Instant::now();
        timers.set(Timer::Broadcast, now + Duration::from_secs(10));
        timers.set(Timer::T1(id("a")), now + Duration::from_secs(3));
        timers.set(Timer::T2(id("a")), now + Duration::from_secs(1));
        assert_eq!(timers.next(), Some(now + Duration::from_secs(1)));
        // Set again: moved, not doubled.
        timers.set(Timer::T1(id("a")), now + Duration::from_secs(2));
        assert_eq!(timers.by_deadline.len(), 3);
        timers.change(Timer::T2(id("a")), Some(TimerChange::Stop), now);
        assert_eq!(timers.by_deadline.len(), 2);
        assert_eq!(
            timers.expired(now + Duration::from_secs(5)),
            vec![Timer::T1(id("a"))]
        );
        assert_eq!(timers.next(), Some(now + Duration::from_secs(10)));
        timers.change(Timer::Broadcast, Some(TimerChange::Stop), now);
        assert_eq!(timers.next(), None);
        assert!(timers.of_circuit.is_empty());
    }
}

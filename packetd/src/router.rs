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
//! Design: [architecture](../docs/design/ax25-netrom-architecture.md)

use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

use bytes::Bytes;
use protocol::ax25::Pid;
use protocol::netrom::frame::Frame;
use protocol::netrom::header::NetworkHeader;
use protocol::netrom::routing::{Alias, Nodes, Port as PortPolicy, Quality, Routed, Table, Via};
use protocol::netrom::transport::{
    self, Circuit, CircuitId, Circuits, Demuxed, Effects, Indication, TimerChange,
};
use protocol::station;
use tracing::{debug, info, warn};

use crate::config::{NetromConfig, PortNetrom};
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

/// The most information in a NODES broadcast frame.
const NODES_PACLEN: usize = 236;

/// T1's floor and ceiling for a circuit.
const MIN_RTO: Duration = Duration::from_secs(3);
const MAX_RTO: Duration = Duration::from_secs(600);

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

enum Command {
    /// A circuit to `node` for `user`; what becomes of it is said on
    /// the attachment.
    Connect {
        node: station::Id,
        user: station::Id,
        session: Attachment,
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
    pub(crate) obsolescence: u8,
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
    /// `Connected`, or `Closed` with why not.
    pub(crate) fn connect(
        &self,
        node: station::Id,
        user: station::Id,
    ) -> Result<session::Session, NoRouter> {
        let (attachment, session) = session::attach();
        self.commands
            .send(Command::Connect {
                node,
                user,
                session: attachment,
            })
            .map_err(|_| NoRouter)?;
        Ok(session)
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
    pub(crate) alias: Option<Alias>,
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
}

impl Link {
    fn new() -> Self {
        Self {
            session: None,
            up: false,
            queued: VecDeque::new(),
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
}

impl Timer {
    fn circuit(self) -> Option<(CircuitId, u8)> {
        match self {
            Self::T1(id) => Some((id, 1)),
            Self::T2(id) => Some((id, 2)),
            Self::Broadcast => None,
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
            alias: setup.alias.unwrap_or(Alias::BLANK),
            obsolescence_init: config.obsolescence_init,
            min_quality: config.min_quality,
            max_destinations: usize::from(config.max_destinations),
            inp3: None,
        });
        for route in &config.routes {
            table.lock(
                Via {
                    id: route.neighbor,
                    port: route.port,
                },
                route.quality,
            );
        }
        let mut timers = Timers::default();
        timers.set(Timer::Broadcast, Instant::now() + FIRST_BROADCAST);
        Self {
            switch: setup.switch,
            node: setup.node,
            ttl: config.ttl,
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

    fn run(mut self) {
        info!(node = %self.node, "router started");
        loop {
            self.poll_links();
            self.poll_nodes_heard();
            self.deliver_pending();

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
            let timeout = self
                .timers
                .next()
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
        }
        let frame = match Frame::parse(&tapped.data) {
            Ok(frame) => frame,
            Err(e) => {
                debug!(from = %via.id, port = %via.port, error = %e, "not a NET/ROM frame");
                return;
            }
        };
        let origin = frame.network.origin().id();
        if let Some(policy) = self.policy(via.port) {
            self.table.learn(origin, via, policy);
        }
        match self.table.route(frame) {
            Routed::Local(frame) => self.on_local(frame),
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

    /// A frame for this node: to its circuit.
    fn on_local(&mut self, frame: Frame) {
        let origin = frame.network.origin().id();
        let dialled = frame.network.destination().id();
        let now = Instant::now();
        match self
            .circuits
            .on_frame(now, origin, &frame.transport, frame.info, &self.params)
        {
            Demuxed::On(id, effects) => self.apply(id, origin, Some(dialled), effects),
            Demuxed::Unknown(named) => {
                debug!(from = %origin, circuit = %named, "frame for no circuit of ours");
            }
        }
    }

    /// A NODES broadcast heard.
    fn on_datagram(&mut self, heard: Datagram) {
        let Addressing::Ax25 { src, dst, .. } = heard.addressing else {
            return;
        };
        if dst != self.nodes_call {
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
            } => {
                if self.table.best(node).is_none() {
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
                self.apply(id, node, None, effects);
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
                    d.routes().iter().map(move |r| Destination {
                        station: d.id,
                        alias: d.alias,
                        neighbour: r.via.id,
                        port: r.via.port,
                        quality: r.quality,
                        obsolescence: r.obsolescence,
                    })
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
            self.apply(id, remote, None, effects);
        }
    }

    /// What a circuit produced: frames to its node, timers, and word
    /// to its session.
    fn apply(
        &mut self,
        id: CircuitId,
        remote: station::Id,
        dialled: Option<station::Id>,
        effects: Effects,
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
                    self.offer(id, node, user, dialled.unwrap_or(self.node));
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
    }

    /// Offer a node's request to the listeners: taken, it is accepted;
    /// not, it is refused.
    fn offer(&mut self, id: CircuitId, node: station::Id, user: station::Id, dialled: station::Id) {
        let (attachment, session) = session::attach();
        let call = Incoming::Circuit {
            node,
            user,
            dialled,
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
        match self.table.best(node).map(|r| r.via) {
            Some(via) => self.send_via(via, Bytes::from(frame.encode())),
            None => {
                warn!(%node, "no route; frame dropped");
                crate::metrics::record_frame_dropped("netrom_no_route");
            }
        }
    }

    /// A frame down the link to a neighbour, placing the link if there
    /// is none and queueing while it is not ready.
    fn send_via(&mut self, via: Via<port::Id>, bytes: Bytes) {
        let link = self.links.entry(via).or_insert_with(Link::new);
        if link.session.is_none() {
            let local = self
                .switch
                .mac(via.port)
                .map(|mac| mac.local_id())
                .and_then(|id| self.switch.identity(id, Some(via.port)));
            let Some(local) = local else {
                warn!(port = %via.port, "no port to reach a neighbour on");
                return;
            };
            match self.switch.call_for_netrom(via.id, local) {
                Ok(session) => {
                    info!(neighbour = %via.id, port = %via.port, "placing a link to a neighbour");
                    link.session = Some(session.split());
                    link.up = false;
                }
                Err(why) => {
                    warn!(neighbour = %via.id, port = %via.port, ?why, "cannot place a link; frame dropped");
                    crate::metrics::record_frame_dropped("netrom_no_link");
                    return;
                }
            }
        }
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
                    Ok(Some(Received::Data { .. })) => {}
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
            for body in self.table.nodes_for(port, NODES_PACLEN) {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn id(s: &str) -> CircuitId {
        CircuitId::new(s.len() as u8, 1)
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

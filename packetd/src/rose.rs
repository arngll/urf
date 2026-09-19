// SPDX-License-Identifier: MIT

//! ROSE in the daemon: the owner of PID 0x01.
//!
//! One thread owns everything ROSE: the links to the neighbours (an
//! AX.25 link each, placed to a configured neighbour when a call needs
//! it, or given by the switch when a neighbour's ROSE frame arrives
//! on a link it opened), each restarted on channel 0 before it is
//! used (`rose::neighbour`), the virtual calls on them by neighbour
//! and channel (`rose::state`), the static routes, and the timers.
//! A CALL REQUEST for this node's X.121 address is offered to the
//! ROSE listeners and accepted or cleared; one for another address
//! is switched, as Linux's `rose_route.c` switches it: a channel on
//! the neighbour the routes name for it, the two channels paired in
//! the transit table, and every packet on either rewritten to the
//! other's channel until a CLEAR CONFIRMATION crosses or a link goes.
//! The session server places calls through `Handle::connect`.  Calls
//! are session pairs as circuits are: data goes to the session while
//! it has room, and the far end is told RNR while it has none.
//! A neighbour's link takes what it can; what it cannot yet take waits
//! for it and is never dropped, and while more than a high-water mark
//! waits, the sessions of the calls on that link are not read.
//!
//! Design: [architecture](../docs/design/ax25-netrom-architecture.md), rose.

use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

use bytes::Bytes;
use protocol::ax25::Pid;
use protocol::netrom::routing::Via;
use protocol::rose::address::RoseAddress;
use protocol::rose::facility::{Facilities, Failed, Party};
use protocol::rose::neighbour::{MaxCalls, Neighbour};
use protocol::rose::packet::{Cause, Lci, Packet, PacketBody};
use protocol::rose::route::Routes;
use protocol::rose::state::{self, Call, Closed, Indication, TimerChange};
use protocol::station;
use tracing::{debug, info, warn};

use crate::listener::Incoming;
use crate::port;
use crate::session::{self, Attachment, NotTaken, Received, Request};
use crate::switch::{self, Tapped};

/// A link with this much waiting for it is pressed: the sessions of
/// the calls on it are not read until it drains.  What waits is never
/// dropped; what may join it is bounded upstream, data by each call's
/// window and control by one clear or refusal per call or channel.
const LINK_HIGH_WATER: usize = 64;
/// How many pieces a call holds for its window before its session's
/// requests are left waiting.
const CALL_QUEUE: usize = 8;
/// How often the links are polled when nothing else happens.
const POLL: Duration = Duration::from_millis(200);

// ---------------------------------------------------------------------------
// The handle
// ---------------------------------------------------------------------------

/// The session server's way to the ROSE thread.
#[derive(Clone)]
pub(crate) struct Handle {
    commands: crossbeam_channel::Sender<Command>,
}

enum Command {
    Connect {
        dst: RoseAddress,
        user: station::Id,
        called: station::Id,
        session: Attachment,
    },
    Shutdown,
}

/// The node does no ROSE, or its thread is gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NoRose;

impl Handle {
    /// Place a call to `dst` for `user`.  The session hears
    /// `Connected`, or `Closed` with why not.
    pub(crate) fn connect(
        &self,
        dst: RoseAddress,
        user: station::Id,
        called: station::Id,
    ) -> Result<session::Session, NoRose> {
        let (attachment, session) = session::attach();
        self.commands
            .send(Command::Connect {
                dst,
                user,
                called,
                session: attachment,
            })
            .map_err(|_| NoRose)?;
        Ok(session)
    }

    /// Clear every call and stop.
    pub(crate) fn shutdown(&self) {
        let _ = self.commands.send(Command::Shutdown);
    }
}

/// What the ROSE thread is given at start.
pub(crate) struct Setup {
    pub(crate) switch: switch::Handle,
    /// This node's X.121 address.
    pub(crate) address: RoseAddress,
    /// This node's callsign, which a clear says the call failed at.
    pub(crate) node: station::Id,
    pub(crate) routes: Routes<Via<port::Id>>,
    pub(crate) params: state::Params,
    /// How many calls a neighbour link holds at once.
    pub(crate) max_calls: MaxCalls,
    /// Where links send ROSE.
    pub(crate) tap: crossbeam_channel::Receiver<Tapped>,
}

/// Start the ROSE thread.
pub(crate) fn start(setup: Setup) -> std::io::Result<(Handle, std::thread::JoinHandle<()>)> {
    let (commands, commands_rx) = crossbeam_channel::unbounded();
    let thread = std::thread::Builder::new()
        .name("rose".into())
        .spawn(move || Rose::new(setup, commands_rx).run())?;
    Ok((Handle { commands }, thread))
}

// ---------------------------------------------------------------------------
// The thread
// ---------------------------------------------------------------------------

/// A link to a neighbour, as ROSE has it.
struct Link {
    session: Option<(session::Reader, session::Writer)>,
    /// The link is up: what is queued may go.
    up: bool,
    /// Packets waiting for the link.
    queued: VecDeque<Bytes>,
    /// The restart on channel 0, and the channels.
    neighbour: Neighbour,
}

impl Link {
    fn new(max_calls: MaxCalls) -> Self {
        Self {
            session: None,
            up: false,
            queued: VecDeque::new(),
            neighbour: Neighbour::new(max_calls),
        }
    }
}

/// A call and the session it serves.
struct Served {
    call: Call,
    attachment: Attachment,
    /// What the call delivered while the session had no room.
    pending: VecDeque<Bytes>,
}

type CallKey = (Via<port::Id>, Lci);

/// A call switched through this node: the other side of the pairing,
/// and what the CALL REQUEST said, which a call looping back would
/// say again.
#[derive(Debug, Clone)]
struct Transit {
    other: CallKey,
    calling_address: RoseAddress,
    calling_call: station::Id,
    called_call: station::Id,
    rand: Option<u16>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Timer {
    /// The call's own timer: T1, T2, T3 or the hold-back.
    Call(CallKey),
    Idle(CallKey),
    /// A neighbour's restart.
    T0(Via<port::Id>),
}

/// The timers by deadline, and each one's deadline.
#[derive(Default)]
struct Timers {
    by_deadline: BTreeMap<(Instant, u64), Timer>,
    of: BTreeMap<Timer, (Instant, u64)>,
    seq: u64,
}

impl Timers {
    fn change(&mut self, timer: Timer, change: Option<TimerChange>, now: Instant) {
        match change {
            Some(TimerChange::Start(after)) => {
                self.cancel(timer);
                self.seq += 1;
                self.by_deadline.insert((now + after, self.seq), timer);
                self.of.insert(timer, (now + after, self.seq));
            }
            Some(TimerChange::Stop) => self.cancel(timer),
            None => {}
        }
    }

    fn cancel(&mut self, timer: Timer) {
        if let Some(key) = self.of.remove(&timer) {
            self.by_deadline.remove(&key);
        }
    }

    fn next(&self) -> Option<Instant> {
        self.by_deadline.keys().next().map(|(at, _)| *at)
    }

    fn expired(&mut self, now: Instant) -> Vec<Timer> {
        let mut fired = Vec::new();
        while let Some((&key, &timer)) = self.by_deadline.iter().next() {
            if key.0 > now {
                break;
            }
            self.by_deadline.remove(&key);
            self.of.remove(&timer);
            fired.push(timer);
        }
        fired
    }
}

struct Rose {
    switch: switch::Handle,
    address: RoseAddress,
    node: station::Id,
    routes: Routes<Via<port::Id>>,
    params: state::Params,
    max_calls: MaxCalls,
    tap: crossbeam_channel::Receiver<Tapped>,
    commands: crossbeam_channel::Receiver<Command>,
    links: BTreeMap<Via<port::Id>, Link>,
    calls: BTreeMap<CallKey, Served>,
    transits: BTreeMap<CallKey, Transit>,
    timers: Timers,
}

enum Picked {
    Tap,
    Command,
    Call(CallKey),
    Nothing,
}

impl Rose {
    fn new(setup: Setup, commands: crossbeam_channel::Receiver<Command>) -> Self {
        Self {
            switch: setup.switch,
            address: setup.address,
            node: setup.node,
            routes: setup.routes,
            params: setup.params,
            max_calls: setup.max_calls,
            tap: setup.tap,
            commands,
            links: BTreeMap::new(),
            calls: BTreeMap::new(),
            transits: BTreeMap::new(),
            timers: Timers::default(),
        }
    }

    fn run(mut self) {
        info!(address = %self.address, "rose started");
        loop {
            self.poll_links();
            self.flush_all();
            self.deliver_pending();
            let requests: Vec<(CallKey, crossbeam_channel::Receiver<Request>)> = self
                .calls
                .iter()
                .filter(|(key, s)| s.call.queued() < CALL_QUEUE && !self.pressed(key.0))
                .map(|(key, s)| (*key, s.attachment.requests().clone()))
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
                    Ok(i) => Picked::Call(requests[i - first].0),
                    Err(_) => Picked::Nothing,
                }
            };
            match picked {
                Picked::Tap => match self.tap.try_recv() {
                    Ok(tapped) => self.on_tapped(tapped),
                    Err(crossbeam_channel::TryRecvError::Disconnected) => {
                        info!("the switch is gone; rose stopping");
                        break;
                    }
                    Err(crossbeam_channel::TryRecvError::Empty) => {}
                },
                Picked::Command => match self.commands.try_recv() {
                    Ok(Command::Shutdown) | Err(crossbeam_channel::TryRecvError::Disconnected) => {
                        self.shutdown();
                        break;
                    }
                    Ok(Command::Connect {
                        dst,
                        user,
                        called,
                        session,
                    }) => {
                        self.connect(dst, user, called, session);
                    }
                    Err(crossbeam_channel::TryRecvError::Empty) => {}
                },
                Picked::Call(key) => {
                    let request = requests
                        .iter()
                        .find(|(k, _)| *k == key)
                        .map(|(_, rx)| rx.try_recv());
                    match request {
                        Some(Ok(Request::Data { data, .. })) => {
                            self.drive(key, |c| c.send(data, false));
                        }
                        Some(Ok(Request::Disconnect)) => {
                            self.drive(key, Call::goodbye);
                        }
                        Some(Err(crossbeam_channel::TryRecvError::Disconnected)) => {
                            self.session_gone(key);
                        }
                        Some(Err(crossbeam_channel::TryRecvError::Empty)) | None => {}
                    }
                }
                Picked::Nothing => {}
            }
            self.fire_timers();
        }
        info!("rose stopped");
    }

    // --- inputs ---

    /// A ROSE packet off a link.
    fn on_tapped(&mut self, tapped: Tapped) {
        let via = Via {
            id: tapped.key.0,
            port: tapped.port,
        };
        if let Some(session) = tapped.session {
            let max_calls = self.max_calls;
            let link = self
                .links
                .entry(via)
                .or_insert_with(|| Link::new(max_calls));
            link.session = Some(session.split());
            link.up = true;
            debug!(neighbour = %via.id, port = %via.port, "ROSE: a neighbour's link");
        }
        let packet = match Packet::parse(&tapped.data) {
            Ok(packet) => packet,
            Err(e) => {
                debug!(from = %via.id, error = %e, "ROSE packet that does not parse");
                return;
            }
        };
        debug!(from = %via.id, lci = %packet.lci, body = ?packet.body, "ROSE packet");
        if packet.lci == Lci::ZERO {
            let max_calls = self.max_calls;
            self.links
                .entry(via)
                .or_insert_with(|| Link::new(max_calls));
            let effects = self
                .links
                .get_mut(&via)
                .expect("just made")
                .neighbour
                .on_channel_zero(&packet);
            self.apply_link(via, effects);
            return;
        }
        let key = (via, packet.lci);
        if let PacketBody::ClearRequest { facilities, .. } = &packet.body
            && !facilities.is_empty()
        {
            match Failed::parse(facilities) {
                Ok(Some(failed)) => {
                    info!(neighbour = %via.id, lci = %packet.lci,
                        at = %failed.call, address = %failed.address,
                        "ROSE: the call failed there");
                }
                Ok(None) => {}
                Err(e) => {
                    debug!(neighbour = %via.id, lci = %packet.lci, error = %e,
                        "ROSE: a clear with facilities that do not parse")
                }
            }
        }
        if let Some(transit) = self.transits.get(&key).cloned() {
            if let PacketBody::CallRequest { .. } = packet.body {
                // A new call on a switched channel: the old pairing is
                // over, as Linux takes it.
                info!(neighbour = %via.id, lci = %packet.lci, "ROSE: a call on a switched channel");
                self.end_transit(key);
            } else {
                let over = matches!(packet.body, PacketBody::ClearConfirmation);
                let (other_via, other_lci) = transit.other;
                self.send_on(
                    other_via,
                    Packet {
                        lci: other_lci,
                        body: packet.body,
                    },
                );
                if over {
                    info!(neighbour = %via.id, lci = %packet.lci, "ROSE: switched call over");
                    self.end_transit(key);
                }
                return;
            }
        }
        if self.calls.contains_key(&key) {
            if let PacketBody::CallRequest { .. } = packet.body {
                // A new call on a channel we had one on: the old one
                // is over, as Linux takes it.
                info!(neighbour = %via.id, lci = %packet.lci, "ROSE: a call on a busy channel");
                if let Some(served) = self.calls.remove(&key) {
                    self.timers.cancel(Timer::Call(key));
                    self.timers.cancel(Timer::Idle(key));
                    served.attachment.send_closed(session::Closed::Normal);
                }
            } else {
                self.drive(key, |c| c.on_packet(&packet));
                return;
            }
        }
        match packet.body {
            PacketBody::CallRequest {
                dest,
                src,
                facilities,
            } => self.on_call_request(key, dest, src, facilities),
            PacketBody::ClearRequest { .. } => {
                // A clear for a call we do not have: confirmed, as Linux does.
                self.send_on(
                    via,
                    Packet {
                        lci: packet.lci,
                        body: PacketBody::ClearConfirmation,
                    },
                );
            }
            other => {
                debug!(neighbour = %via.id, lci = %packet.lci, ?other, "ROSE: packet for no call")
            }
        }
    }

    /// A CLEAR REQUEST that says the call failed here, this node
    /// being the one refusing it.
    fn refusal(&self, lci: Lci, cause: Cause) -> Packet {
        refused_here(
            lci,
            cause,
            Failed {
                call: self.node,
                address: self.address,
            },
        )
    }

    /// A CALL REQUEST on a free channel: for us, offered to the
    /// listeners; for anyone else, switched through.
    fn on_call_request(&mut self, key: CallKey, dest: RoseAddress, src: RoseAddress, raw: Bytes) {
        let (via, lci) = key;
        let facilities = match Facilities::parse(&raw) {
            Ok((facilities, _)) => facilities,
            Err(e) => {
                warn!(neighbour = %via.id, %lci, error = %e, "ROSE: CALL REQUEST with facilities that do not parse");
                self.send_on(via, self.refusal(lci, Cause::InvalidFacility));
                return;
            }
        };
        if facilities.called.address != self.address {
            self.switch_call(key, dest, src, facilities, raw);
            return;
        }
        let (attachment, session) = session::attach();
        let offered = self.switch.listeners().offer(Incoming::Rose {
            port: via.port,
            called: facilities.called.address,
            calling: facilities.calling.address,
            user: facilities.calling.call,
            session,
        });
        match offered {
            Ok(()) => {
                info!(neighbour = %via.id, %lci, calling = %facilities.calling.address,
                    user = %facilities.calling.call, called_call = %facilities.called.call,
                    "ROSE: call taken");
                let (call, effects) = Call::incoming(lci, facilities, self.params, false);
                self.calls.insert(
                    key,
                    Served {
                        call,
                        attachment,
                        pending: VecDeque::new(),
                    },
                );
                self.apply(key, effects);
                self.tell(key, Received::Connected);
            }
            Err(_) => {
                info!(neighbour = %via.id, %lci, "ROSE: nobody listens; cleared");
                self.send_on(via, self.refusal(lci, Cause::NotObtainable));
            }
        }
    }

    /// A CALL REQUEST for another node, switched to the neighbour the
    /// routes name for it: a channel there, the two paired, the
    /// request sent on.  A call that loops back to this node, a
    /// destination no route reaches, a neighbour that cannot be
    /// linked, or a neighbour with no free channel, is cleared with
    /// the cause Linux gives.
    fn switch_call(
        &mut self,
        key: CallKey,
        dest: RoseAddress,
        src: RoseAddress,
        facilities: Facilities,
        raw: Bytes,
    ) {
        let (via, lci) = key;
        let looping = self.transits.values().any(|t| {
            t.rand == facilities.rand
                && t.calling_address == src
                && t.calling_call == facilities.calling.call
                && t.called_call == facilities.called.call
        });
        if looping {
            info!(neighbour = %via.id, %lci, called = %dest, "ROSE: a call looping back; not obtainable");
            self.send_on(via, self.refusal(lci, Cause::NotObtainable));
            return;
        }
        let next = self
            .routes
            .neighbours_for(&dest)
            .copied()
            .find(|next| *next != via);
        let Some(next) = next else {
            info!(neighbour = %via.id, %lci, called = %dest, "ROSE: a call for another node; no route; not obtainable");
            self.send_on(via, self.refusal(lci, Cause::NotObtainable));
            return;
        };
        if !self.open_link(next) {
            self.send_on(via, self.refusal(lci, Cause::OutOfOrder));
            return;
        }
        let in_use = |lci: Lci| {
            self.calls.contains_key(&(next, lci)) || self.transits.contains_key(&(next, lci))
        };
        let Some(next_lci) = self.links[&next].neighbour.new_lci(in_use) else {
            warn!(neighbour = %next.id, "ROSE: no free channel to switch a call onto");
            self.send_on(via, self.refusal(lci, Cause::NetworkCongestion));
            return;
        };
        info!(neighbour = %via.id, %lci, called = %dest, calling = %src,
            next = %next.id, next_lci = %next_lci, "ROSE: call switched");
        let there = (next, next_lci);
        let transit = Transit {
            other: there,
            calling_address: src,
            calling_call: facilities.calling.call,
            called_call: facilities.called.call,
            rand: facilities.rand,
        };
        self.transits.insert(
            there,
            Transit {
                other: key,
                ..transit.clone()
            },
        );
        self.transits.insert(key, transit);
        self.send_on(
            next,
            Packet {
                lci: next_lci,
                body: PacketBody::CallRequest {
                    dest,
                    src,
                    facilities: raw,
                },
            },
        );
    }

    /// A pairing is over: both sides forgotten.
    fn end_transit(&mut self, key: CallKey) {
        if let Some(transit) = self.transits.remove(&key) {
            self.transits.remove(&transit.other);
        }
    }

    /// Place a call for the session server: to `called` at `dst`,
    /// from this node under `user`.
    fn connect(
        &mut self,
        dst: RoseAddress,
        user: station::Id,
        called: station::Id,
        attachment: Attachment,
    ) {
        // An address this station answers at is served here.  There is
        // no route to ourselves, and a call that found one would go out
        // only to come straight back.  This node's own address is its
        // own to know; anything else it is called, the switch knows.
        if dst == self.address || self.switch.answers_at(&crate::listener::Address::X121(dst)) {
            info!(%dst, %user, "ROSE: a call to this node, over the loopback");
            let here = self.address;
            crate::loopback::hand_over(&self.switch, attachment, dst, |session| {
                crate::listener::Incoming::Rose {
                    port: crate::port::LOCAL,
                    called: here,
                    calling: here,
                    user,
                    session,
                }
            });
            return;
        }
        let Some(via) = self.routes.neighbours_for(&dst).next().copied() else {
            warn!(%dst, "ROSE: no route");
            attachment.send_closed(session::Closed::NoRoute);
            return;
        };
        if !self.open_link(via) {
            attachment.send_closed(session::Closed::NoRoute);
            return;
        }
        let in_use = |lci: Lci| {
            self.calls.contains_key(&(via, lci)) || self.transits.contains_key(&(via, lci))
        };
        let Some(lci) = self.links[&via].neighbour.new_lci(in_use) else {
            warn!(neighbour = %via.id, "ROSE: no free channel");
            attachment.send_closed(session::Closed::Busy);
            return;
        };
        let facilities = Facilities {
            called: Party {
                address: dst,
                call: called,
                digis: vec![],
            },
            calling: Party {
                address: self.address,
                call: user,
                digis: vec![],
            },
            rand: None,
            failed: None,
        };
        info!(%dst, %called, %user, neighbour = %via.id, %lci, "ROSE: placing a call");
        let (call, effects) = Call::request(lci, facilities, self.params);
        let key = (via, lci);
        self.calls.insert(
            key,
            Served {
                call,
                attachment,
                pending: VecDeque::new(),
            },
        );
        self.apply(key, effects);
    }

    // --- calls ---

    fn drive(&mut self, key: CallKey, act: impl FnOnce(&mut Call) -> state::Effects) {
        let Some(served) = self.calls.get_mut(&key) else {
            return;
        };
        let effects = act(&mut served.call);
        self.apply(key, effects);
    }

    /// What a call produced: packets to its neighbour, timers, and
    /// word to its session.
    fn apply(&mut self, key: CallKey, effects: state::Effects) {
        let (via, lci) = key;
        let now = Instant::now();
        for packet in effects.transmit {
            self.send_on(via, packet);
        }
        self.timers
            .change(Timer::Call(key), effects.timers.timer, now);
        self.timers
            .change(Timer::Idle(key), effects.timers.idle, now);
        for indication in effects.indications {
            match indication {
                Indication::Connected => {
                    info!(neighbour = %via.id, %lci, "ROSE: call up");
                    self.tell(key, Received::Connected);
                }
                Indication::Data { data, .. } => self.deliver(key, data),
                Indication::Closed(why) => {
                    info!(neighbour = %via.id, %lci, %why, "ROSE: call closed");
                    self.timers.cancel(Timer::Call(key));
                    self.timers.cancel(Timer::Idle(key));
                    if let Some(served) = self.calls.remove(&key) {
                        served.attachment.send_closed(match why {
                            Closed::Timeout => session::Closed::Timeout,
                            Closed::Refused { cause, .. } | Closed::Peer { cause, .. } => {
                                closed_for(cause)
                            }
                            Closed::Local => session::Closed::Normal,
                        });
                    }
                }
            }
        }
    }

    fn tell(&mut self, key: CallKey, what: Received) {
        let slot = match self.calls.get(&key) {
            Some(served) => served.attachment.room(),
            None => return,
        };
        match slot {
            Ok(Some(slot)) => {
                slot.send(what);
            }
            Ok(None) => warn!(lci = %key.1, "ROSE: session not reading; not told"),
            Err(session::Gone) => self.session_gone(key),
        }
    }

    /// Data the call delivered: to the session while it has room, and
    /// kept, with the far end told RNR, while it has none.
    fn deliver(&mut self, key: CallKey, data: Bytes) {
        let Some(served) = self.calls.get_mut(&key) else {
            return;
        };
        debug!(lci = %key.1, "ROSE: session let go; clearing once what it wrote is acknowledged");
        match served.attachment.room() {
            Ok(Some(slot)) => {
                slot.send(Received::Data {
                    pid: Pid::NoLayer3,
                    data,
                });
            }
            Ok(None) => {
                served.pending.push_back(data);
                self.drive(key, |c| c.room(false));
            }
            Err(session::Gone) => self.session_gone(key),
        }
    }

    fn deliver_pending(&mut self) {
        let waiting: Vec<CallKey> = self
            .calls
            .iter()
            .filter(|(_, s)| !s.pending.is_empty())
            .map(|(key, _)| *key)
            .collect();
        for key in waiting {
            let mut gone = false;
            let mut emptied = false;
            if let Some(served) = self.calls.get_mut(&key) {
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
                self.session_gone(key);
            } else if emptied {
                self.drive(key, |c| c.room(true));
            }
        }
    }

    /// The session behind a call has gone: what it wrote is still
    /// delivered and acknowledged before the far end is told, as for
    /// a goodbye, and what was waiting for it is dropped.
    fn session_gone(&mut self, key: CallKey) {
        let Some(served) = self.calls.get_mut(&key) else {
            return;
        };
        if !served.pending.is_empty() {
            debug!(lci = %key.1, "ROSE: session let go; clearing once what it wrote is acknowledged");
        }
        served.pending.clear();
        self.drive(key, Call::goodbye);
    }

    // --- links ---

    /// A packet to a neighbour, through its restart machine: sent when
    /// the link is restarted, else kept until it is.
    fn send_on(&mut self, via: Via<port::Id>, packet: Packet) {
        if !self.open_link(via) {
            return;
        }
        let effects = self
            .links
            .get_mut(&via)
            .expect("opened")
            .neighbour
            .send(packet);
        self.apply_link(via, effects);
    }

    /// What a neighbour's restart machine produced.
    fn apply_link(&mut self, via: Via<port::Id>, effects: protocol::rose::neighbour::Effects) {
        let now = Instant::now();
        self.timers.change(Timer::T0(via), effects.t0, now);
        for packet in effects.transmit {
            self.queue_bytes(via, Bytes::from(packet.encode()));
        }
    }

    fn queue_bytes(&mut self, via: Via<port::Id>, bytes: Bytes) {
        let Some(link) = self.links.get_mut(&via) else {
            return;
        };
        link.queued.push_back(bytes);
        self.flush(via);
    }

    /// Whether the link to `via` has more waiting for it than the
    /// high-water mark, counting what waits for its restart.
    fn pressed(&self, via: Via<port::Id>) -> bool {
        self.links
            .get(&via)
            .is_some_and(|link| link.queued.len() + link.neighbour.waiting() >= LINK_HIGH_WATER)
    }

    /// Place the link to `via` if there is none.
    fn open_link(&mut self, via: Via<port::Id>) -> bool {
        let max_calls = self.max_calls;
        let link = self
            .links
            .entry(via)
            .or_insert_with(|| Link::new(max_calls));
        if link.session.is_some() {
            return true;
        }
        let local = self
            .switch
            .mac(via.port)
            .map(|mac| mac.local_id())
            .and_then(|id| self.switch.identity(id, Some(via.port)));
        let Some(local) = local else {
            warn!(port = %via.port, "ROSE: no port to reach a neighbour on");
            return false;
        };
        match self.switch.call_for_rose(via.id, local) {
            Ok(session) => {
                info!(neighbour = %via.id, port = %via.port, "ROSE: placing a link to a neighbour");
                link.session = Some(session.split());
                link.up = false;
                true
            }
            Err(why) => {
                warn!(neighbour = %via.id, port = %via.port, ?why, "ROSE: cannot place a link");
                false
            }
        }
    }

    /// What waits for any link that is up goes down it while it takes
    /// it: a link that had no room gets another try each turn.
    fn flush_all(&mut self) {
        let waiting: Vec<Via<port::Id>> = self
            .links
            .iter()
            .filter(|(_, link)| link.up && !link.queued.is_empty())
            .map(|(via, _)| *via)
            .collect();
        for via in waiting {
            self.flush(via);
        }
    }

    /// What is queued for a neighbour goes down its link while the
    /// link takes it.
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
            match writer.try_send(Pid::X25Plp, bytes) {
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

    /// What the neighbour links have said: up, or gone.  A link that
    /// comes up is restarted.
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
            info!(neighbour = %via.id, port = %via.port, "ROSE: link to neighbour up");
            let effects = self
                .links
                .get_mut(&via)
                .expect("polled")
                .neighbour
                .restart();
            self.apply_link(via, effects);
            self.flush(via);
        }
        for via in lost {
            self.link_lost(via);
        }
    }

    /// The link to a neighbour is gone: every call on it is over.
    fn link_lost(&mut self, via: Via<port::Id>) {
        if let Some(link) = self.links.remove(&via) {
            info!(neighbour = %via.id, port = %via.port, queued = link.queued.len(), "ROSE: link to neighbour gone");
        }
        self.timers.cancel(Timer::T0(via));
        let switched: Vec<CallKey> = self
            .transits
            .keys()
            .filter(|k| k.0 == via)
            .copied()
            .collect();
        for key in switched {
            let Some(transit) = self.transits.remove(&key) else {
                continue;
            };
            self.transits.remove(&transit.other);
            if transit.other.0 != via {
                info!(neighbour = %transit.other.0.id, lci = %transit.other.1,
                    "ROSE: switched call cleared; its other link is gone");
                self.send_on(
                    transit.other.0,
                    self.refusal(transit.other.1, Cause::OutOfOrder),
                );
            }
        }
        let keys: Vec<CallKey> = self.calls.keys().filter(|k| k.0 == via).copied().collect();
        for key in keys {
            self.timers.cancel(Timer::Call(key));
            self.timers.cancel(Timer::Idle(key));
            if let Some(served) = self.calls.remove(&key) {
                served.attachment.send_closed(session::Closed::LinkFailure);
            }
        }
    }

    // --- timers ---

    fn fire_timers(&mut self) {
        let now = Instant::now();
        for timer in self.timers.expired(now) {
            debug!(?timer, "ROSE: timer fired");
            match timer {
                Timer::Call(key) => self.drive(key, Call::timer_expired),
                Timer::Idle(key) => self.drive(key, Call::idle_expired),
                Timer::T0(via) => {
                    if let Some(link) = self.links.get_mut(&via) {
                        let effects = link.neighbour.t0_expired();
                        self.apply_link(via, effects);
                    }
                }
            }
        }
    }

    fn shutdown(&mut self) {
        for (key, served) in std::mem::take(&mut self.calls) {
            served
                .attachment
                .send_closed(session::Closed::EngineShutdown);
            self.send_on(key.0, clear(key.1, Cause::DteOriginated));
        }
        for (key, transit) in std::mem::take(&mut self.transits) {
            if key < transit.other {
                self.send_on(key.0, clear(key.1, Cause::DteOriginated));
                self.send_on(
                    transit.other.0,
                    clear(transit.other.1, Cause::DteOriginated),
                );
            }
        }
        self.links.clear();
    }
}

/// What a far end's clear means to the session: a link out of order
/// is a link failure, an address not obtainable is no route, a busy
/// number or a congested network is busy, and the rest is the far
/// end hanging up.
fn closed_for(cause: Cause) -> session::Closed {
    match cause {
        Cause::OutOfOrder => session::Closed::LinkFailure,
        Cause::NotObtainable => session::Closed::NoRoute,
        Cause::NumberBusy | Cause::NetworkCongestion => session::Closed::Busy,
        Cause::DteOriginated
        | Cause::InvalidFacility
        | Cause::AccessBarred
        | Cause::RemoteProcedure
        | Cause::LocalProcedure
        | Cause::ShipAbsent
        | Cause::Other(_) => session::Closed::Normal,
    }
}

/// A CLEAR REQUEST on `lci` for `cause`.
fn clear(lci: Lci, cause: Cause) -> Packet {
    Packet {
        lci,
        body: PacketBody::ClearRequest {
            cause,
            diagnostic: 0,
            facilities: Bytes::new(),
        },
    }
}

/// A CLEAR REQUEST that says where the call failed: this node, since
/// it is this node refusing it.  A caller that hears it knows how far
/// the call got, which a cause alone does not say.
fn refused_here(lci: Lci, cause: Cause, at: Failed) -> Packet {
    Packet {
        lci,
        body: PacketBody::ClearRequest {
            cause,
            diagnostic: 0,
            facilities: Bytes::from(at.encode()),
        },
    }
}

#[cfg(test)]
mod tests {
    use protocol::rose::facility::Failed;

    use super::{Cause, Lci, Packet, PacketBody, RoseAddress, refused_here, station};

    /// A ROSE thread for this node at `address`, with no neighbours.
    fn rose_at(address: &str) -> (super::Rose, crate::switch::Handle) {
        let node = station::Id::try_from("NJ7P-3").expect("a station");
        let (mgmt_tx, _mgmt_rx) = crossbeam_channel::unbounded();
        let switch = crate::switch::Handle::new(
            std::sync::Arc::new(std::collections::BTreeMap::new()),
            node,
            mgmt_tx,
        );
        let (_tap_tx, tap) = crossbeam_channel::unbounded();
        let (_commands_tx, commands) = crossbeam_channel::unbounded();
        let setup = super::Setup {
            switch: switch.clone(),
            address: RoseAddress::parse_str(address).expect("an address"),
            node,
            routes: protocol::rose::route::Routes::default(),
            params: protocol::rose::state::Params::default(),
            max_calls: protocol::rose::neighbour::MaxCalls::LINUX,
            tap,
        };
        (super::Rose::new(setup, commands), switch)
    }

    /// A call to this node's own address is served here.
    ///
    /// It used to go to `routes.neighbours_for`, which either found no
    /// route or sent the call out to come straight back.
    #[test]
    fn a_call_to_our_own_address_is_served_over_the_loopback() {
        let here = "2043651001";
        let (mut rose, switch) = rose_at(here);
        let (_listener, calls) = switch.listeners().register(
            crate::listener::Kind::Rose,
            crate::listener::Address::X121(RoseAddress::parse_str(here).expect("an address")),
            crate::listener::Ports::Every,
            std::num::NonZeroUsize::new(4).unwrap(),
        );

        let (attachment, mut caller) = crate::session::attach();
        let user = station::Id::try_from("N7LEM").expect("a station");
        rose.connect(
            RoseAddress::parse_str(here).expect("an address"),
            user,
            station::Id::try_from("NJ7P-3").expect("a station"),
            attachment,
        );

        let crate::listener::Incoming::Rose { port, called, .. } = calls
            .try_take()
            .expect("offered to the listener for our address")
        else {
            panic!("a ROSE call over the loopback is a Rose");
        };
        assert_eq!(port, crate::port::LOCAL, "it arrived on the loopback");
        assert_eq!(called, RoseAddress::parse_str(here).expect("an address"));

        // And the caller is connected, not refused.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let connected = loop {
            if let Some(received) = caller.try_recv() {
                break received;
            }
            assert!(std::time::Instant::now() < deadline, "nothing was said");
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        assert_eq!(connected, crate::session::Received::Connected);
    }

    /// A node that refuses a call says where it failed: itself.  A
    /// caller told only the cause learns nothing about how far the call
    /// got.
    #[test]
    fn a_refusal_says_the_call_failed_at_this_node() {
        let at = Failed {
            call: station::Id::try_from("NJ7P-3").expect("a station"),
            address: RoseAddress::parse_str("2043651001").expect("an address"),
        };
        let packet = refused_here(
            Lci::try_from(9).expect("a channel"),
            Cause::NotObtainable,
            at.clone(),
        );
        let PacketBody::ClearRequest {
            cause,
            diagnostic,
            facilities,
        } = &packet.body
        else {
            panic!("a clear, got {:?}", packet.body);
        };
        assert_eq!(*cause, Cause::NotObtainable);
        assert_eq!(*diagnostic, 0);
        assert_eq!(Failed::parse(facilities), Ok(Some(at)));

        // And it survives the wire.
        let there = Packet::parse(&packet.encode()).expect("our own packet");
        assert_eq!(there, packet);
    }
}

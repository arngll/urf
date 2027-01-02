// SPDX-License-Identifier: ISC

//! ROSE in the daemon: the owner of PID 0x01.
//!
//! One thread owns everything ROSE: the links to the neighbors (an
//! AX.25 link each, placed to a configured neighbor when a call needs
//! it, or given by the switch when a neighbor's ROSE frame arrives
//! on a link it opened), each restarted on channel 0 before it is
//! used (`rose::neighbor`), the virtual calls on them by neighbor
//! and channel (`rose::state`), the static routes, and the timers.
//! A CALL REQUEST for this node's X.121 address is offered to the
//! ROSE listeners and accepted or cleared; one for another address
//! is switched to the first neighbor the routes name for it that can
//! take it.  A network-level
//! refusal before CALL ACCEPTED, or the neighbor's link lost under it,
//! sends the call to the next neighbor the routes name, as W2VY's
//! switch does, for a call this node places as for one it switches.
//! A user's AX.25 link the switch answered as a ROSE switch's, its
//! path naming this node and then an address, has the call it asks for
//! placed the same way and spliced to it (`splice`); a call for this
//! node's address or coverage that no listener takes is held while a
//! link is placed to its user on the user port, and spliced to it.
//! The session server places calls through `Handle::connect`.  Calls
//! are session pairs as circuits are: data goes to the session while
//! it has room, and the far end is told RNR while it has none.
//! A neighbor's link takes what it can; what it cannot yet take waits
//! for it and is never dropped, and while more than a high-water mark
//! waits, the sessions of the calls on that link are not read.
//!
//! Design: [architecture](/docs/packetd/design/ax25-netrom-architecture.md), rose.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::num::{NonZeroU8, NonZeroUsize};
use std::time::{Duration, Instant};

use bytes::Bytes;
use jiff::Timestamp;
use protocol::netrom::routing::Via;
use protocol::rose::access;
use protocol::rose::annex_c::{
    self, Action, INVALID_CALLED_ADDRESS, INVALID_CALLING_ADDRESS, INVALID_FACILITY_LENGTH,
    INVALID_GENERAL_FORMAT_IDENTIFIER, PACKET_TOO_SHORT, UNASSIGNED_LOGICAL_CHANNEL,
    UNIDENTIFIABLE,
};
use protocol::rose::far_end;
use protocol::rose::neighbor::{self, Neighbor};
use protocol::rose::route::Routes;
use protocol::rose::state::{
    self, Call, CallRequest, ClearRequest, Closed, Indication, Unreadable,
};
use tokio::sync::oneshot;
use tracing::{debug, info, warn};
use urf::packet::wire::{self, ResetRefused, Settings};
use urf::rose::codec::facility::{self, Facilities, Failed, Party};
use urf::rose::codec::packet::{Cause, DATA_HEADER, Error, Lci, Packet, PacketBody, Refused};
use urf::rose::wire::{
    Dial, FarEnds, InterruptRefused, OptionName, Role, Setting, Station, UserData, Workaround,
};
use urf::rose::{self, Address, Addresses, MaxCalls};
use urf::station;

use crate::listener::{Incoming, NotTaken};
use crate::neighbor::{Linked, Links, NeighborLink};
use crate::port;
use crate::served::{self, LARGEST_PACKET, Picked, Piece, Serving};
use crate::session::{self, Attachment, Clear, Established, Progress, Received, Request, Sending};
use crate::splice::Answer;
use crate::switch::{self, FromLink, LinkKey, Owner, StartedOver, Tapped};
use crate::timers::Timers;

mod splice;
use splice::{RoseCall, Splice, Unanswered, UserLink};

/// A link with this much waiting for it is pressed: the sessions of
/// the calls on it are not read until it drains.  What waits is never
/// dropped.
const LINK_HIGH_WATER: usize = 64;
const LINK_LIMIT: usize = 1024;
/// How many pieces a call holds for its window before its session's
/// requests are left waiting.
const CALL_QUEUE: usize = 8;

const CLEARS_CONFIRMED_IN_A_ROW: u8 = 2;

const TIME_EXPIRED: u8 = 48;

const EXPLANATION: usize = 3;
const TEN_DIGITS: u8 = 10;

const LONGEST_PACLEN: NonZeroUsize = NonZeroUsize::new(LARGEST_PACKET as usize).unwrap();

const GOODBYE: Clear = Clear { cause: Cause::DteOriginated, diagnostic: 0 };
const NO_ROUTE: Clear = Clear { cause: Cause::NotObtainable, diagnostic: 0 };
const LOOPED: Clear = Clear { cause: Cause::NotObtainable, diagnostic: 120 };
const OUT_OF_ORDER: Clear = Clear { cause: Cause::OutOfOrder, diagnostic: 0 };
const NO_CHANNEL: Clear = Clear { cause: Cause::NetworkCongestion, diagnostic: 71 };
const TOO_LONG_FOR_LINK: Clear =
    Clear { cause: Cause::IncompatibleDestination, diagnostic: state::PACKET_TOO_LONG };
const BAD_FACILITIES: Clear = Clear { cause: Cause::InvalidFacility, diagnostic: 76 };

pub(crate) fn far_ends(listed: &FarEnds) -> far_end::Table {
    listed.iter().map(|(prefix, options)| (*prefix, workarounds(options))).collect()
}

fn workarounds(options: &BTreeSet<Workaround>) -> state::Workarounds {
    options.iter().copied().map(workaround).collect()
}

fn workaround(option: Workaround) -> state::Workarounds {
    match option {
        Workaround::LongDataPackets => state::Workarounds::LONG_DATA_PACKETS,
        Workaround::MessagePerPacket => state::Workarounds::MESSAGE_PER_PACKET,
        Workaround::NoInterrupts => state::Workarounds::NO_INTERRUPTS,
        Workaround::ResendAfterReset => state::Workarounds::RESEND_AFTER_RESET,
        Workaround::ConfirmsCollisions => state::Workarounds::CONFIRMS_COLLISIONS,
    }
}

// ---------------------------------------------------------------------------
// The handle
// ---------------------------------------------------------------------------

/// The session server's way to the ROSE thread.
#[derive(Clone)]
pub(crate) struct Handle {
    commands: crossbeam_channel::Sender<Command>,
}

pub(crate) enum Command {
    Connect { from: Station, dial: Box<Dial>, session: Attachment },
    Routes(Routes<Via<port::Num>>),
    FarEnds(far_end::Table),
    Report(Report),
    PortsStarted,
    Quiesce(crossbeam_channel::Sender<()>),
    Shutdown,
}

pub(crate) enum Report {
    Neighbors(oneshot::Sender<NeighborStates>),
    Switched(oneshot::Sender<Vec<SwitchedCall>>),
    Links(oneshot::Sender<Vec<NeighborLink>>),
}

pub(crate) type NeighborStates = BTreeMap<Via<port::Num>, NeighborState>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NeighborState {
    pub(crate) restarted: bool,
    pub(crate) role: Role,
    pub(crate) restart_again_at: Option<Instant>,
    pub(crate) out_of_order_until: Option<Instant>,
    pub(crate) calls: usize,
}

impl NeighborState {
    pub(crate) fn at(&self, now: Instant) -> rose::wire::NeighborState {
        let left = |until: Instant| until.saturating_duration_since(now);
        rose::wire::NeighborState {
            restarted: self.restarted,
            role: self.role,
            restart_again_in: self.restart_again_at.map(left),
            out_of_order_for: self.out_of_order_until.map(left),
            calls: u32::try_from(self.calls).unwrap_or(u32::MAX),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SwitchedCall {
    pub(crate) calling: Option<SwitchedSide>,
    pub(crate) called: Option<SwitchedSide>,
    pub(crate) since: Timestamp,
}

impl SwitchedCall {
    pub(crate) fn named(
        &self,
        port_name: impl Fn(port::Num) -> Option<port::Name>,
    ) -> Option<rose::wire::SwitchedCall> {
        let named = |side: SwitchedSide| side.named(&port_name);
        let (calling, called) = (self.calling.and_then(named), self.called.and_then(named));
        let known = calling.is_some() || called.is_some();
        known.then_some(rose::wire::SwitchedCall { calling, called, since: self.since })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SwitchedSide {
    pub(crate) via: Via<port::Num>,
    pub(crate) lci: Lci,
    pub(crate) station: rose::wire::Party,
}

impl SwitchedSide {
    fn named(
        self,
        port_name: impl Fn(port::Num) -> Option<port::Name>,
    ) -> Option<rose::wire::SwitchedSide> {
        Some(rose::wire::SwitchedSide {
            neighbor: self.via.id,
            port: port_name(self.via.port)?,
            lci: self.lci,
            station: self.station,
        })
    }
}

/// The node does no ROSE, or its thread is gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct NoRose;

impl Handle {
    /// Place the call `dial` asks for.  The session hears
    /// `Connected`, or `Closed` with why not.
    pub(crate) fn connect(&self, from: Station, dial: Dial) -> Result<session::Session, NoRose> {
        let (attachment, session) = session::attach();
        self.commands
            .send(Command::Connect { from, dial: Box::new(dial), session: attachment })
            .map_err(|_| NoRose)?;
        Ok(session)
    }

    pub(crate) fn quiesce(&self) -> crossbeam_channel::Receiver<()> {
        let (down, heard) = crossbeam_channel::bounded(1);
        let _ = self.commands.send(Command::Quiesce(down));
        heard
    }

    /// Clear every call and stop.
    pub(crate) fn shutdown(&self) {
        let _ = self.commands.send(Command::Shutdown);
    }

    pub(crate) fn route(&self, routes: Routes<Via<port::Num>>) {
        let _ = self.commands.send(Command::Routes(routes));
    }

    pub(crate) fn ports_started(&self) {
        let _ = self.commands.send(Command::PortsStarted);
    }

    pub(crate) fn far_ends_are(&self, far_ends: far_end::Table) {
        let _ = self.commands.send(Command::FarEnds(far_ends));
    }

    pub(crate) async fn neighbors(&self) -> Result<NeighborStates, NoRose> {
        let report = |reply| Command::Report(Report::Neighbors(reply));
        served::ask(&self.commands, report).await.ok_or(NoRose)
    }

    pub(crate) async fn switched(&self) -> Result<Vec<SwitchedCall>, NoRose> {
        let report = |reply| Command::Report(Report::Switched(reply));
        served::ask(&self.commands, report).await.ok_or(NoRose)
    }

    pub(crate) async fn links(&self) -> Result<Vec<NeighborLink>, NoRose> {
        let report = |reply| Command::Report(Report::Links(reply));
        served::ask(&self.commands, report).await.ok_or(NoRose)
    }
}

/// What the ROSE thread is given at start.
pub(crate) struct Setup {
    pub(crate) switch: switch::Handle,
    /// This node's X.121 address.
    pub(crate) address: Address,
    /// This node's callsign, which a clear says the call failed at.
    pub(crate) node: station::Id,
    pub(crate) routes: Routes<Via<port::Num>>,
    pub(crate) far_ends: far_end::Table,
    pub(crate) params: state::Params,
    /// How long a neighbor that cannot be reached is passed over.
    pub(crate) out_of_order: Duration,
    /// A random byte, the low half of each call id this node gives
    /// a call it places.
    pub(crate) random: fn() -> u8,
    pub(crate) clock: fn() -> Timestamp,
    /// The addresses this switch takes as its own besides `address`.
    pub(crate) coverage: Vec<Address>,
    /// The port calls for this switch no listener takes are put through
    /// to its users on, if any.
    pub(crate) user_port: Option<port::Num>,
    pub(crate) user_link_resets: bool,
    /// Where links send ROSE.
    pub(crate) tap: crossbeam_channel::Receiver<FromLink>,
}

/// A byte from the operating system's generator, which failing is
/// not a state this node can go on from.
pub(crate) fn random_byte() -> u8 {
    let mut byte = [0u8; 1];
    getrandom::fill(&mut byte).expect("the operating system provides random bytes");
    byte[0]
}

/// Start the ROSE thread.
pub(crate) fn start(setup: Setup) -> std::io::Result<(Handle, std::thread::JoinHandle<()>)> {
    served::spawn("rose", build(setup, Instant::now()), Rose::run)
}

/// The ROSE thread's state, built at `now` and not started, and the
/// way to it.
pub(crate) fn build(setup: Setup, now: Instant) -> (Handle, Rose) {
    let (commands, commands_rx) = crossbeam_channel::unbounded();
    (Handle { commands }, Rose::new(setup, commands_rx, now))
}

// ---------------------------------------------------------------------------
// The thread
// ---------------------------------------------------------------------------

/// A call and the user it serves.
struct Served {
    call: Call,
    user: User,
    placed: Option<Placed>,
}

enum User {
    /// The session the call is for, and what it has not taken yet.
    Session(Box<served::Served>),
    Half(Half),
    Nobody(Option<Switched>),
}

#[derive(Clone, Copy)]
struct Half {
    other: CallKey,
    switched: Switched,
}

struct Placed {
    facilities: Facilities,
    request: CallRequest,
    /// The neighbors left to try, in order, should the one asked
    /// refuse the call before accepting it.
    alternatives: VecDeque<Via<port::Num>>,
}

impl Placed {
    /// Whether a CALL REQUEST from `src` saying `facilities` is the
    /// call this one was placed for: the same calling address,
    /// callsigns and random number (Linux `rose_same_call`).
    fn same_call(&self, src: Address, facilities: &Facilities) -> bool {
        self.facilities.rand == facilities.rand
            && self.request.calling() == src
            && self.facilities.calling.call == facilities.calling.call
            && self.facilities.called.call == facilities.called.call
    }
}

impl Served {
    fn for_nobody(call: Call) -> Self {
        Self { call, user: User::Nobody(None), placed: None }
    }

    fn session(&self) -> Option<&served::Served> {
        match &self.user {
            User::Session(session) => Some(session),
            User::Half(_) | User::Nobody(_) => None,
        }
    }

    fn session_mut(&mut self) -> Option<&mut served::Served> {
        match &mut self.user {
            User::Session(session) => Some(session),
            User::Half(_) | User::Nobody(_) => None,
        }
    }

    fn take_session(&mut self) -> Option<served::Served> {
        match std::mem::replace(&mut self.user, User::Nobody(None)) {
            User::Session(session) => Some(*session),
            other @ (User::Half(_) | User::Nobody(_)) => {
                self.user = other;
                None
            }
        }
    }

    fn half(&self) -> Option<Half> {
        match self.user {
            User::Half(half) => Some(half),
            User::Session(_) | User::Nobody(_) => None,
        }
    }

    fn partner_moved(&mut self, to: CallKey) {
        if let User::Half(half) = &mut self.user {
            half.other = to;
        }
    }

    fn leave_partner(&mut self) -> Option<CallKey> {
        let Half { other, switched } = self.half()?;
        self.user = User::Nobody(Some(switched));
        Some(other)
    }

    fn room_for_partner(&self) -> Option<bool> {
        match self.call.queued() {
            0 => Some(true),
            queued if queued >= usize::from(self.call.params().window.get()) => Some(false),
            _ => None,
        }
    }

    fn has_taken_an_interrupt(&self) -> bool {
        self.call.interrupt_unconfirmed()
            && match &self.user {
                User::Session(session) => !session.interrupt_waits(),
                User::Half(_) | User::Nobody(Some(_)) => false,
                User::Nobody(None) => true,
            }
    }

    fn uses_its_link(&self) -> bool {
        match self.user {
            User::Session(_) | User::Half(_) => true,
            User::Nobody(switched) => switched.is_some(),
        }
    }

    fn switched(&self) -> Option<Switched> {
        match self.user {
            User::Session(_) => None,
            User::Half(half) => Some(half.switched),
            User::Nobody(switched) => switched,
        }
    }

    fn switches(&self, src: Address, facilities: &Facilities) -> bool {
        self.half().is_some()
            && self.placed.as_ref().is_some_and(|placed| placed.same_call(src, facilities))
    }

    fn shut_down(&mut self) -> Vec<Packet> {
        if let Some(session) = self.session_mut() {
            session.finish(session::Closed::DaemonShutdown);
        }
        let Clear { cause, diagnostic } = GOODBYE;
        self.call.clear(cause, diagnostic).transmit
    }

    fn asking(&self) -> bool {
        self.call.state() == state::State::AwaitingCallAccepted
    }
}

/// A call to place: whom it is for, and who places it from this node,
/// with the digipeaters on each side.
struct Placing {
    called: Station,
    called_digis: Vec<station::Id>,
    calling: Station,
    calling_digis: Vec<station::Id>,
    options: Settings<Setting>,
    user_data: UserData,
}

pub(crate) type CallKey = (Via<port::Num>, Lci);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Switched {
    call: u64,
    side: Side,
    station: rose::wire::Party,
    since: Timestamp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Calling,
    Called,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Timer {
    /// The call's own timer: T1, T2, T3 or the hold-back.
    Call(CallKey),
    Idle(CallKey),
    Goodbye(CallKey),
    /// A neighbor's restart.
    T0(Via<port::Num>),
}

impl Serving<CallKey> for Rose {
    fn served_mut(&mut self, key: CallKey) -> Option<&mut served::Served> {
        self.calls.get_mut(&key).and_then(Served::session_mut)
    }

    fn served_all(&self) -> impl Iterator<Item = (CallKey, &served::Served)> {
        self.calls.iter().filter_map(|(key, s)| s.session().map(|session| (*key, session)))
    }

    fn served_remove(&mut self, key: CallKey) -> Option<served::Served> {
        self.calls.get_mut(&key).and_then(Served::take_session)
    }

    fn room(&mut self, key: CallKey, has_room: bool) {
        self.drive(key, |c| c.room(has_room));
    }

    /// The session behind a call has gone: what it wrote is still
    /// delivered and acknowledged before the far end is told, as for
    /// a goodbye, and what was waiting for it is dropped.
    fn session_gone(&mut self, key: CallKey) {
        let Some(session) = self.served_mut(key) else {
            return;
        };
        if session.waiting() {
            debug!(lci = %key.1, "ROSE: session let go; clearing once what it wrote is acknowledged");
        }
        session.let_go();
        let Clear { cause, diagnostic } = GOODBYE;
        self.drive(key, |c| c.goodbye(cause, diagnostic));
    }

    fn abort(&mut self, key: CallKey, clear: Option<Clear>) {
        let Clear { cause, diagnostic } = clear.unwrap_or(GOODBYE);
        self.drive(key, |c| c.clear(cause, diagnostic));
    }
}

pub(crate) struct Rose {
    switch: switch::Handle,
    addresses: Addresses,
    node: station::Id,
    routes: Routes<Via<port::Num>>,
    far_ends: far_end::Table,
    params: state::Params,
    out_of_order_for: Duration,
    /// The neighbors marked out of order, and until when: a link to
    /// one could not be placed or came to nothing, or it answered a
    /// call out of order.  Routing passes over them until then or
    /// until the link comes up.
    out_of_order: BTreeMap<Via<port::Num>, Instant>,
    tap: crossbeam_channel::Receiver<FromLink>,
    user_port: Option<port::Num>,
    user_link_resets: bool,
    /// Users' links spliced to their calls, until both sides end.
    splices: Vec<Splice>,
    holding: served::Holding<CallKey, session::Session, urf::rose::wire::Setting>,
    commands: crossbeam_channel::Receiver<Command>,
    links: Links<Neighbor>,
    calls: BTreeMap<CallKey, Served>,
    too_long_for_link: BTreeSet<CallKey>,
    clears_confirmed: BTreeMap<CallKey, u8>,
    /// How many calls this node has placed, modulo 256: the high half
    /// of the next call id.
    placed: u8,
    random: fn() -> u8,
    clock: fn() -> Timestamp,
    switched_so_far: u64,
    quiescing: served::Quiescing,
    timers: Timers<Timer>,
    /// The time of the step in progress, which every deadline is
    /// reckoned from.
    now: Instant,
}

impl Rose {
    fn new(setup: Setup, commands: crossbeam_channel::Receiver<Command>, now: Instant) -> Self {
        let here = Failed { call: setup.node, address: setup.address };
        let mut links = Links::new(Owner::Rose, setup.node);
        for via in routed(&setup.routes) {
            links.keep(via);
        }
        Self {
            switch: setup.switch,
            addresses: Addresses::new(setup.address, setup.coverage),
            node: setup.node,
            routes: setup.routes,
            far_ends: setup.far_ends,
            params: state::Params { cleared_at: Some(here), ..setup.params },
            out_of_order_for: setup.out_of_order,
            out_of_order: BTreeMap::new(),
            tap: setup.tap,
            user_port: setup.user_port,
            user_link_resets: setup.user_link_resets,
            splices: Vec::new(),
            holding: served::Holding::default(),
            commands,
            links,
            calls: BTreeMap::new(),
            too_long_for_link: BTreeSet::new(),
            clears_confirmed: BTreeMap::new(),
            placed: 0,
            random: setup.random,
            clock: setup.clock,
            switched_so_far: 0,
            quiescing: served::Quiescing::default(),
            timers: Timers::default(),
            now,
        }
    }

    fn run(mut self) {
        info!(address = %self.addresses.node().hyphenated(), "rose started");
        self.begin();
        served::run(&mut self);
        info!("rose stopped");
    }

    pub(crate) fn begin(&mut self) {
        for via in routed(&self.routes) {
            self.keep_up(via);
        }
        self.tend();
    }

    /// What the thread polls rather than waits on: the links' readers
    /// and what waits to go down them, then what is held for the
    /// sessions and what the splices pass.
    fn tend(&mut self) {
        self.poll_links();
        self.flush_all();
        self.give_up_overfull_links();
        self.let_go_of_unused();
        self.give_up_what_links_cannot_carry();
        self.poll_aborts();
        self.deliver_pending();
        self.tell_neighbors_of_room();
        self.confirm_interrupts();
        self.pump_splices();
        self.poll_answers();
        self.quiesce();
        self.cut_streams(None);
    }

    fn next_cut(&self) -> Option<Instant> {
        let may_cut = |key: &CallKey| self.links.may_cut(key.0, None, &self.switch, self.now);
        let open = self.calls.iter().filter(|(key, _)| may_cut(key));
        open.filter_map(|(_, served)| served.call.next_cut()).min()
    }

    fn fit_streams(&mut self) {
        let is_fitted = |key: CallKey, call: &Call| {
            call.cut_size().is_none() || call.stream_carried() == self.paclen_of_a_stream(key)
        };
        let calls = self.calls.iter();
        let moved: Vec<CallKey> = calls
            .filter(|(key, served)| !is_fitted(**key, &served.call))
            .map(|(key, _)| *key)
            .collect();
        for key in moved {
            self.fit_to_link(key);
        }
    }

    fn cut_streams(&mut self, cleared: Option<port::Num>) {
        self.fit_streams();
        let now = self.now;
        let due: Vec<CallKey> = self
            .calls
            .iter()
            .filter(|(_, served)| served.call.next_cut().is_some_and(|at| at <= now))
            .map(|(key, _)| *key)
            .filter(|key| self.links.may_cut(key.0, cleared, &self.switch, now))
            .collect();
        for key in due {
            self.fit_to_link(key);
            self.drive(key, |c| c.cut(now));
        }
    }

    fn hold_limit(&self, (via, _): CallKey) -> Duration {
        self.switch.t2_on(via.port).unwrap_or(self.params.hold_back)
    }

    fn quiesce(&mut self) {
        if !self.quiescing.is_asked() {
            return;
        }
        let done: Vec<CallKey> = self
            .calls
            .iter()
            .filter(|(_, served)| !served.session().is_some_and(served::Served::has_asked))
            .map(|(key, _)| *key)
            .collect();
        let Clear { cause, diagnostic } = GOODBYE;
        for key in done {
            self.drive(key, |c| c.goodbye(cause, diagnostic));
        }
        if self.is_quiet() {
            self.quiescing.finished();
        }
    }

    fn is_quiet(&self) -> bool {
        self.calls.is_empty() && !self.links.have_more_to_send()
    }

    fn poll_answers(&mut self) {
        while let Some(answer) = self.holding.next() {
            match answer {
                served::Answer::Accept(key, session, reply, settings) => {
                    reply.send(self.accept_held(key, session, &settings));
                }
                served::Answer::Refuse(key, _, clear) => {
                    let Clear { cause, diagnostic } = clear.unwrap_or(UNWANTED);
                    self.drive(key, |c| c.clear(cause, diagnostic));
                }
            }
        }
    }

    fn accept_held(
        &mut self,
        key: CallKey,
        session: session::Session,
        settings: &[Setting],
    ) -> Option<session::Session> {
        let deferred = self.calls.get(&key).is_some_and(|s| {
            s.call.state() == protocol::rose::state::State::DeferredCallAcceptance
        });
        if !deferred {
            return None;
        }
        let hold_limit = self.hold_limit(key);
        self.drive(key, |c| {
            c.run_as(tuned(c.params(), settings));
            if wire::Kind::of(settings) == wire::Kind::Stream {
                c.send_as_stream(hold_limit);
            }
            c.accept()
        });
        self.deliver_connected(key);
        Some(session)
    }
}

impl served::Thread for Rose {
    type Tap = FromLink;
    type Command = Command;
    type Key = CallKey;

    /// What is waited on: the tap, the commands, and every served
    /// call's requests while its queue has room and its link is not
    /// pressed.
    fn pick(&self, timeout: Duration) -> Picked<FromLink, Command, Self::Key> {
        let requests = self.requests(|key| {
            self.calls.get(&key).is_some_and(|s| s.call.queued() < CALL_QUEUE)
                && !self.pressed(key.0)
        });
        served::pick(&self.tap, &self.commands, &self.aborts(), &requests, timeout)
    }

    /// The next time the thread has something to do unwoken: a timer,
    /// or a stream to cut.
    fn deadline(&self) -> Option<Instant> {
        [self.timers.next(), self.links.next_relink(), self.next_cut()].into_iter().flatten().min()
    }

    /// What one wake does at `now`: what woke the thread, the timers
    /// due, and what it polls.  False once the thread has stopped.
    fn step(&mut self, picked: Picked<FromLink, Command, Self::Key>, now: Instant) -> bool {
        self.now = now;
        match picked {
            Picked::Tap(FromLink::Frame(tapped)) => self.on_tapped(tapped),
            Picked::Tap(FromLink::Up(key, _)) => self.neighbor_reached(key.far_end()),
            Picked::Tap(FromLink::StartedOver(started_over)) => {
                self.link_started_over(started_over);
            }
            Picked::TapGone => {
                info!("the switch is gone; rose stopping");
                return false;
            }
            Picked::Command(Command::Shutdown) | Picked::CommandsGone => {
                self.shutdown();
                return false;
            }
            Picked::Command(command) => self.on_command(command),
            Picked::Session(key, Ok(request)) => self.on_request(key, request),
            Picked::Session(key, Err(session::Gone)) => self.session_gone(key),
            Picked::Aborted(key, clear) => self.aborted(key, clear),
            Picked::Tap(FromLink::ChannelClear(port)) => self.cut_streams(Some(port)),
            Picked::Tap(FromLink::User(user)) => self.on_user(*user),
            Picked::Tap(FromLink::Broadcast { .. } | FromLink::Call(_) | FromLink::Passing(_))
            | Picked::Nothing => {}
        }
        self.fire_timers();
        self.tend();
        true
    }
}

impl Rose {
    fn on_request(&mut self, key: CallKey, request: Request) {
        match request {
            Request::Data { data, .. } => {
                let now = self.now;
                self.on_written(key, |c| c.write(now, data));
            }
            Request::Qualified(data) => self.on_written(key, |c| c.send(data, true)),
            Request::Flush => self.drive(key, Call::flush),
            Request::Rose(tuning) => self.tune(key, tuning),
            Request::Interrupt(interrupting) => self.interrupt(key, interrupting),
            Request::Reset(resetting) => self.reset(key, resetting),
            Request::Disconnect(clear) => {
                let Clear { cause, diagnostic } = clear.unwrap_or(GOODBYE);
                self.drive(key, |c| c.goodbye(cause, diagnostic));
            }
            Request::Ax25(_) | Request::Netrom(_) => {
                debug!(via = %key.0.id, lci = %key.1, ?request, "not ROSE's; dropped");
            }
        }
    }

    fn on_written(&mut self, key: CallKey, write: impl FnOnce(&mut Call) -> state::Effects) {
        self.served_mut(key).into_iter().for_each(served::Served::took);
        self.fit_to_link(key);
        self.drive(key, write);
    }

    fn on_command(&mut self, command: Command) {
        match command {
            Command::Connect { from, dial, session } => self.connect(from, *dial, session),
            Command::Routes(routes) => self.routes_are(routes),
            Command::FarEnds(far_ends) => self.far_ends = far_ends,
            Command::Report(report) => self.on_report(report),
            Command::PortsStarted => self.place_every_kept(),
            Command::Quiesce(down) => self.quiescing.ask(down),
            Command::Shutdown => unreachable!("handled by the loop"),
        }
    }

    fn on_report(&self, report: Report) {
        match report {
            Report::Neighbors(reply) => drop(reply.send(self.neighbor_states())),
            Report::Switched(reply) => drop(reply.send(self.switched_calls())),
            Report::Links(reply) => drop(reply.send(self.links.listed())),
        }
    }

    fn tune(&mut self, key: CallKey, tuning: session::Tuning<Setting>) {
        if let (Some(served), session::Ask::Set(setting)) = (self.calls.get(&key), &tuning.ask) {
            let params = tuned(served.call.params(), std::slice::from_ref(setting));
            let link_carries = self.paclen_link_carries(key);
            self.drive(key, |c| c.retune(state::Params { link_carries, ..params }));
        }
        let name = tuning.ask.name();
        tuning.answer(self.calls.get(&key).and_then(|s| value(&s.call.params(), name)));
    }

    fn interrupt(&mut self, key: CallKey, interrupting: session::Interrupting) {
        let sent = match self.calls.get_mut(&key) {
            Some(served) => served.call.interrupt(interrupting.data.clone()),
            None => Err(state::InterruptRefused::NotReady),
        };
        let answer = match sent {
            Ok(effects) => {
                self.apply(key, effects);
                Ok(())
            }
            Err(state::InterruptRefused::NoInterrupts) => Err(InterruptRefused::NoInterrupts),
            Err(state::InterruptRefused::NotReady) => Err(InterruptRefused::NotReady),
        };
        interrupting.answer(answer);
    }

    fn reset(&mut self, key: CallKey, resetting: session::Resetting) {
        let session::Resetting { cause, diagnostic, .. } = resetting;
        let ready = self.calls.get(&key).is_some_and(|served| served.call.may_be_reset());
        self.served_mut(key).into_iter().for_each(served::Served::drop_partial);
        self.drive(key, |c| c.reset_with_partner(cause, diagnostic));
        resetting.answer(if ready { Ok(()) } else { Err(ResetRefused::NotReady) });
    }

    // --- inputs ---

    fn on_tapped(&mut self, tapped: Tapped) {
        if tapped.key.local == self.node {
            self.on_neighbors_frame(tapped);
        } else {
            debug!(from = %tapped.key.remote, port = %tapped.key.port, local = %tapped.key.local,
                "ROSE frame on a link that is not at the node's address; dropped");
        }
    }

    fn neighbor_reached(&mut self, via: Via<port::Num>) {
        self.poll_links();
        self.out_of_order.remove(&via);
        debug!(neighbor = %via.id, port = %via.port, "ROSE: a link to the neighbor is up");
    }

    fn link_started_over(&mut self, started_over: StartedOver) {
        let StartedOver { key, ended, session } = started_over;
        let via = key.far_end();
        if key.local != self.node {
            debug!(neighbor = %via.id, port = %via.port, local = %key.local,
                "a link that is not at the node's address started over; given up");
            return;
        }
        info!(neighbor = %via.id, port = %via.port, "ROSE: link to neighbor started over");
        self.links.leave(via);
        drop(ended);
        self.links.adopt(key, session);
        self.out_of_order.remove(&via);
        self.timers.cancel(Timer::T0(via));
        self.calls_lost(via);
        self.restart(via);
    }

    /// A ROSE packet off a link: for channel zero, for a call, or for
    /// none.
    fn on_neighbors_frame(&mut self, mut tapped: Tapped) {
        let via = self.neighbor_of(&mut tapped);
        let parsed = Packet::parse(&tapped.data);
        if channel_named(&parsed).is_some_and(|lci| self.discarded_before_restart(via, lci)) {
            return;
        }
        if let Some(code) = self.diagnostic_for(via, &parsed) {
            self.send_diagnostic(via, code, &tapped.data);
            return;
        }
        match parsed {
            Ok(packet) => self.on_packet(via, packet),
            Err(refused) => self.on_refused(via, &refused),
        }
    }

    fn diagnostic_for(&self, via: Via<port::Num>, parsed: &Result<Packet, Refused>) -> Option<u8> {
        if let Err(Refused { error: Error::BadGfi(_) | Error::Modulo128, .. }) = parsed {
            return Some(INVALID_GENERAL_FORMAT_IDENTIFIER);
        }
        match channel_named(parsed) {
            None => Some(PACKET_TOO_SHORT),
            Some(Lci::ZERO) => diagnostic_on_channel_zero(parsed),
            Some(lci) => self.is_unassigned((via, lci)).then_some(UNASSIGNED_LOGICAL_CHANNEL),
        }
    }

    fn is_unassigned(&self, key: CallKey) -> bool {
        let (via, lci) = key;
        self.is_restarted(via)
            && lci.value() > self.max_calls_with(via).get()
            && !self.calls.contains_key(&key)
    }

    fn send_diagnostic(&mut self, via: Via<port::Num>, code: u8, octets: &Bytes) {
        if self.switch.mac(via.port).is_some_and(|mac| mac.no_diagnostics(via.id)) {
            debug!(from = %via.id, code, "ROSE: a packet that the neighbor's nodiagnostics leaves unanswered");
            return;
        }
        debug!(from = %via.id, code, "ROSE: a packet answered with a DIAGNOSTIC packet");
        let explanation = octets.slice(..octets.len().min(EXPLANATION));
        let body = PacketBody::Diagnostic { code, explanation };
        self.send_on(via, &Packet { lci: Lci::ZERO, body });
    }

    fn on_packet(&mut self, via: Via<port::Num>, packet: Packet) {
        debug!(from = %via.id, lci = %packet.lci, body = ?packet.body, "ROSE packet");
        if packet.lci == Lci::ZERO {
            self.on_channel_zero(via, &packet);
            return;
        }
        let key = (via, packet.lci);
        log_where_it_failed(key, &packet.body);
        if self.repeats_a_clear(key, &packet.body) {
            debug!(neighbor = %key.0.id, lci = %key.1,
                "ROSE: the neighbor answers each clear confirmation with a clear; dropped");
            return;
        }
        self.for_call(key, packet);
    }

    fn discarded_before_restart(&mut self, via: Via<port::Num>, lci: Lci) -> bool {
        if lci == Lci::ZERO || self.is_restarted(via) {
            return false;
        }
        debug!(from = %via.id, %lci, "ROSE: a packet for a call before the link is restarted; dropped");
        self.restart(via);
        true
    }

    fn is_restarted(&self, via: Via<port::Num>) -> bool {
        self.links.own(via).is_some_and(Neighbor::is_restarted)
    }

    fn on_refused(&mut self, via: Via<port::Num>, refused: &Refused) {
        debug!(from = %via.id, error = %refused, "ROSE packet that does not parse");
        if let Some(lci) = refused.lci()
            && let Some(unreadable) = unreadable(&refused.error)
        {
            let key = (via, lci);
            self.clears_confirmed.remove(&key);
            self.drive_channel(key, |c| c.on_unreadable(unreadable));
        }
    }

    /// The neighbor a packet came from, whose link is adopted the
    /// first time it is heard from.
    fn neighbor_of(&mut self, tapped: &mut Tapped) -> Via<port::Num> {
        let via = tapped.key.far_end();
        if let Some(session) = tapped.session.take() {
            self.links.adopt(tapped.key, session);
            self.out_of_order.remove(&via);
            debug!(neighbor = %via.id, port = %via.port, "ROSE: a neighbor's link");
        }
        self.links.heard(via);
        via
    }

    /// Channel zero is the neighbor's own: restarts and diagnostics.
    /// A restart of a live interface has cleared every call on it.
    fn on_channel_zero(&mut self, via: Via<port::Num>, packet: &Packet) {
        log_a_diagnostic(via, &packet.body);
        let when_crossed = self.role_when_restarts_cross(via);
        let Some(neighbor) = self.links.own_mut(via) else {
            debug!(neighbor = %via.id, "ROSE: channel zero from a neighbor with no link");
            return;
        };
        let effects = neighbor.on_channel_zero(packet, when_crossed);
        self.apply_channel_zero(via, effects);
    }

    fn role_when_restarts_cross(&self, via: Via<port::Num>) -> neighbor::Role {
        let neighbor_is_dce =
            self.switch.mac(via.port).is_some_and(|mac| mac.dce_when_restarts_cross(via.id));
        if neighbor_is_dce || self.node < via.id {
            neighbor::Role::Dte
        } else {
            neighbor::Role::Dce
        }
    }

    fn role_with(&self, via: Via<port::Num>) -> neighbor::Role {
        self.links.own(via).map(Neighbor::role).unwrap_or_default()
    }

    /// What the neighbor's restart machine made of channel zero, and
    /// the end of every call on the neighbor when the restart cleared
    /// them.
    fn apply_channel_zero(
        &mut self,
        via: Via<port::Num>,
        effects: protocol::rose::neighbor::Effects,
    ) {
        let cleared = effects.calls_cleared;
        self.apply_link(via, effects);
        if cleared {
            info!(neighbor = %via.id, port = %via.port, "ROSE: neighbor restarted; its calls are cleared");
            self.calls_lost(via);
        }
    }

    /// When the neighbor a call was sent to, `key`, refuses it for a
    /// network-level cause before accepting it, the refusal is
    /// confirmed there when the call is asked again of the next
    /// alternative that can take it (`ask_next`).
    fn cause_to_pass_on(&mut self, key: CallKey, cause: Cause) -> Option<Cause> {
        if !tries_next(cause) || !self.asking(key) {
            return Some(cause);
        }
        if !self.ask_next(key, "refused") {
            return Some(Cause::OutOfOrder);
        }
        self.send_on(key.0, &Packet { lci: key.1, body: PacketBody::ClearConfirmation });
        None
    }

    fn asking(&self, key: CallKey) -> bool {
        self.calls.get(&key).is_some_and(Served::asking)
    }

    fn ask_next(&mut self, key: CallKey, why: &str) -> bool {
        let Some(next) = self.redirect_to_next(key) else {
            return false;
        };
        info!(neighbor = %key.0.id, lci = %key.1, next = %next.0.id, next_lci = %next.1, why,
            "ROSE: trying the next alternative for a call");
        true
    }

    /// A packet on a channel a call of ours is on drives that call.
    fn for_call(&mut self, key: CallKey, packet: Packet) {
        let action = annex_c::action(self.state_on(key), (&packet.body).into());
        match (action, packet.body) {
            (Action::NewCall, PacketBody::CallRequest { dest, src, facilities }) => {
                self.free_channel(key);
                self.on_call_request(key, dest, src, facilities);
            }
            (Action::CallCollision, PacketBody::CallRequest { dest, src, facilities }) => {
                self.on_call_collision(key, dest, src, facilities);
            }
            (_, body) => self.on_call_packet(key, Packet { lci: key.1, body }),
        }
    }

    fn on_call_collision(&mut self, key: CallKey, dest: Address, src: Address, raw: Bytes) {
        let (via, lci) = key;
        if self.role_with(via) == neighbor::Role::Dte {
            info!(neighbor = %via.id, %lci, "ROSE: a call on the channel of one placed here; dropped");
            return;
        }
        if let Some(placed) = self.calls.get_mut(&key).and_then(|served| served.placed.as_mut()) {
            placed.alternatives.push_front(via);
        }
        if !self.ask_next(key, "the neighbor called on its channel") {
            self.clear_partner(key, NO_CHANNEL);
            self.end_call(key, closed_for(NO_CHANNEL.cause));
        }
        self.on_call_request(key, dest, src, raw);
    }

    fn repeats_a_clear(&mut self, key: CallKey, body: &PacketBody) -> bool {
        if !matches!(body, PacketBody::ClearRequest { .. }) {
            self.clears_confirmed.remove(&key);
            return false;
        }
        if self.state_on(key) != state::State::Ready {
            return false;
        }
        let confirmed = self.clears_confirmed.entry(key).or_default();
        if *confirmed == CLEARS_CONFIRMED_IN_A_ROW {
            return true;
        }
        *confirmed += 1;
        false
    }

    /// A packet for a call of ours: a network-level refusal of a call
    /// this node placed sends it to the next alternative that can take
    /// it, and the rest drives the call.
    fn on_call_packet(&mut self, key: CallKey, mut packet: Packet) {
        let now = self.now;
        if let Some(served) = self.served_mut(key) {
            served.heard(now);
        }
        if self.goes_to_the_call(key, &mut packet.body) {
            self.fit_what_waits_to_link(key);
            self.drive_channel(key, |c| c.on_packet(&packet));
        }
    }

    fn goes_to_the_call(&mut self, key: CallKey, body: &mut PacketBody) -> bool {
        match body {
            PacketBody::ClearRequest { cause, .. } => match self.cause_to_pass_on(key, *cause) {
                Some(passed_on) => *cause = passed_on,
                None => return false,
            },
            PacketBody::ResetRequest { .. } if self.state_on(key) == state::State::DataTransfer => {
                self.discard_unsent_by_half(key);
            }
            _ => {}
        }
        true
    }

    fn discard_unsent_by_half(&mut self, key: CallKey) {
        if let Some(served) = self.calls.get_mut(&key).filter(|served| served.switched().is_some())
        {
            served.call.discard_unsent();
        }
    }

    fn state_on(&self, key: CallKey) -> state::State {
        self.calls.get(&key).map_or(state::State::Ready, |served| served.call.state())
    }

    /// A call this node placed on `key`, not yet accepted, asked again
    /// of the next alternative that can take it, its session and what
    /// it wrote going with it: the channel, if one could.
    fn redirect_to_next(&mut self, key: CallKey) -> Option<CallKey> {
        let placed = self.calls.get_mut(&key).filter(|served| served.asking())?.placed.as_mut()?;
        let request = placed.request.clone();
        let mut alternatives = std::mem::take(&mut placed.alternatives);
        let next = self.next_leg(&mut alternatives).ok()?;
        let mut served = self.calls.remove(&key)?;
        served.placed = served.placed.map(|placed| Placed { alternatives, ..placed });
        self.timers.cancel(Timer::Call(key));
        self.timers.cancel(Timer::Idle(key));
        if let Some(at) = self.timers.deadline(Timer::Goodbye(key)) {
            self.timers.cancel(Timer::Goodbye(key));
            self.timers.set(Timer::Goodbye(next), at);
        }
        let params = self.params_through(next.0, &request.called(), served.call.params());
        served.call.run_as(params);
        let effects = served.call.redirect(next.1, request);
        if let Some(Half { other, .. }) = served.half() {
            self.calls.entry(other).and_modify(|caller| caller.partner_moved(next));
        }
        self.calls.insert(next, served);
        self.report_requested(next);
        self.apply(next, effects);
        Some(next)
    }

    /// Refuse the call on `key`, and hold the channel until the
    /// neighbor confirms.
    fn refuse(&mut self, key: CallKey, clear: Clear) {
        let Clear { cause, diagnostic } = clear;
        let (call, effects) = Call::refused(key.1, cause, diagnostic, self.params_on(key.0));
        self.calls.insert(key, Served::for_nobody(call));
        self.apply(key, effects);
    }

    /// A CALL REQUEST on a free channel: for us, offered to the
    /// listeners; for anyone else, switched through.
    fn on_call_request(&mut self, key: CallKey, dest: Address, src: Address, raw: Bytes) {
        let (via, lci) = key;
        if self.quiescing.is_asked() {
            info!(neighbor = %via.id, %lci, "ROSE: a call while this switch stops; refused");
            self.refuse(key, OUT_OF_ORDER);
            return;
        }
        let (facilities, user_data) = match Facilities::parse(&raw) {
            Ok((facilities, user_data)) => (facilities, user_data),
            Err(e) => {
                warn!(neighbor = %via.id, %lci, error = %e, "ROSE: CALL REQUEST with facilities that do not parse");
                self.refuse(key, clear_for_facilities(&e));
                return;
            }
        };
        if !self.takes_calls_for(facilities.called.address) {
            self.switch_call(key, dest, src, facilities, raw);
            return;
        }
        let Some(user_data) = UserData::new(Bytes::copy_from_slice(user_data)) else {
            warn!(neighbor = %via.id, %lci, "ROSE: CALL REQUEST with more call user data than sixteen octets");
            let diagnostic = state::PACKET_TOO_LONG;
            self.refuse(key, Clear { cause: Cause::LocalProcedure, diagnostic });
            return;
        };
        let (attachment, session) = session::attach();
        let held = self.holding.hold(key, session);
        let offered = self.switch.listeners().offer(Incoming::Rose {
            called: facilities.called.address,
            ax25: facilities.called.call,
            calling: facilities.calling.address,
            user: facilities.calling.call,
            via: facilities.calling.digis.iter().rev().copied().collect(),
            called_via: facilities.called.digis.clone(),
            through: self.links.key(via),
            lci,
            random_number: facilities.rand,
            held,
            user_data,
        });
        match offered {
            Ok(()) => {
                info!(neighbor = %via.id, %lci, calling = %facilities.calling.address.hyphenated(),
                    user = facilities.calling.call.map(display), called_call = facilities.called.call.map(display),
                    "ROSE: call held");
                self.take_call(key, &facilities.calling.address, attachment);
            }
            Err(why) => self.not_taken(key, &facilities, why),
        }
    }

    fn not_taken(&mut self, key: CallKey, facilities: &Facilities, why: NotTaken) {
        self.holding.release(key);
        match why {
            NotTaken::Refused => self.nobody_listens(key, facilities),
            NotTaken::Dropped => {
                let call = Call::incoming(key.1, self.params_on(key.0));
                self.calls.insert(key, Served::for_nobody(call));
            }
        }
    }

    /// A call for this switch that no listener took: put through to the
    /// station it calls on the user port, or, with none, refused.
    fn nobody_listens(&mut self, key: CallKey, facilities: &Facilities) {
        if let Some(port) = self.user_port {
            self.put_through_to_user(key, port, facilities);
        } else {
            info!(neighbor = %key.0.id, lci = %key.1,
                called = %facilities.called.address.hyphenated(),
                called_call = facilities.called.call.map(display),
                calling = %facilities.calling.address.hyphenated(),
                user = facilities.calling.call.map(display),
                "ROSE: nobody listens; cleared");
            self.refuse(key, UNWANTED);
        }
    }

    /// Whether a call for `address` is this switch's to take: its own
    /// address, or one it covers, which it takes as its own (W2VY,
    /// "The ROSE X.25 Packet Switch", COVERAGE).
    fn takes_calls_for(&self, address: Address) -> bool {
        self.addresses.contains(address)
    }

    /// Take the call on `key` for `attachment`: held unanswered.
    fn take_call(&mut self, key: CallKey, calling: &Address, attachment: Attachment) {
        let params = self.params_through(key.0, calling, self.params);
        let call = Call::incoming(key.1, params);
        let user = User::Session(Box::new(served::Served::new(attachment)));
        self.calls.insert(key, Served { call, user, placed: None });
    }

    /// A call for this switch that no listener took, put through to the
    /// station it calls on the user port (W2VY, USERPORT; and
    /// applications: a call no application takes is taken to be for a
    /// user).  The call is held unanswered while a link is placed to
    /// the user from the calling station, as though through the
    /// calling address and this switch, the calling DNIC named when it
    /// is not this switch's (W2VY, Addressing), so the user can call
    /// back the way the call came; the two are spliced.
    fn put_through_to_user(&mut self, key: CallKey, port: port::Num, facilities: &Facilities) {
        match self.link_for_call(port, facilities) {
            Ok(link) => {
                let (attachment, call) = session::attach();
                self.splices.push(Splice::holding(
                    (RoseCall::held(self.user_link_resets), call),
                    (UserLink, link),
                    Unanswered::Call(key),
                ));
                self.take_call(key, &facilities.calling.address, attachment);
            }
            Err(clear) => self.refuse(key, clear),
        }
    }

    fn link_for_call(
        &self,
        port: port::Num,
        facilities: &Facilities,
    ) -> Result<session::Session, Clear> {
        let Facilities { called, calling, .. } = facilities;
        let (user, ax25) = called.call.zip(calling.call).ok_or(UNWANTED)?;
        let caller = Station { address: calling.address, ax25 };
        self.link_to_user(port, user, called.digis.clone(), caller)
            .map_err(|cause| Clear { cause, diagnostic: 0 })
    }

    fn link_to_user(
        &self,
        port: port::Num,
        user: station::Id,
        digis: Vec<station::Id>,
        calling: Station,
    ) -> Result<session::Session, Cause> {
        let caller = calling.ax25;
        let me = self.switch.identity_on(port).ok_or(Cause::NotObtainable)?;
        let mut repeated = access::fields(calling.address, self.addresses.node());
        repeated.reverse();
        repeated.push(me.id());
        let route = switch::Route::along(repeated, digis);
        let link = self.switch.place_for_user(port, user, caller, route).map_err(|e| {
            warn!(%port, %user, error = ?e, "ROSE: no link to be had to a user");
            Cause::NetworkCongestion
        })?;
        info!(%port, %user, %caller, "ROSE: a call put through to a user");
        Ok(link)
    }

    /// A CALL REQUEST for another node, switched to the first neighbor
    /// the routes name for it that can take it, the one it came from
    /// aside: a channel there, the request sent on,
    /// and the neighbors after it kept to try should it refuse the call
    /// (`ask_next`).  A call that loops back to this node is
    /// cleared not obtainable, as is one no route reaches; one no
    /// neighbor can take, with the cause the last gave (`next_leg`).
    fn switch_call(
        &mut self,
        key: CallKey,
        dest: Address,
        src: Address,
        facilities: Facilities,
        raw: Bytes,
    ) {
        let (via, lci) = key;
        if self.calls.values().any(|served| served.switches(src, &facilities)) {
            info!(neighbor = %via.id, %lci, called = %dest.hyphenated(), "ROSE: a call looping back; not obtainable");
            self.refuse(key, LOOPED);
            return;
        }
        let mut alternatives = self.alternatives(&dest, Some(via));
        let there = match self.next_leg(&mut alternatives) {
            Ok(there) => there,
            Err(clear) => {
                info!(neighbor = %via.id, %lci, called = %dest.hyphenated(), ?clear, "ROSE: a call for another node; refused");
                self.refuse(key, clear);
                return;
            }
        };
        info!(neighbor = %via.id, %lci, called = %dest.hyphenated(), calling = %src.hyphenated(),
            next = %there.0.id, next_lci = %there.1, "ROSE: call switched");
        let (call, since) = (self.switched_so_far, (self.clock)());
        self.switched_so_far += 1;
        let half = |other, side, address, ax25| {
            let station = rose::wire::Party { address, ax25 };
            User::Half(Half { other, switched: Switched { call, side, station, since } })
        };
        let calling = half(there, Side::Calling, src, facilities.calling.call);
        let called = half(key, Side::Called, dest, facilities.called.call);
        let params = state::Params { idle: None, ..self.params };
        let held = Call::incoming(lci, self.params_through(via, &src, params));
        self.calls.insert(key, Served { call: held, user: calling, placed: None });
        let request = CallRequest::passed_on(dest, src, raw);
        let params = self.params_through(there.0, &dest, params);
        let (asked, effects) = Call::request(there.1, request.clone(), params);
        let placed = Some(Placed { facilities, request, alternatives });
        self.calls.insert(there, Served { call: asked, user: called, placed });
        self.apply(there, effects);
    }

    /// The neighbors the routes name for `dest`, best first and each
    /// once, but `from`, the neighbor a switched call came from.
    fn alternatives(
        &self,
        dest: &Address,
        from: Option<Via<port::Num>>,
    ) -> VecDeque<Via<port::Num>> {
        let mut alternatives = VecDeque::new();
        for next in self.routes.neighbors_for(dest).copied() {
            if Some(next) != from && !alternatives.contains(&next) {
                alternatives.push_back(next);
            }
        }
        alternatives
    }

    /// The first of `alternatives` a call can go to now, taken from
    /// them with those passed over: not marked out of order, its link
    /// up or placed, and a free channel on it.  A neighbor whose link
    /// cannot be placed is marked out of order.  When none can, why
    /// the last could not: not obtainable with none to try, out of
    /// order for one marked or with no link to be had, network
    /// congestion for no free channel.
    fn next_leg(&mut self, alternatives: &mut VecDeque<Via<port::Num>>) -> Result<CallKey, Clear> {
        let mut why = NO_ROUTE;
        while let Some(next) = alternatives.pop_front() {
            if self.is_out_of_order(next) {
                why = OUT_OF_ORDER;
                continue;
            }
            if !self.open_link(next) {
                self.mark_out_of_order(next);
                why = OUT_OF_ORDER;
                continue;
            }
            if let Some(lci) = self.new_lci(next) {
                self.clears_confirmed.remove(&(next, lci));
                return Ok((next, lci));
            }
            warn!(neighbor = %next.id, "ROSE: no free channel for a call");
            why = NO_CHANNEL;
        }
        Err(why)
    }

    /// Pass over `via` for the out-of-order period.
    fn mark_out_of_order(&mut self, via: Via<port::Num>) {
        info!(neighbor = %via.id, port = %via.port, period = ?self.out_of_order_for,
            "ROSE: neighbor out of order");
        self.out_of_order.insert(via, self.now + self.out_of_order_for);
    }

    /// Whether `via` is marked out of order still.
    fn is_out_of_order(&self, via: Via<port::Num>) -> bool {
        self.out_of_order_until(via).is_some()
    }

    fn out_of_order_until(&self, via: Via<port::Num>) -> Option<Instant> {
        self.out_of_order.get(&via).copied().filter(|until| *until > self.now)
    }

    fn neighbor_states(&self) -> NeighborStates {
        let mut neighbors = routed(&self.routes);
        neighbors.extend(self.links.owns().map(|(via, _)| via));
        neighbors.into_iter().map(|via| (via, self.neighbor_state(via))).collect()
    }

    fn neighbor_state(&self, via: Via<port::Num>) -> NeighborState {
        NeighborState {
            restarted: self.is_restarted(via),
            role: match self.role_with(via) {
                neighbor::Role::Dte => Role::Dte,
                neighbor::Role::Dce => Role::Dce,
            },
            restart_again_at: self.timers.deadline(Timer::T0(via)),
            out_of_order_until: self.out_of_order_until(via),
            calls: self.calls.keys().filter(|key| key.0 == via).count(),
        }
    }

    fn switched_calls(&self) -> Vec<SwitchedCall> {
        let halves = self.calls.iter().filter_map(|(key, served)| Some((key, served.switched()?)));
        let mut calls = BTreeMap::new();
        for (&(via, lci), switched) in halves {
            let nobody = SwitchedCall { calling: None, called: None, since: switched.since };
            let call = calls.entry(switched.call).or_insert(nobody);
            let side = match switched.side {
                Side::Calling => &mut call.calling,
                Side::Called => &mut call.called,
            };
            *side = Some(SwitchedSide { via, lci, station: switched.station });
        }
        calls.into_values().collect()
    }

    /// A free channel on the link to `via` for a new call.
    fn new_lci(&self, via: Via<port::Num>) -> Option<Lci> {
        let in_use = |lci| self.calls.contains_key(&(via, lci));
        self.links.own(via).and_then(|n| n.new_lci(self.max_calls_with(via), in_use))
    }

    fn max_calls_with(&self, via: Via<port::Num>) -> MaxCalls {
        let own = self.switch.mac(via.port).and_then(|mac| mac.max_calls(via.id));
        own.unwrap_or_default()
    }

    /// Place a call for the session server, from this node under the
    /// `user` it names.
    fn connect(&mut self, from: Station, dial: Dial, attachment: Attachment) {
        let Dial { destination, called, via, options, user_data } = dial;
        self.place(
            Placing {
                called: Station { address: destination, ax25: called.unwrap_or(from.ax25) },
                called_digis: via.called().to_vec(),
                calling: from,
                calling_digis: via.calling().to_vec(),
                options,
                user_data,
            },
            attachment,
        );
    }

    /// What the splices pass, and the calls held for users answered:
    /// accepted once the user's link is up, and cleared when it never
    /// comes up, number busy for a user that refused the link and ship
    /// absent (Linux's `ROSE_SHIP_ABSENT`, 0x39,
    /// `include/uapi/linux/rose.h`) for one that never answered.
    /// Neither sends the call to another route at a switch before this
    /// one: the network reached the user's switch, and only a
    /// network-level cause is tried elsewhere (`tries_next`).
    fn pump_splices(&mut self) {
        let mut answered = Vec::new();
        self.splices.retain_mut(|splice| {
            let over = splice.pump();
            answered.extend(splice.answered());
            !over
        });
        for (unanswered, answer) in answered {
            let refused = match answer {
                Answer::Answered => None,
                Answer::Refused => Some(Cause::NumberBusy),
                Answer::Absent => Some(Cause::ShipAbsent),
            };
            match (unanswered, refused) {
                (Unanswered::Call(key), None) => {
                    self.drive(key, Call::accept);
                    self.deliver_connected(key);
                }
                (Unanswered::Call(key), Some(cause)) => self.drive(key, |c| c.clear(cause, 0)),
                (Unanswered::Here(held), None) => drop(held.answer()),
                (Unanswered::Here(held), Some(cause)) => {
                    held.refuse(Some(Clear { cause, diagnostic: 0 }));
                }
            }
        }
    }

    /// Take a user's link the switch has answered as a ROSE
    /// switch's: it is spliced to the call it asks for, placed as
    /// the session server's are, the user calling from this node's
    /// address (W2VY, Addressing).
    fn on_user(&mut self, user: switch::UserLink) {
        let switch::LinkKey { port, remote: user_call, local: called } = user.key;
        let dst = user.access.address(self.addresses.node());
        info!(%user_call, %called, dst = %dst.hyphenated(), %port, "ROSE: a user's call through this switch");
        let (attachment, call) = session::attach();
        let placed = RoseCall::placed(called, self.user_link_resets);
        self.splices.push(Splice::new((placed, call), (UserLink, user.session)));
        self.place(
            Placing {
                called: Station { address: dst, ax25: called },
                called_digis: user.access.digis,
                calling: Station { address: self.addresses.node(), ax25: user_call },
                calling_digis: user.digis,
                options: Settings::default(),
                user_data: UserData::default(),
            },
            attachment,
        );
    }

    /// Place `placing` for `attachment`.  An address this station
    /// answers at is served here, over the loopback.
    fn place(&mut self, placing: Placing, attachment: Attachment) {
        if self.quiescing.is_asked() {
            attachment.send_closed(session::Closed::DaemonShutdown);
            return;
        }
        let Station { address: dst, ax25: called } = placing.called;
        let Station { address, ax25: user } = placing.calling;
        if self.takes_calls_for(dst) {
            let bound = self.serves(dst, Some(called));
            match self.user_port.filter(|_| !bound) {
                Some(port) => self.call_user_here(port, placing, attachment),
                None => self.over_the_loopback(placing, attachment),
            }
            return;
        }
        let mut alternatives = self.alternatives(&dst, None);
        let (via, lci) = match self.next_leg(&mut alternatives) {
            Ok(next) => next,
            Err(clear) => {
                warn!(%dst, ?clear, "ROSE: no neighbor can take the call");
                attachment.send_closed(closed_for(clear.cause));
                return;
            }
        };
        let facilities = Facilities {
            called: Party { address: dst, call: Some(called), digis: placing.called_digis },
            calling: Party { address, call: Some(user), digis: placing.calling_digis },
            rand: Some(self.next_call_id()),
            failed: None,
        };
        info!(dst = %dst.hyphenated(), %called, %user, neighbor = %via.id, %lci, "ROSE: placing a call");
        let params = self.params_through(via, &dst, tuned(self.params, &placing.options));
        let request = CallRequest::new(&facilities, &placing.user_data);
        let (mut call, effects) = Call::request(lci, request.clone(), params);
        let placed = Placed { facilities, request, alternatives };
        let key = (via, lci);
        if wire::Kind::of(&placing.options) == wire::Kind::Stream {
            call.send_as_stream(self.hold_limit(key));
        }
        let user = User::Session(Box::new(served::Served::new(attachment)));
        self.calls.insert(key, Served { call, user, placed: Some(placed) });
        self.report_requested(key);
        self.apply(key, effects);
    }

    /// Whether `ax25` at `dst` is served here.
    fn serves(&self, dst: Address, ax25: Option<station::Id>) -> bool {
        let called = crate::listener::Called::Rose { address: dst, ax25 };
        self.switch.listeners().answers_at(crate::listener::Kind::Rose, called)
    }

    fn call_user_here(&mut self, port: port::Num, placing: Placing, attachment: Attachment) {
        let Placing { called, called_digis, calling, options, .. } = placing;
        match self.link_to_user(port, called.ax25, called_digis, calling) {
            Ok(link) => {
                let (theirs, call) = session::attach();
                let held = crate::loopback::hold_for(
                    attachment,
                    theirs,
                    called.address,
                    UNWANTED.into(),
                    options,
                );
                self.splices.push(Splice::holding(
                    (RoseCall::held(self.user_link_resets), call),
                    (UserLink, link),
                    Unanswered::Here(held),
                ));
            }
            Err(cause) => attachment.send_closed(closed_for(cause)),
        }
    }

    /// Hand a call to an address served here to the listeners over the
    /// loopback.
    fn over_the_loopback(&self, placing: Placing, attachment: Attachment) {
        let Station { address: dst, ax25 } = placing.called;
        let Station { address: calling, ax25: user } = placing.calling;
        info!(%dst, %user, "ROSE: a call to this node, over the loopback");
        let through = LinkKey { port: port::LOCAL, remote: self.node, local: self.node };
        crate::loopback::hand_over(
            self.switch.listeners(),
            attachment,
            dst,
            UNWANTED.into(),
            placing.options,
            |held| crate::listener::Incoming::Rose {
                called: dst,
                ax25: Some(ax25),
                calling,
                user: Some(user),
                via: placing.calling_digis.into_iter().rev().collect(),
                called_via: placing.called_digis,
                through,
                lci: Lci::ZERO,
                random_number: None,
                held,
                user_data: placing.user_data,
            },
        );
    }

    /// The id of a call this node places, which a switch it loops back
    /// through knows it by: the calls placed so far over a random
    /// byte, as W2VY's ROSE switch numbers them.
    fn next_call_id(&mut self) -> u16 {
        let id = u16::from_be_bytes([self.placed, (self.random)()]);
        self.placed = self.placed.wrapping_add(1);
        id
    }

    // --- calls ---

    fn drive_channel(&mut self, key: CallKey, act: impl FnOnce(&mut Call) -> state::Effects) {
        let params = self.params_on(key.0);
        let free = || Served::for_nobody(Call::free(key.1, params));
        self.calls.entry(key).or_insert_with(free);
        self.drive(key, act);
    }

    fn drive(&mut self, key: CallKey, act: impl FnOnce(&mut Call) -> state::Effects) {
        let Some(served) = self.calls.get_mut(&key) else {
            return;
        };
        let effects = act(&mut served.call);
        self.apply(key, effects);
    }

    /// What a call produced: packets to its neighbor, timers, and
    /// word to its session.
    fn apply(&mut self, key: CallKey, effects: state::Effects) {
        self.timers.change(Timer::Call(key), effects.timers.timer, self.now);
        self.timers.change(Timer::Idle(key), effects.timers.idle, self.now);
        self.timers.change(Timer::Goodbye(key), effects.timers.goodbye, self.now);
        self.report_figures(key, &effects);
        for packet in effects.transmit {
            self.send_on(key.0, &packet);
        }
        for indication in effects.indications {
            self.indicated(key, indication);
        }
        self.let_go_of_a_free_channel(key);
    }

    fn let_go_of_a_free_channel(&mut self, key: CallKey) {
        if self.calls.get(&key).is_some_and(|served| !served.call.holds_its_channel()) {
            self.calls.remove(&key);
        }
    }

    fn indicated(&mut self, key: CallKey, indication: Indication) {
        match self.calls.get(&key).and_then(Served::half) {
            Some(half) => self.tell_partner(key, half.other, indication),
            None => self.tell_session(key, indication),
        }
    }

    fn tell_partner(&mut self, key: CallKey, other: CallKey, indication: Indication) {
        match indication {
            Indication::Connected => self.drive(other, Call::accept),
            Indication::Data { data, qualified, more } => {
                self.fit_to_link(other);
                let piece = state::Piece { data, qualified, more };
                self.drive(other, |call| call.send_piece(piece));
            }
            Indication::Reset { cause, diagnostic } => {
                self.discard_unsent_by_half(key);
                self.drive(other, |call| call.reset_with_partner(cause, diagnostic));
            }
            Indication::Interrupt(data) => self.drive(other, |call| call.pass_interrupt(data)),
            Indication::InterruptConfirmed => self.drive(other, Call::confirm_interrupt),
            Indication::Closed(why) => self.half_closed(key, why),
        }
    }

    fn half_closed(&mut self, key: CallKey, why: Closed) {
        let Some(other) = self.part(key) else {
            return;
        };
        info!(neighbor = %key.0.id, lci = %key.1, %why, "ROSE: switched call over");
        let cleared_at = self.params.cleared_at;
        let clear_for = |diagnostic| ClearRequest {
            cause: Cause::RemoteProcedure,
            diagnostic,
            failed: cleared_at,
        };
        match why {
            Closed::Refused { cause, diagnostic, failed }
            | Closed::Peer { cause, diagnostic, failed } => {
                let clear = ClearRequest { cause, diagnostic, failed };
                self.drive(other, |call| call.goodbye_with(clear));
            }
            Closed::Local { cause, diagnostic } => {
                let clear = ClearRequest { cause, diagnostic, failed: cleared_at };
                self.drive(other, |call| call.goodbye_with(clear));
            }
            Closed::Fault { diagnostic } => {
                self.drive(other, |call| call.clear_with(clear_for(diagnostic)));
            }
            Closed::Timeout | Closed::Idle => {
                self.drive(other, |call| call.clear_with(clear_for(TIME_EXPIRED)));
            }
        }
    }

    fn part(&mut self, key: CallKey) -> Option<CallKey> {
        let other = self.calls.get_mut(&key)?.leave_partner()?;
        self.calls.get_mut(&other)?.leave_partner();
        Some(other)
    }

    fn clear_partner(&mut self, key: CallKey, clear: Clear) {
        let Some(other) = self.part(key) else {
            return;
        };
        info!(neighbor = %other.0.id, lci = %other.1, "ROSE: switched call cleared; its other leg is gone");
        let Clear { cause, diagnostic } = clear;
        let clear = ClearRequest { cause, diagnostic, failed: self.params.cleared_at };
        self.drive(other, |call| call.clear_with(clear));
    }

    fn tell_neighbors_of_room(&mut self) {
        let room: Vec<(CallKey, bool)> = self
            .calls
            .values()
            .filter_map(|served| Some((served.half()?.other, served.room_for_partner()?)))
            .collect();
        for (partner, has_room) in room {
            self.drive(partner, |call| call.room(has_room));
        }
    }

    fn tell_session(&mut self, key: CallKey, indication: Indication) {
        match indication {
            Indication::Connected => self.call_up(key),
            Indication::Data { data, qualified, more } => {
                self.hand(key, |served| served.piece(Piece { data, qualified, more }));
            }
            Indication::Reset { cause, diagnostic } => {
                self.hand(key, |served| served.reset(session::Reset::Rose { cause, diagnostic }));
            }
            Indication::Interrupt(data) => {
                self.hand(key, |served| served.deliver(Received::Interrupt(data)));
                self.confirm_interrupts();
            }
            Indication::InterruptConfirmed => {}
            Indication::Closed(why) => {
                let (via, lci) = key;
                info!(neighbor = %via.id, %lci, %why, "ROSE: call closed");
                self.call_closed(key, why);
            }
        }
    }

    fn confirm_interrupts(&mut self) {
        let taken: Vec<CallKey> = self
            .calls
            .iter()
            .filter(|(_, served)| served.has_taken_an_interrupt())
            .map(|(key, _)| *key)
            .collect();
        for key in taken {
            self.drive(key, Call::confirm_interrupt);
        }
    }

    fn report_figures(&mut self, key: CallKey, effects: &state::Effects) {
        let Some(Served { call, user: User::Session(session), .. }) = self.calls.get_mut(&key)
        else {
            return;
        };
        for packet in &effects.transmit {
            session.sent(matches!(packet.body, PacketBody::Rej { .. }));
        }
        if effects.indications.iter().any(|told| matches!(told, Indication::Reset { .. })) {
            session.was_reset();
        }
        session.report_call(reported_call(call.state(), key, &self.timers));
        if let Some(size) = call.cut_size() {
            session.report_cut_size(size);
        }
        session.report(call.sent_again(), sending(call));
    }

    fn report_requested(&self, key: CallKey) {
        let placed_for = |served| Some((served, Served::session(served)?));
        let Some((served, session)) = self.calls.get(&key).and_then(placed_for) else { return };
        let (via, lci) = key;
        let through = self.links.key(via);
        let random_number = served.placed.as_ref().and_then(|placed| placed.facilities.rand);
        session.progress(Progress::Requested { through, lci, random_number });
        if self.links.is_up(via) {
            session.progress(Progress::Linked(through));
        }
    }

    fn deliver_connected(&mut self, key: CallKey) {
        let (via, lci) = key;
        let carried = self.paclen_link_carries(key);
        let shortened = self.fit_to_link(key);
        let one_packet = self
            .calls
            .get(&key)
            .is_some_and(|served| served.call.params().has(state::Workarounds::MESSAGE_PER_PACKET));
        let largest_packet = if shortened || one_packet {
            u32::try_from(carried.get()).unwrap_or(LARGEST_PACKET)
        } else {
            LARGEST_PACKET
        };
        let through = self.links.key(via);
        self.deliver(key, Received::Connected(Established::Rose { lci, through, largest_packet }));
    }

    fn fit_to_link(&mut self, key: CallKey) -> bool {
        let link_carries = self.paclen_link_carries(key);
        let Some(params) = self.calls.get(&key).map(|served| served.call.params()) else {
            return false;
        };
        let (hold_limit, stream_carried) = (self.hold_limit(key), self.paclen_of_a_stream(key));
        self.drive(key, |c| {
            c.set_hold_limit(hold_limit);
            c.fit_stream(stream_carried);
            c.retune(state::Params { link_carries, ..params })
        });
        params.cut_at() > link_carries
    }

    fn fit_what_waits_to_link(&mut self, key: CallKey) {
        if self.calls.get(&key).is_some_and(|served| served.call.queued() > 0) {
            self.fit_to_link(key);
        }
    }

    fn params_on(&self, via: Via<port::Num>) -> state::Params {
        state::Params { workarounds: self.neighbor_workarounds(via), ..self.params }
    }

    fn params_through(
        &self,
        via: Via<port::Num>,
        remote: &Address,
        params: state::Params,
    ) -> state::Params {
        state::Params { workarounds: self.workarounds_through(via, remote), ..params }
    }

    fn workarounds_through(&self, via: Via<port::Num>, remote: &Address) -> state::Workarounds {
        self.neighbor_workarounds(via) | self.far_ends.workarounds_for(remote)
    }

    fn neighbor_workarounds(&self, via: Via<port::Num>) -> state::Workarounds {
        workarounds(&self.call_options(via))
    }

    fn call_options(&self, via: Via<port::Num>) -> BTreeSet<Workaround> {
        let options = self.switch.mac(via.port).map(|mac| mac.call_options(via.id));
        options.unwrap_or_default()
    }

    fn paclen_link_carries(&self, key: CallKey) -> NonZeroUsize {
        let switched = self.calls.get(&key).and_then(Served::switched).is_some();
        let unit = if switched {
            self.links.unit_carried(key.0, &self.switch)
        } else {
            self.links.own_unit_carried(key.0, &self.switch)
        };
        data_carried_in(unit)
    }

    fn paclen_of_a_stream(&self, key: CallKey) -> NonZeroUsize {
        data_carried_in(self.links.stream_unit_carried(key.0, &self.switch))
    }

    /// The call at `key` is up: its session is told.
    fn call_up(&mut self, key: CallKey) {
        info!(neighbor = %key.0.id, lci = %key.1, "ROSE: call up");
        self.deliver_connected(key);
    }

    /// The call at `key` has ended, `why`, and its session is told
    /// what that means to it.
    fn call_closed(&mut self, key: CallKey, why: Closed) {
        let to_session = match why {
            Closed::Timeout | Closed::Idle | Closed::Local { .. } if self.quiescing.is_asked() => {
                session::Closed::DaemonShutdown
            }
            Closed::Fault { diagnostic } => {
                Clear { cause: Cause::RemoteProcedure, diagnostic }.into()
            }
            Closed::Timeout => session::Closed::Timeout,
            Closed::Idle => session::Closed::Idle,
            Closed::Peer { cause: Cause::DteOriginated, diagnostic: 0, .. } => {
                session::Closed::Normal
            }
            Closed::Refused { cause, diagnostic, failed }
            | Closed::Peer { cause, diagnostic, failed } => {
                session::Closed::Cleared { cause, diagnostic, failed_at: failed, local: false }
            }
            Closed::Local { cause, diagnostic } => {
                session::Closed::Cleared { cause, diagnostic, failed_at: None, local: true }
            }
        };
        self.tell_closed(key, to_session);
    }

    fn tell_closed(&mut self, key: CallKey, why: session::Closed) {
        self.holding.abandon(key, why);
        self.session_closed(key, why);
    }

    /// The call at `key` is over, `why`: its timers stop and its
    /// session is told and served no more.
    fn end_call(&mut self, key: CallKey, why: session::Closed) {
        self.tell_closed(key, why);
        self.free_channel(key);
    }

    fn free_channel(&mut self, key: CallKey) {
        self.timers.cancel(Timer::Call(key));
        self.timers.cancel(Timer::Idle(key));
        self.timers.cancel(Timer::Goodbye(key));
        self.calls.remove(&key);
    }

    // --- links ---

    /// A packet to a neighbor, through its restart machine: sent when
    /// the link is restarted, else kept until it is.
    fn send_on(&mut self, via: Via<port::Num>, packet: &Packet) {
        if self.open_link(via)
            && let Some(neighbor) = self.links.own_mut(via)
        {
            let effects = neighbor.send(Bytes::from(packet.encode()));
            self.apply_link(via, effects);
        }
    }

    /// The link to a neighbor, placed if there is none; whether there
    /// is one to send on.
    fn open_link(&mut self, via: Via<port::Num>) -> bool {
        self.place_link(via, None)
    }

    fn routes_are(&mut self, routes: Routes<Via<port::Num>>) {
        self.routes = routes;
        let named = routed(&self.routes);
        let kept = self.links.kept().clone();
        for &withdrawn in kept.difference(&named) {
            self.links.keep_no_longer(withdrawn);
        }
        for &named in named.difference(&kept) {
            self.keep_up(named);
        }
    }

    fn restart(&mut self, via: Via<port::Num>) {
        if let Some(neighbor) = self.links.own_mut(via) {
            let effects = neighbor.restart();
            self.apply_link(via, effects);
        }
    }

    /// What a neighbor's restart machine produced.
    fn apply_link(&mut self, via: Via<port::Num>, effects: protocol::rose::neighbor::Effects) {
        self.timers.change(Timer::T0(via), effects.t0, self.now);
        let carried = self.links.unit_carried(via, &self.switch).unwrap_or(usize::MAX);
        for packet in effects.transmit {
            if packet.len() <= carried {
                self.links.queue(via, packet);
            } else {
                self.not_carried(via, carried, &packet);
            }
        }
        self.flush(via);
    }

    fn not_carried(&mut self, via: Via<port::Num>, carried: usize, packet: &Bytes) {
        warn!(neighbor = %via.id, port = %via.port, length = packet.len(), carried,
            "ROSE: a packet is longer than the link carries, and is not sent");
        if let Ok(Packet { lci, .. }) = Packet::parse(packet) {
            self.too_long_for_link.insert((via, lci));
        }
    }

    fn give_up_what_links_cannot_carry(&mut self) {
        let Clear { cause, diagnostic } = TOO_LONG_FOR_LINK;
        while let Some(key) = self.too_long_for_link.pop_first() {
            if !self.asking(key) {
                let failed = self.params.cleared_at;
                self.drive(key, |c| c.clear_with(ClearRequest { cause, diagnostic, failed }));
            } else if !self.ask_next(key, "the link cannot carry its CALL REQUEST") {
                self.clear_partner(key, TOO_LONG_FOR_LINK);
                self.call_closed(key, Closed::Local { cause, diagnostic });
                self.free_channel(key);
            }
        }
    }

    /// Whether the link to `via` has more waiting for it than the
    /// high-water mark, counting what waits for its restart.
    fn pressed(&self, via: Via<port::Num>) -> bool {
        self.waiting_for(via) >= LINK_HIGH_WATER
    }

    fn waiting_for(&self, via: Via<port::Num>) -> usize {
        self.links.queued(via) + self.links.own(via).map_or(0, Neighbor::waiting)
    }

    fn give_up_overfull_links(&mut self) {
        let overfull: Vec<Via<port::Num>> = self
            .links
            .owns()
            .map(|(via, _)| via)
            .filter(|via| self.waiting_for(*via) > LINK_LIMIT)
            .collect();
        for via in overfull {
            warn!(neighbor = %via.id, port = %via.port, waiting = self.waiting_for(via),
                "ROSE: a neighbor does not take what it is sent; giving up its link");
            self.mark_out_of_order(via);
            self.link_lost(via);
        }
    }

    /// Forget the link to `via`, and mark the neighbor out of order if
    /// the link never came up: it could not be opened.
    fn forget_link(&mut self, via: Via<port::Num>) {
        if !self.links.is_up(via) {
            self.mark_out_of_order(via);
        }
        self.links.forget(via);
    }

    /// Every call on the neighbor `via` is over, its link gone or the
    /// interface restarted: a call not yet accepted goes to its next
    /// alternative.
    fn calls_lost(&mut self, via: Via<port::Num>) {
        self.clears_confirmed.retain(|key, _| key.0 != via);
        let keys: Vec<CallKey> = self.calls.keys().filter(|k| k.0 == via).copied().collect();
        for key in keys {
            self.call_lost(key);
        }
    }

    /// The link under a call of ours, `key`, is gone: a call this node
    /// placed and not yet accepted is asked of the next alternative
    /// that can take it, as for a refusal out of order; else it ends as
    /// a link failure.
    fn call_lost(&mut self, key: CallKey) {
        if !self.ask_next(key, "link lost") {
            self.clear_partner(key, OUT_OF_ORDER);
            self.end_call(key, session::Closed::LinkFailure);
        }
    }

    // --- timers ---

    fn fire_timers(&mut self) {
        while let Some(timer) = self.timers.take_due(self.now) {
            debug!(?timer, "ROSE: timer fired");
            match timer {
                Timer::Call(key) => self.drive(key, Call::timer_expired),
                Timer::Idle(key) => self.drive(key, Call::idle_expired),
                Timer::Goodbye(key) => self.drive(key, Call::goodbye_expired),
                Timer::T0(via) => self.t0_expired(via),
            }
        }
        self.relink_due();
    }

    fn t0_expired(&mut self, via: Via<port::Num>) {
        if let Some(neighbor) = self.links.own_mut(via) {
            let effects = neighbor.t0_expired();
            self.apply_link(via, effects);
        }
    }

    fn shutdown(&mut self) {
        for (key, mut served) in std::mem::take(&mut self.calls) {
            for packet in served.shut_down() {
                self.send_on(key.0, &packet);
            }
        }
        self.links.clear();
    }
}

fn data_carried_in(unit: Option<usize>) -> NonZeroUsize {
    let Some(unit) = unit else {
        return LONGEST_PACLEN;
    };
    let data = unit.saturating_sub(DATA_HEADER);
    NonZeroUsize::new(data).map_or(NonZeroUsize::MIN, |data| data.min(LONGEST_PACLEN))
}

/// A CLEAR REQUEST's facilities may say where the call failed and at
/// what address; that is logged, and a block that does not parse is
/// noted.
fn log_where_it_failed(key: CallKey, body: &PacketBody) {
    let PacketBody::ClearRequest { facilities, .. } = body else {
        return;
    };
    if facilities.is_empty() {
        return;
    }
    match Failed::parse(facilities) {
        Ok(Some(failed)) => {
            info!(neighbor = %key.0.id, lci = %key.1,
                at = %failed.call, address = %failed.address.hyphenated(),
                "ROSE: the call failed there");
        }
        Ok(None) => {}
        Err(e) => {
            debug!(neighbor = %key.0.id, lci = %key.1, error = %e,
                "ROSE: a clear with facilities that do not parse")
        }
    }
}

fn log_a_diagnostic(via: Via<port::Num>, body: &PacketBody) {
    if let PacketBody::Diagnostic { code, explanation } = body {
        warn!(neighbor = %via.id, port = %via.port, code, ?explanation,
            "ROSE: the neighbor sent a DIAGNOSTIC packet");
    }
}

/// What a clear of our own means to the session: an address not
/// obtainable is no route, a busy number or a congested network is
/// busy, and the rest is a clear of our own.
fn closed_for(cause: Cause) -> session::Closed {
    match cause {
        Cause::NotObtainable => session::Closed::NoRoute,
        Cause::NumberBusy | Cause::NetworkCongestion => session::Closed::Busy,
        Cause::OutOfOrder
        | Cause::DteOriginated
        | Cause::InvalidFacility
        | Cause::AccessBarred
        | Cause::RemoteProcedure
        | Cause::LocalProcedure
        | Cause::IncompatibleDestination
        | Cause::ShipAbsent
        | Cause::Other(_) => {
            session::Closed::Cleared { cause, diagnostic: 0, failed_at: None, local: true }
        }
    }
}

fn tuned(mut params: state::Params, settings: &[Setting]) -> state::Params {
    for setting in settings {
        match *setting {
            Setting::T1(t1) => params.t1 = t1,
            Setting::T2(t2) => params.t2 = t2,
            Setting::T3(t3) => params.t3 = t3,
            Setting::Idle(idle) => params.idle = idle,
            Setting::HoldBack(hold_back) => params.hold_back = hold_back,
            Setting::Paclen(paclen) => {
                let asked = usize::try_from(paclen.get()).ok().and_then(NonZeroUsize::new);
                params.client_paclen = Some(session::held_to_providers(asked, params.paclen));
            }
            Setting::Stream(_) => {}
        }
    }
    params
}

fn value(params: &state::Params, name: OptionName) -> Option<Setting> {
    match name {
        OptionName::T1 => Some(Setting::T1(params.t1)),
        OptionName::T2 => Some(Setting::T2(params.t2)),
        OptionName::T3 => Some(Setting::T3(params.t3)),
        OptionName::Idle => Some(Setting::Idle(params.idle)),
        OptionName::HoldBack => Some(Setting::HoldBack(params.hold_back)),
        OptionName::Paclen => u32::try_from(params.paclen_in_force().get())
            .ok()
            .and_then(urf::packet::wire::Bounded::new)
            .map(Setting::Paclen),
        OptionName::Stream | OptionName::Unspecified => None,
    }
}

fn call_state(state: state::State) -> Option<rose::wire::CallState> {
    match state {
        state::State::AwaitingCallAccepted => Some(rose::wire::CallState::AwaitingCallAccepted),
        state::State::DataTransfer => Some(rose::wire::CallState::DataTransfer),
        state::State::AwaitingClearConfirmation => {
            Some(rose::wire::CallState::AwaitingClearConfirmation)
        }
        state::State::AwaitingResetConfirmation => {
            Some(rose::wire::CallState::AwaitingResetConfirmation)
        }
        state::State::Ready | state::State::DeferredCallAcceptance => None,
    }
}

fn reported_call(
    state: state::State,
    key: CallKey,
    timers: &Timers<Timer>,
) -> Option<session::Call> {
    Some(session::Call::Rose(session::RoseCall {
        state: call_state(state)?,
        timer: timers.deadline(Timer::Call(key)),
        idle: timers.deadline(Timer::Idle(key)),
    }))
}

fn sending(call: &Call) -> Sending {
    Sending {
        round_trip: None,
        window: Some(call.params().window.into()),
        unsent: call.unsent(),
        unacknowledged: call.outstanding(),
        sequence: call.sequence(),
    }
}

/// Whether a refusal for `cause` before CALL ACCEPTED sends the call to
/// the next alternative: the network-level errors W2VY's switch tries
/// the next route on, "No Path" (not obtainable, which a loop and a
/// missing route are cleared with) and "Out of Order".
fn tries_next(cause: Cause) -> bool {
    matches!(cause, Cause::NotObtainable | Cause::OutOfOrder)
}

fn channel_named(parsed: &Result<Packet, Refused>) -> Option<Lci> {
    match parsed {
        Ok(packet) => Some(packet.lci),
        Err(refused) => refused.lci(),
    }
}

fn diagnostic_on_channel_zero(parsed: &Result<Packet, Refused>) -> Option<u8> {
    match parsed {
        Ok(Packet {
            body:
                PacketBody::RestartRequest { .. }
                | PacketBody::RestartConfirmation
                | PacketBody::Diagnostic { .. },
            ..
        }) => None,
        Err(Refused { error: Error::TooShort, .. }) => Some(PACKET_TOO_SHORT),
        Err(Refused { error: Error::UnknownType(_), .. }) => Some(UNIDENTIFIABLE),
        _ => Some(UNASSIGNED_LOGICAL_CHANNEL),
    }
}

fn unreadable(error: &Error) -> Option<Unreadable> {
    match error {
        Error::TooShort => Some(Unreadable::NoType),
        Error::UnknownType(_) => Some(Unreadable::Unidentifiable),
        Error::DeliveryConfirmation => Some(Unreadable::DeliveryConfirmation),
        Error::InterruptLength(0) => Some(Unreadable::InterruptTooShort),
        Error::InterruptLength(_) => Some(Unreadable::InterruptTooLong),
        Error::BadGfi(_)
        | Error::Modulo128
        | Error::CallRequestTruncated
        | Error::AddressLengths(_)
        | Error::BadCalledAddress
        | Error::BadCallingAddress => {
            malformed_call_request(error).map(|diagnostic| Unreadable::CallRequest { diagnostic })
        }
    }
}

fn malformed_call_request(error: &Error) -> Option<u8> {
    match error {
        Error::CallRequestTruncated => Some(PACKET_TOO_SHORT),
        Error::AddressLengths(lengths) if lengths & 0x0F == TEN_DIGITS => {
            Some(INVALID_CALLING_ADDRESS)
        }
        Error::AddressLengths(_) | Error::BadCalledAddress => Some(INVALID_CALLED_ADDRESS),
        Error::BadCallingAddress => Some(INVALID_CALLING_ADDRESS),
        _ => None,
    }
}

fn clear_for_facilities(error: &facility::Error) -> Clear {
    let diagnostic = match error {
        facility::Error::BadLength(1..) => PACKET_TOO_SHORT,
        facility::Error::Truncated => INVALID_FACILITY_LENGTH,
        facility::Error::BadLength(0)
        | facility::Error::BadNsapLength(_)
        | facility::Error::BadAx25Address(_)
        | facility::Error::BadAddress
        | facility::Error::BadDigis
        | facility::Error::NoParty => return BAD_FACILITIES,
    };
    Clear { cause: Cause::LocalProcedure, diagnostic }
}

const NOBODY_LISTENS: u8 = 120;
const UNWANTED: Clear = Clear { cause: Cause::NetworkCongestion, diagnostic: NOBODY_LISTENS };

impl Linked<Neighbor> for Rose {
    const FIRST_TRIES: Option<NonZeroU8> = None;

    fn links(&mut self) -> &mut Links<Neighbor> {
        &mut self.links
    }

    fn switch(&self) -> &switch::Handle {
        &self.switch
    }

    fn now(&self) -> Instant {
        self.now
    }

    /// A link that comes up is restarted.
    fn link_up(&mut self, via: Via<port::Num>) {
        info!(neighbor = %via.id, port = %via.port, "ROSE: link to neighbor up");
        let linked = Progress::Linked(self.links.key(via));
        self.calls
            .iter()
            .filter(|((asked, _), served)| *asked == via && served.asking())
            .filter_map(|(_, served)| served.session())
            .for_each(|session| session.progress(linked));
        self.out_of_order.remove(&via);
        self.restart(via);
        self.flush(via);
    }

    fn link_lost(&mut self, via: Via<port::Num>) {
        self.forget_link(via);
        self.timers.cancel(Timer::T0(via));
        self.calls_lost(via);
        self.relink_later(via);
    }

    fn link_ended(&mut self, via: Via<port::Num>) {
        self.link_lost(via);
    }

    fn relink_after(&self) -> Duration {
        self.out_of_order_for
    }

    fn uses(&self, via: Via<port::Num>) -> bool {
        self.calls.iter().any(|(key, served)| key.0 == via && served.uses_its_link())
    }
}

fn routed(routes: &Routes<Via<port::Num>>) -> BTreeSet<Via<port::Num>> {
    routes.iter().flat_map(|route| route.neighbors.iter().copied()).collect()
}

#[cfg(test)]
mod tests;

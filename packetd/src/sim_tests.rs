// SPDX-License-Identifier: ISC

//! Two stations, N7LEM and NJ7P, or three with VK3XX between them,
//! each a switch with one port, their ports joined by air that loses,
//! delays and repeats frames, and so reorders them, and that now and
//! then takes a station's modem away and gives it back: every choice
//! drawn from a seed.  The links the switches start, and the nodes'
//! routers and ROSE, are stepped here, on one thread, at the times the
//! simulation chooses, so a seed runs the same way every time.
//!
//! N7LEM calls NJ7P, as a station over an AX.25 link, as a node over a
//! NET/ROM circuit, or as a ROSE switch over a ROSE call to NJ7P's
//! address, directly or switched through VK3XX, and both write
//! numbered pieces; what each hears is checked against what the other
//! wrote.  Then N7LEM hangs up, and the stations are left to run until
//! nothing is left to do.
//!
//! Design: [simulation](/docs/packetd/design/simulation.md)

use std::collections::{BTreeMap, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use packetd::fault::{Impairments, draw};
use protocol::ax25::state::{NegotiatedParams, RetriesRestart};
use protocol::netrom::routing::Via;
use urf::arngll::HamAddr;
use urf::ax25::codec::{Addressed, Frame};
use urf::packet::calls::Cause;
use urf::station;
use urf::station::testing::id;
use urf_protocol::ax25::{Modulus, Pid};

use crate::api::rings::{Ended, Reason};
use crate::config::{NetromConfig, PortNetrom};
use crate::identity::StaticRoute;
use crate::link_thread::{LinkThread, Woke};
use crate::listener::{Address, Arrivals, Incoming, Kind, Ports};
use crate::rose::{self, Rose};
use crate::router::{self, Router};
use crate::served::{Picked, Thread};
use crate::session::{self, Received};
use crate::switch::{self, Born, Command, IfLinked, LinkKey, Links, Management, Owner, Taps};
use crate::{config, port};

/// The one port each station has.
const PORT: port::Num = port::num(1);

/// What a run draws from its seed besides each frame's fate, each
/// its own channel of draws so that no decision moves another.
const RESETS: u64 = 100;
const PAUSES: u64 = 200;

/// A station's links, stepped here rather than each run on a thread.
pub(crate) struct Stepped {
    now: Instant,
    links: BTreeMap<LinkKey, (port::Name, LinkThread)>,
}

impl Links for Stepped {
    fn start(&mut self, born: Born, switch: switch::Handle) {
        let key = born.key;
        let port = switch.port_name(key.port).unwrap_or(port::Name::numbered(key.port));
        let link = LinkThread::build(born, switch, self.now);
        self.links.insert(key, (port, link));
    }

    fn down(&mut self, key: &LinkKey) {
        self.links.remove(key);
    }

    fn on(&self, ports: &[port::Name]) -> Vec<LinkKey> {
        self.links
            .iter()
            .filter(|(_, (port, _))| ports.contains(port))
            .map(|(key, _)| *key)
            .collect()
    }
}

impl Stepped {
    pub(crate) fn new(now: Instant) -> Self {
        Self { now, links: BTreeMap::new() }
    }

    /// Step every link something has woken or a deadline has come for,
    /// until none has; a link finished with is gone, and its switch
    /// told, as a thread's guard tells it.  True if any link stepped.
    pub(crate) fn step(&mut self, now: Instant) -> bool {
        self.now = now;
        let mut stepped = false;
        loop {
            let ready: Vec<(LinkKey, Woke)> = self
                .links
                .iter()
                .filter_map(|(key, (_, link))| Some((*key, Self::woken(link, now)?)))
                .collect();
            if ready.is_empty() {
                return stepped;
            }
            stepped = true;
            for (key, woke) in ready {
                self.step_one(key, woke, now);
            }
        }
    }

    /// What wakes `link` at `now`, if anything does.
    fn woken(link: &LinkThread, now: Instant) -> Option<Woke> {
        match link.poll() {
            Some(woke) => Some(woke),
            None if link.deadline().is_some_and(|due| due <= now) => Some(Woke::Timeout),
            None => None,
        }
    }

    fn step_one(&mut self, key: LinkKey, woke: Woke, now: Instant) {
        let Some((_, link)) = self.links.get_mut(&key) else {
            return;
        };
        if !link.step(woke, now) {
            self.links.remove(&key);
        }
    }

    /// The modulus of the link to `key`, if there is one.
    fn modulus(&self, key: &LinkKey) -> Option<Modulus> {
        self.links.get(key).map(|(_, link)| link.modulus())
    }

    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.links.values().filter_map(|(_, link)| link.deadline()).min()
    }
}

/// One station: its switch, the layer it runs over its links for the
/// call, management and the commands for it, what its port transmits,
/// its links, and the calls a listener for it takes.  Its port is set
/// up as an operator sets up one on a medium that holds copies of
/// frames: with the longest a copy is held as its frame lifetime.
struct Station {
    switch: switch::Handle,
    layer: Layer,
    management: Management,
    commands: crossbeam_channel::Receiver<Command>,
    wire: crossbeam_channel::Receiver<crate::port::Leaving>,
    links: Stepped,
    calls: Arrivals,
}

impl Station {
    fn new(call: &str, now: Instant, plan: &Plan) -> Self {
        let air = &plan.air;
        let id = call.parse::<station::Id>().expect("a callsign");
        let (wire_tx, wire) = crossbeam_channel::unbounded();
        let params = NegotiatedParams::v2_0_defaults().with_retries_restart(plan.retries);
        let mut mac = port::Mac::for_tests("vhf", id, wire_tx)
            .with_params(params)
            .with_hamaddrs(&[HamAddr::try_from_callsign(call).expect("a callsign")]);
        let held = air.delay + air.jitter;
        if !held.is_zero() {
            mac = mac.with_frame_lifetime(held);
        }
        let (tap_tx, tap) = crossbeam_channel::unbounded();
        let rose = plan.protocol.is_rose();
        if rose {
            mac.also_runs(Owner::Rose);
        }
        let (switch, commands) =
            switch::Handle::new(Arc::new(BTreeMap::from([(PORT, Arc::new(mac))])), id);
        let taps = [
            (plan.protocol == Protocol::Netrom).then_some((Owner::Netrom, tap_tx.clone().into())),
            rose.then_some((Owner::Rose, tap_tx.into())),
        ];
        let switch = switch.with_taps(Taps(taps.into_iter().flatten().collect()));
        switch
            .neighbors_are(Owner::Rose, rose_neighbors(plan.protocol, call).into_iter().collect());
        let layer = Layer::new(plan.protocol, &switch, call, tap, now);
        let (kind, at) = plan.protocol.listener(call);
        let (_listener, calls) = switch.listeners().open(kind, at, Ports::Every);
        Self {
            management: Management::new(switch.clone()),
            switch,
            layer,
            commands,
            wire,
            links: Stepped::new(now),
            calls,
        }
    }

    /// Start the router or ROSE, if the station has one.
    fn begin(&mut self) {
        match &mut self.layer {
            Layer::Netrom(_, Some(router)) => router.begin(),
            Layer::Rose(_, Some(rose)) => rose.begin(),
            Layer::Links | Layer::Netrom(_, None) | Layer::Rose(_, None) => {}
        }
    }

    /// Act on what management has been told.  True if it was told
    /// anything.
    fn manage(&mut self) -> bool {
        let mut managed = false;
        while let Ok(command) = self.commands.try_recv() {
            self.management.manage(&mut self.links, command);
            managed = true;
        }
        managed
    }
}

/// What a station runs over its links for the call: nothing more, for
/// an AX.25 link; its NET/ROM router; or ROSE.  Each is the way to it
/// and the component itself, stepped here while it runs.
enum Layer {
    Links,
    Netrom(router::Handle, Option<Box<Router>>),
    Rose(rose::Handle, Option<Box<Rose>>),
}

impl Layer {
    /// What `call` runs for `protocol`, built at `now`, its links
    /// sending it what they tap.
    fn new(
        protocol: Protocol,
        switch: &switch::Handle,
        call: &str,
        tap: crossbeam_channel::Receiver<switch::FromLink>,
        now: Instant,
    ) -> Self {
        let id = call.parse::<station::Id>().expect("a callsign");
        match protocol {
            Protocol::Ax25 => Self::Links,
            Protocol::Netrom => {
                let setup = netrom_setup(switch, id, other(call), tap);
                let (handle, router) = router::build(setup, now);
                Self::Netrom(handle, Some(Box::new(router)))
            }
            Protocol::Rose | Protocol::RoseTransit => {
                let setup = rose_setup(switch, call, rose_routes(protocol, call), tap);
                let (handle, rose) = rose::build(setup, now);
                Self::Rose(handle, Some(Box::new(rose)))
            }
        }
    }

    /// Step the component at `now`; true if anything was ready.
    fn step(&mut self, now: Instant) -> bool {
        match self {
            Self::Links => false,
            Self::Netrom(_, router) => step_until_idle(router, now),
            Self::Rose(_, rose) => step_until_idle(rose, now),
        }
    }

    /// When the component next has something to do unwoken.
    fn deadline(&self) -> Option<Instant> {
        match self {
            Self::Links => None,
            Self::Netrom(_, router) => router.as_deref().and_then(Thread::deadline),
            Self::Rose(_, rose) => rose.as_deref().and_then(Thread::deadline),
        }
    }

    /// Whether the component still runs.
    fn runs(&self) -> bool {
        matches!(self, Self::Netrom(_, Some(_)) | Self::Rose(_, Some(_)))
    }

    /// Tell the component to stop, which lets its links go.
    fn shut_down(&self) {
        match self {
            Self::Links => {}
            Self::Netrom(netrom, _) => netrom.shutdown(),
            Self::Rose(rose, _) => rose.shutdown(),
        }
    }
}

/// Step `running` at `now` until nothing is ready for it, once even
/// so, for its timers; one that has stopped is gone.  True if anything
/// was ready.
fn step_until_idle<S: Thread>(running: &mut Option<Box<S>>, now: Instant) -> bool {
    let mut stepped = false;
    while let Some(component) = running {
        let picked = component.poll();
        let nothing = matches!(picked, Picked::Nothing);
        if !component.step(picked, now) {
            *running = None;
            return true;
        }
        if nothing {
            break;
        }
        stepped = true;
    }
    stepped
}

/// What the call is: an AX.25 link between two stations, a NET/ROM
/// circuit between their nodes over one, a ROSE call between their
/// switches over one, or a ROSE call switched through a third station
/// between them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Protocol {
    Ax25,
    Netrom,
    Rose,
    RoseTransit,
}

impl Protocol {
    /// The kind of call a listener for `call` takes, and where it
    /// listens: its callsign, or its ROSE address.
    fn listener(self, call: &str) -> (Kind, Address) {
        let id = call.parse::<station::Id>().expect("a callsign");
        match self {
            Self::Ax25 => (Kind::Ax25, Address::Station(id)),
            Self::Netrom => (Kind::Netrom, Address::Station(id)),
            Self::Rose | Self::RoseTransit => {
                (Kind::Rose, Address::Rose { address: x121(call), ax25: Some(id) })
            }
        }
    }

    /// Whether the stations are ROSE switches.
    fn is_rose(self) -> bool {
        matches!(self, Self::Rose | Self::RoseTransit)
    }

    /// The stations of the run, the caller first and the called last.
    fn stations(self) -> &'static [&'static str] {
        match self {
            Self::Ax25 | Self::Netrom | Self::Rose => &["N7LEM", "NJ7P"],
            Self::RoseTransit => &["N7LEM", "VK3XX", "NJ7P"],
        }
    }
}

/// The other of a run's two stations.
fn other(call: &str) -> &'static str {
    if call == "N7LEM" { "NJ7P" } else { "N7LEM" }
}

/// Each station's ROSE address.
const X121: [(&str, &str); 3] =
    [("N7LEM", "3100555001"), ("NJ7P", "3100555002"), ("VK3XX", "3100555003")];

/// The ROSE address of `call`, one of the run's stations.
fn x121(call: &str) -> urf::rose::Address {
    let (_, digits) =
        X121.iter().find(|(station, _)| *station == call).expect("a station of the run");
    digits.parse::<urf::rose::Address>().expect("an address")
}

/// A ROSE station's routes: the station whose address each is for,
/// and the neighbors it is reached through, best first.  Through a
/// third station, the caller reaches the called only through it, and
/// it tries N0GON first, a station that is not there: its link never
/// comes up, and the call goes on to the next.
fn rose_routes(
    protocol: Protocol,
    call: &str,
) -> &'static [(&'static str, &'static [&'static str])] {
    match (protocol, call) {
        (Protocol::RoseTransit, "N7LEM") => &[("NJ7P", &["VK3XX"])],
        (Protocol::RoseTransit, "VK3XX") => &[("NJ7P", &["N0GON", "NJ7P"]), ("N7LEM", &["N7LEM"])],
        (Protocol::RoseTransit, _) => &[("N7LEM", &["VK3XX"])],
        (Protocol::Rose, "N7LEM") => &[("NJ7P", &["NJ7P"])],
        (Protocol::Rose, _) => &[("N7LEM", &["N7LEM"])],
        (Protocol::Ax25 | Protocol::Netrom, _) => &[],
    }
}

/// `call` as a neighbor, on the one port.
fn via(call: &str) -> Via<port::Num> {
    Via { id: call.parse::<station::Id>().expect("a callsign"), port: PORT }
}

/// The ROSE neighbors `call`'s routes name.
fn rose_neighbors(protocol: Protocol, call: &str) -> Vec<Via<port::Num>> {
    rose_routes(protocol, call)
        .iter()
        .flat_map(|(_, through)| through.iter().map(|neighbor| via(neighbor)))
        .collect()
}

/// A ROSE switch at `call`'s address with these `routes`, each an
/// address in full through the neighbors named, on the one port.  Its
/// call ids are fixed, so a seed runs the same way every time.
fn rose_setup(
    switch: &switch::Handle,
    call: &str,
    routes: &[(&str, &[&str])],
    tap: crossbeam_channel::Receiver<switch::FromLink>,
) -> rose::Setup {
    let mut table = protocol::rose::route::Routes::default();
    for (to, through) in routes {
        for neighbor in *through {
            table.add(x121(to).prefix(10), via(neighbor));
        }
    }
    rose::Setup {
        switch: switch.clone(),
        address: x121(call),
        node: call.parse::<station::Id>().expect("a callsign"),
        routes: table,
        far_ends: Default::default(),
        params: protocol::rose::state::Params::default(),
        out_of_order: crate::config::OUT_OF_ORDER,
        random: || 0,
        clock: jiff::Timestamp::now,
        coverage: vec![],
        user_port: None,
        user_link_resets: true,
        users: crossbeam_channel::never(),
        tap,
    }
}

/// A node whose one neighbor is `neighbor`, on the one port, locked,
/// so the table knows the way without a broadcast heard.
fn netrom_setup(
    switch: &switch::Handle,
    node: station::Id,
    neighbor: &str,
    tap: crossbeam_channel::Receiver<switch::FromLink>,
) -> router::Setup {
    let quality = |q| urf::netrom::routing::Quality::new(q).expect("a quality");
    router::Setup {
        switch: switch.clone(),
        node,
        alias: urf::netrom::Alias::BLANK,
        addresses: Default::default(),
        config: NetromConfig {
            quality: quality(192),
            broadcast_interval: Duration::from_secs(600),
            ttl: 7,
            min_quality: 10,
            max_destinations: std::num::NonZeroU16::new(50).expect("room"),
            obsolescence_init: std::num::NonZeroU8::new(6).unwrap(),
            window: protocol::netrom::transport::Window::new(4).expect("a window"),
            paclen: std::num::NonZeroU16::new(236).expect("a paclen"),
            n2: 5,
            ack_delay: Duration::from_secs(1),
            inp3: None,
        },
        routes: vec![StaticRoute {
            neighbor: neighbor.parse::<station::Id>().expect("a callsign"),
            port: PORT,
            quality: Some(quality(200)),
            inp3: None,
        }],
        ports: BTreeMap::from([(PORT, PortNetrom::default())]),
        tap,
    }
}

/// What a run does: the call it makes, how many pieces each end
/// writes, and what the air does to frames.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Plan {
    pub(crate) protocol: Protocol,
    pub(crate) pieces: u32,
    pub(crate) air: Impairments,
    /// Whether a station's modem may go away and come back.
    pub(crate) resets: bool,
    pub(crate) retries: RetriesRestart,
}

/// One end of the call: the session's halves once it has one, what is
/// left to write, and what it wrote, heard and was told.
#[derive(Default)]
struct End {
    reader: Option<session::Reader>,
    writer: Option<session::Writer>,
    to_write: VecDeque<u32>,
    written: Vec<u32>,
    heard: Vec<u32>,
    reset: bool,
    asked: bool,
    closed: Option<Cause<Reason>>,
    /// Reading stops until then, so the link's window fills and the
    /// far end is told to wait.
    paused_until: Option<Instant>,
    reads: u64,
    /// Asked to hang up, and not yet able to say so.
    hanging_up: bool,
}

impl End {
    fn new(first: u32, pieces: u32) -> Self {
        Self { to_write: (first..first + pieces).collect(), ..Self::default() }
    }

    /// Write what the link will take, and then hang up if asked to.
    /// True if it took any of it.
    fn write(&mut self) -> bool {
        let Some(writer) = &self.writer else {
            return false;
        };
        if self.hanging_up {
            self.hanging_up = false;
            self.asked = writer.disconnect().is_ok();
            return self.asked;
        }
        let mut wrote = false;
        while let Some(&n) = self.to_write.front() {
            match writer.try_send(Pid::NoLayer3, Bytes::copy_from_slice(&n.to_be_bytes())) {
                Ok(()) => {
                    self.to_write.pop_front();
                    self.written.push(n);
                    wrote = true;
                }
                Err(_) => break,
            }
        }
        wrote
    }

    /// Read what the link has said, unless reading is paused; a seeded
    /// few reads start a pause.  True if anything was read.
    fn read(&mut self, seed: u64, side: u64, now: Instant) -> bool {
        if self.paused_until.is_some_and(|until| now < until) {
            return false;
        }
        let Some(reader) = &mut self.reader else {
            return false;
        };
        let mut said = Vec::new();
        while let Ok(Some(received)) = reader.try_recv() {
            said.push(received);
        }
        let read = !said.is_empty();
        for received in said {
            self.hear(received);
        }
        if read {
            self.reads += 1;
            let chance = draw(seed, PAUSES + side, self.reads, 0);
            if chance < 0.05 {
                self.paused_until = Some(now + Duration::from_secs_f64(chance * 200.0));
            }
        }
        read
    }

    /// Read everything the link has said, pause or no pause: what is
    /// left to hear when the run is over.
    fn drain(&mut self) {
        self.paused_until = None;
        let Some(reader) = &mut self.reader else {
            return;
        };
        let mut said = Vec::new();
        while let Ok(Some(received)) = reader.try_recv() {
            said.push(received);
        }
        for received in said {
            self.hear(received);
        }
    }

    fn heard_piece(&mut self, data: &[u8]) {
        let bytes: [u8; 4] = data.try_into().expect("a piece is four bytes");
        self.heard.push(u32::from_be_bytes(bytes));
    }

    fn hear(&mut self, received: Received) {
        match received {
            Received::Progress(_) | Received::Connected(_) => {}
            Received::Data { data, .. } => self.heard_piece(&data),
            Received::Reset(_) => self.reset = true,
            unexpected @ (Received::Qualified(_)
            | Received::Interrupt(_)
            | Received::Lost(_)
            | Received::Dropped { .. }) => {
                panic!("the link reported what it should not: {unexpected:?}")
            }
            Received::Closed(why) => {
                let acknowledged =
                    self.reader.as_ref().map_or(0, |reader| reader.figures().acknowledged);
                let owed = self.written.len() as u64 > acknowledged;
                self.closed = Some(Ended { why, asked: self.asked, owed }.cause());
                self.writer = None;
            }
        }
    }
}

/// The air between the stations: frames on their way, by when they
/// arrive and at which station, and how many each station has sent,
/// for the draws.  Every station hears what every other sends.
struct Air {
    seed: u64,
    impairments: Impairments,
    arriving: BTreeMap<(Instant, u64), (usize, Bytes)>,
    sent: Vec<u64>,
    lost: u64,
    order: u64,
}

impl Air {
    /// Put what station `from` sent on the air, as the draws decide.
    fn send(&mut self, from: usize, frame: &Bytes, now: Instant) {
        let channel = from as u64;
        let nth = self.sent[from];
        self.sent[from] += 1;
        if self.impairments.lost(self.seed, channel, nth) {
            self.lost += 1;
            return;
        }
        for copy in 0..self.impairments.copies(self.seed, channel, nth) {
            let at = now + self.impairments.wait(self.seed, channel, nth, copy);
            for to in (0..self.sent.len()).filter(|to| *to != from) {
                self.order += 1;
                self.arriving.insert((at, self.order), (to, frame.clone()));
            }
        }
    }

    /// A frame due by `now`, and the station it is for.
    fn due(&mut self, now: Instant) -> Option<(usize, Bytes)> {
        let first = self.arriving.first_key_value()?.0.0;
        if first > now {
            return None;
        }
        self.arriving.pop_first().map(|(_, arrival)| arrival)
    }

    fn next(&self) -> Option<Instant> {
        self.arriving.first_key_value().map(|((at, _), _)| *at)
    }
}

/// What a run came to.
#[derive(Debug)]
pub(crate) struct Outcome {
    pub(crate) written: [Vec<u32>; 2],
    pub(crate) heard: [Vec<u32>; 2],
    /// Whether each end was told its link started over.
    pub(crate) reset: [bool; 2],
    pub(crate) closed: [Option<Cause<Reason>>; 2],
    /// How many times a station's modem went away and came back.
    pub(crate) modem_resets: usize,
    /// Links each station still has, stepped and in its table.
    pub(crate) left: Vec<(usize, usize)>,
    /// Calls the stations still had switched through them, or channels
    /// held for a clear's confirmation, once the call was over.
    pub(crate) pairings: usize,
    pub(crate) lost: u64,
    /// Everything that happened, and when, hashed.
    pub(crate) trace: u64,
}

/// A run in progress.
struct Run {
    seed: u64,
    start: Instant,
    now: Instant,
    /// The stations' callsigns, the caller first and the called last.
    names: &'static [&'static str],
    stations: Vec<Station>,
    ends: [End; 2],
    answering: Option<tokio::sync::oneshot::Receiver<Option<session::Session>>>,
    air: Air,
    /// When each station's modem goes away and comes back, if it does.
    resets: Vec<Option<Instant>>,
    modem_resets: usize,
    /// What `pairings` says in the outcome.
    pairings: usize,
    trace: DefaultHasher,
    /// Whether each frame is shown as it goes: SIM_TRACE set.
    shown: bool,
}

/// How long a run writes before N7LEM hangs up, and how long it is
/// then given to come down.
const TALK: Duration = Duration::from_secs(3600);
const CLEAR: Duration = Duration::from_secs(3600);

/// Run `plan` under `seed`, showing each frame when SIM_TRACE is set.
pub(crate) fn run(seed: u64, plan: Plan) -> Outcome {
    Run::new(seed, plan, std::env::var_os("SIM_TRACE").is_some()).play()
}

impl Run {
    fn new(seed: u64, plan: Plan, shown: bool) -> Self {
        let start = Instant::now();
        let names = plan.protocol.stations();
        let reset_at = |station: u64| {
            let chance = draw(seed, RESETS + station, 0, 0);
            (plan.resets && chance < 0.3).then(|| start + TALK.mul_f64(chance / 0.3))
        };
        let mut run = Self {
            seed,
            start,
            now: start,
            names,
            stations: names.iter().map(|call| Station::new(call, start, &plan)).collect(),
            ends: [End::new(0, plan.pieces), End::new(1_000_000, plan.pieces)],
            answering: None,
            air: Air {
                seed,
                impairments: plan.air,
                arriving: BTreeMap::new(),
                sent: vec![0; names.len()],
                lost: 0,
                order: 0,
            },
            resets: (0..names.len() as u64).map(reset_at).collect(),
            modem_resets: 0,
            pairings: 0,
            trace: DefaultHasher::new(),
            shown,
        };
        for station in &mut run.stations {
            station.begin();
        }
        run
    }

    /// The call, the talk, the hang-up and the quiet after.
    fn play(mut self) -> Outcome {
        let talk = self.start + TALK;
        self.call();
        self.until(talk, Self::talked);
        self.hang_up();
        self.until(talk + CLEAR, Self::over);
        self.pairings = self.pairings();
        self.shut_down();
        self.until(talk + CLEAR + CLEAR, Self::quiet);
        self.outcome()
    }

    /// N7LEM calls NJ7P: its station, its node, or its ROSE address.
    fn call(&mut self) {
        let n7lem = id("N7LEM");
        let nj7p = id("NJ7P");
        let session = match &self.stations[0].layer {
            Layer::Netrom(netrom, _) => {
                let call = crate::router::Call {
                    called: urf::netrom::wire::Called::Node(nj7p),
                    from: None,
                    user: n7lem,
                    through: None,
                    settings: urf::packet::wire::Settings::default(),
                };
                netrom.connect(call).expect("the router runs").0
            }
            Layer::Rose(rose, _) => {
                let dial = urf::rose::wire::Dial {
                    destination: x121("NJ7P"),
                    called: Some(nj7p),
                    via: urf::rose::wire::Digipeaters::DIRECT,
                    options: urf::packet::wire::Settings::default(),
                    user_data: Default::default(),
                };
                let from = urf::rose::wire::Station { address: x121("N7LEM"), ax25: n7lem };
                rose.connect(from, dial).expect("ROSE runs")
            }
            Layer::Links => {
                let caller = &self.stations[0].switch;
                let key = LinkKey { port: PORT, remote: nj7p, local: n7lem };
                caller
                    .dial(key, switch::Route::through(vec![]), None, &[], IfLinked::Ride)
                    .expect("a call is placed")
            }
        };
        let (reader, writer) = session.split();
        self.ends[0].reader = Some(reader);
        self.ends[0].writer = Some(writer);
    }

    /// N7LEM hangs up, and waits to be told the call is over.
    fn hang_up(&mut self) {
        self.ends[0].hanging_up = true;
    }

    /// Run rounds until `done`, or until `limit`: when a round does
    /// nothing, the clock moves to whatever is due next.
    fn until(&mut self, limit: Instant, done: fn(&Self) -> bool) {
        while !done(self) {
            if self.round() {
                continue;
            }
            match self.next() {
                Some(at) if at <= limit => self.now = at.max(self.now),
                _ => return,
            }
        }
    }

    /// Everything written has been heard, or an end has been told its
    /// call is over or started over.
    fn talked(&self) -> bool {
        let [a, b] = &self.ends;
        let over = self.ends.iter().any(|end| end.reset || end.closed.is_some());
        over || (a.to_write.is_empty()
            && b.to_write.is_empty()
            && b.heard.len() == a.written.len()
            && a.heard.len() == b.written.len()
            && b.reader.is_some())
    }

    /// The call is over: the caller has been told so, and the called
    /// end too, if it ever answered, and no station has the call
    /// switched through it still, or a channel held for its clear.
    fn over(&self) -> bool {
        let [a, b] = &self.ends;
        a.closed.is_some() && (b.closed.is_some() || b.reader.is_none()) && self.pairings() == 0
    }

    /// Calls switched through the stations, and channels held for a
    /// clear's confirmation.
    fn pairings(&self) -> usize {
        self.stations
            .iter()
            .map(|station| match &station.layer {
                Layer::Rose(_, Some(rose)) => rose.pairings(),
                _ => 0,
            })
            .sum()
    }

    /// The nodes stop: their routers and ROSE let their links go.
    fn shut_down(&mut self) {
        for station in &self.stations {
            station.layer.shut_down();
        }
    }

    /// Nothing left to do: no frame on the air, and no router, ROSE or
    /// link left.
    fn quiet(&self) -> bool {
        self.air.arriving.is_empty()
            && self.stations.iter().all(|s| !s.layer.runs() && s.links.links.is_empty())
    }

    /// One round: what the air delivers, what each station's
    /// management, router or ROSE, and links do, what they transmit,
    /// and what the ends
    /// write and read.  True if anything happened.
    fn round(&mut self) -> bool {
        let mut busy = self.deliver();
        busy |= self.reset_modems();
        for station in &mut self.stations {
            station.links.now = self.now;
            busy |= station.manage();
            busy |= station.layer.step(self.now);
            busy |= station.links.step(self.now);
            busy |= station.manage();
        }
        busy |= self.transmit();
        busy |= self.answer();
        for (side, end) in self.ends.iter_mut().enumerate() {
            busy |= end.write();
            busy |= end.read(self.seed, side as u64, self.now);
        }
        busy
    }

    fn deliver(&mut self) -> bool {
        let mut delivered = false;
        while let Some((to, frame)) = self.air.due(self.now) {
            self.note(Passage::Arrived, to, &frame);
            self.stations[to].switch.route_frame_at(PORT, &frame, None, self.now);
            delivered = true;
        }
        delivered
    }

    fn transmit(&mut self) -> bool {
        let mut sent = false;
        for from in 0..self.stations.len() {
            let frames: Vec<Bytes> =
                self.stations[from].wire.try_iter().map(|leaving| leaving.frame).collect();
            for frame in frames {
                self.note(Passage::Sent, from, &frame);
                self.air.send(from, &frame, self.now);
                sent = true;
            }
        }
        sent
    }

    /// NJ7P takes the call it was offered, once: its link, its node's
    /// circuit, or its ROSE call.
    fn answer(&mut self) -> bool {
        if self.ends[1].reader.is_some() {
            return false;
        }
        let session = if let Some(answering) = &mut self.answering {
            match answering.try_recv() {
                Ok(Some(session)) => session,
                Ok(None) | Err(tokio::sync::oneshot::error::TryRecvError::Closed) => {
                    self.answering = None;
                    return false;
                }
                Err(tokio::sync::oneshot::error::TryRecvError::Empty) => return false,
            }
        } else {
            match self.stations[self.stations.len() - 1].calls.try_take() {
                Some(Incoming::Link { session, .. }) => session,
                Some(Incoming::Circuit { held, .. }) => {
                    self.answering = Some(held.answer());
                    return true;
                }
                Some(Incoming::Rose { held, .. }) => {
                    self.answering = Some(held.answer());
                    return true;
                }
                Some(Incoming::Held { held, .. }) => {
                    match held.answer().try_recv().ok().flatten() {
                        Some(session) => session,
                        None => return false,
                    }
                }
                None => return false,
            }
        };
        self.answering = None;
        let (reader, writer) = session.split();
        self.ends[1].reader = Some(reader);
        self.ends[1].writer = Some(writer);
        true
    }

    /// A station whose modem's time has come loses it and gets it
    /// back, which brings its links down.
    fn reset_modems(&mut self) -> bool {
        let mut reset = false;
        for (station, at) in self.resets.iter_mut().enumerate() {
            if at.is_some_and(|at| at <= self.now) {
                *at = None;
                self.modem_resets += 1;
                self.stations[station]
                    .switch
                    .modem_reconnected(&config::ModemName::from("modem"), &[port::name("vhf")]);
                reset = true;
            }
        }
        reset
    }

    /// When something is next due: a frame, a router's, ROSE's or a link's
    /// deadline, a modem's reset, or an end's pause ending.
    fn next(&self) -> Option<Instant> {
        let links = self.stations.iter().filter_map(|s| s.links.deadline());
        let layers = self.stations.iter().filter_map(|s| s.layer.deadline());
        let pauses = self.ends.iter().filter_map(|end| end.paused_until);
        let resets = self.resets.iter().flatten().copied();
        self.air
            .next()
            .into_iter()
            .chain(links)
            .chain(layers)
            .chain(pauses)
            .chain(resets)
            .filter(|at| *at > self.now)
            .min()
    }

    /// The modulus of the link `frame` belongs to.
    fn modulus(&self, station: usize, passage: Passage, frame: &Addressed) -> Modulus {
        let (dst, src) = (*frame.dst_id(), *frame.src_id());
        let (remote, local) = match passage {
            Passage::Sent => (dst, src),
            Passage::Arrived => (src, dst),
        };
        let key = LinkKey { port: PORT, remote, local };
        self.stations[station]
            .links
            .modulus(&key)
            .or_else(|| {
                let far = LinkKey { remote: local, local: remote, ..key };
                (0..self.stations.len())
                    .filter(|other| *other != station)
                    .find_map(|other| self.stations[other].links.modulus(&far))
            })
            .unwrap_or(Modulus::Mod8)
    }

    /// Record that `station` sent or heard `frame`, and show it when
    /// the run was asked to.
    fn note(&mut self, passage: Passage, station: usize, frame: &Bytes) {
        let at = self.now - self.start;
        if self.shown {
            let name = self.names[station];
            let modulus = Addressed::parse(frame)
                .map_or(Modulus::Mod8, |addressed| self.modulus(station, passage, &addressed));
            eprintln!("{}", shown(at, passage, name, frame, modulus));
        }
        (at, passage.as_str(), station, frame).hash(&mut self.trace);
    }

    fn outcome(self) -> Outcome {
        let [mut a, mut b] = self.ends;
        a.drain();
        b.drain();
        let left = |s: &Station| (s.links.links.len(), s.switch.link_count());
        Outcome {
            written: [a.written, b.written],
            heard: [a.heard, b.heard],
            reset: [a.reset, b.reset],
            closed: [a.closed, b.closed],
            modem_resets: self.modem_resets,
            left: self.stations.iter().map(left).collect(),
            pairings: self.pairings,
            lost: self.air.lost,
            trace: self.trace.finish(),
        }
    }
}

/// Whether a station sent a frame or one arrived at it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Passage {
    Sent,
    Arrived,
}

impl Passage {
    /// The word the trace shows and hashes.
    fn as_str(self) -> &'static str {
        match self {
            Self::Sent => "sent",
            Self::Arrived => "arrived",
        }
    }
}

/// The trace line for `frame`, which `name` sent or heard `at` into
/// the run, read at `modulus`.
fn shown(at: Duration, passage: Passage, name: &str, frame: &[u8], modulus: Modulus) -> String {
    let at = at.as_secs_f64();
    let what = passage.as_str();
    match Frame::parse_with_modulus(frame, modulus) {
        Ok(frame) => format!("{at:>8.3} {what:7} {name} {frame:?}"),
        Err(e) => format!("{at:>8.3} {what:7} {name} unreadable: {e:?}"),
    }
}

#[cfg(test)]
mod tests;

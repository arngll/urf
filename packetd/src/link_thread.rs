//! Per-link thread state.
//!
//! Each AX.25 data-link connection runs in its own OS thread.
//! The thread receives frames from the switch dispatcher and
//! drives the link state machine, timer store, and transmit path.

use std::collections::{BTreeMap, VecDeque};
use std::num::NonZeroU16;
use std::ops::ControlFlow;
use std::time::{Duration, Instant};

use tracing::{debug, info, trace, warn};

use bytes::Bytes;
use protocol::ax25::compress::{self, CompressSession, DecompressResult};
use protocol::ax25::link::{Event, Link};
use protocol::ax25::segment::{self, ReassembleResult, SegmentSession};
use protocol::ax25::state::{
    Dama, Disconnect, Disconnected, Effects, ErrorCode, Fatal, Indication, LinkContext, RoundTrip,
    TimerId,
};
use protocol::paclen::{self, Counts, Range};
use protocol::seq::Window;
use protocol::stream::{self, Stream};
use protocol::timers::{Attempt, TimerChange};
use strum::VariantArray as _;
use urf::ax25;
use urf::ax25::codec::Addressed;
use urf::ax25::wire::{ClientPid, OptionName, Setting};
use urf::flexnet::Rules;
use urf::flexnet::codec::Message;
use urf::packet::wire::{Bounded, ResetRefused};
use urf_protocol::ax25::{ControlField, Modulus, Pid, SupervisoryKind, UnnumberedKind};
use urf_protocol::framing;

use crate::dama;
use crate::deadlines::Deadlines;
use crate::pids::Carries;
use crate::port::NoRoute;
use crate::session;
use crate::switch::{self, Admitted, CameUp, LinkKey, Opened, Owner};

/// How soon what a full session or tap could not take is offered again.
/// A reader or a tap that makes room does not wake the link, so the
/// link looks again this soon.
const ROOM_RETRY: Duration = Duration::from_millis(20);

/// How often to check for channel disconnect when no timers are pending.
const SHUTDOWN_CHECK: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Number(u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum StartingOver {
    #[default]
    No,
    Asked,
    AtAGap,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct PollsWithoutProgress(u8);

impl PollsWithoutProgress {
    fn run_out(&mut self, n2: u8) -> bool {
        if self.0 < n2 {
            self.0 += 1;
            return false;
        }
        true
    }
}

struct Departed {
    by: Writer,
    number: Number,
    polls_without_progress: PollsWithoutProgress,
}

struct User {
    number: Number,
    end: session::Attachment,
    stream: Option<Stream>,
    told_up: bool,
    taken: u64,
    acknowledged: u64,
    resets: u64,
    starting_over: StartingOver,
    paclen: Option<NonZeroU16>,
    polls_without_progress: PollsWithoutProgress,
    leaving: bool,
    /// What the session reads next that it had no room for, in
    /// order: text put together from segments or decompressed, what
    /// the receive window held when the peer hung up, a reset, and
    /// what the peer sent that could not be read.
    unread: VecDeque<session::Received>,
}

impl User {
    fn new(number: Number, end: session::Attachment, paclen: Option<NonZeroU16>) -> Self {
        Self {
            number,
            end,
            stream: None,
            told_up: false,
            taken: 0,
            acknowledged: 0,
            resets: 0,
            starting_over: StartingOver::No,
            paclen,
            polls_without_progress: PollsWithoutProgress::default(),
            leaving: false,
            unread: VecDeque::new(),
        }
    }

    fn with_stream(self, hold_limit: Duration) -> Self {
        let stream = self.stream.unwrap_or_else(|| Stream::new(hold_limit));
        Self { end: self.end.carrying(Carries::Stream), stream: Some(stream), ..self }
    }

    fn asked_to_leave(&self) -> bool {
        self.leaving || self.end.leaving()
    }

    fn holds_a_stream(&self) -> bool {
        self.stream.as_ref().is_some_and(|stream| stream.held() > 0)
    }

    fn tell_up(&mut self, up: session::Established) -> Result<bool, session::Gone> {
        if !self.told_up
            && let Some(slot) = self.end.room()?
        {
            slot.send(session::Received::Connected(up));
            self.told_up = true;
        }
        Ok(self.told_up)
    }

    fn start_over(&mut self, why: session::Reset) {
        let starting_over = std::mem::take(&mut self.starting_over);
        if !self.told_up {
            return;
        }
        self.resets += 1;
        match starting_over {
            StartingOver::Asked => {}
            StartingOver::No | StartingOver::AtAGap => {
                self.unread.push_back(session::Received::Reset(why));
            }
        }
    }

    fn drop_one(&mut self) {
        if let Some(session::Received::Dropped { count }) = self.unread.back_mut() {
            *count += 1;
        } else {
            self.unread.push_back(session::Received::Dropped { count: 1 });
        }
        crate::metrics::record_frame_dropped("circuit_full");
    }

    fn close(self, why: session::Closed) {
        self.end.finish(self.unread.into(), why);
    }
}

/// Per-link thread state.
pub(crate) struct LinkThread {
    key: LinkKey,
    /// Port identifier for transmit routing through the switch.
    /// Port name cached at construction to avoid Arc lookup on every log.
    port_name: crate::port::Name,
    mode: Option<urf::packet::link::Mode>,
    /// AX.25 link state machine.
    link: Link,
    /// Link context (params, RTT estimator, version override).
    ctx: LinkContext,
    master: Option<dama::Master>,
    paclen: Range,
    counts: Counts,
    /// Frames, attachments and control from the switch.
    inbox: switch::Inbox,
    no_route: NoRouteChannel,
    /// Shared switch handle for transmitting and management.
    switch: switch::Handle,
    timing: Timing,
    users: BTreeMap<Writer, User>,
    departed: Vec<Departed>,
    joined: u64,
    awaits_its_user: bool,
    let_go: bool,
    coming_up: CameUp,
    queued: Queued,
    /// Reassembly of PID 0x08 segments from the peer, and the
    /// segmenting of what the session writes.
    segments: SegmentSession,
    reassembles: bool,
    /// Compression, when both sides agreed to it at XID.
    compression: CompressSession,
    /// Where NET/ROM, ROSE and FlexNet frames go; text goes to the session.
    taps: switch::Taps,
    /// A network layer's frame its tap had no room for, with the
    /// tap's name; what is behind it fills the receive window as
    /// text does.
    untapped: VecDeque<(Owner, switch::FromLink)>,
    ends_as: Option<session::Closed>,
    quiescing: Quiescing,
    figures: session::Figures,
    /// The digipeaters this link's frames go by: what the caller
    /// named, or, for a link a peer opened, the way its request came,
    /// the other way about.
    route: switch::Route,
    opened: Opened,
    registered: Option<switch::Registered>,
}

struct NoRouteChannel {
    told_by: crossbeam_channel::Sender<NoRoute>,
    told: crossbeam_channel::Receiver<NoRoute>,
}

impl NoRouteChannel {
    fn new() -> Self {
        let (told_by, told) = crossbeam_channel::bounded(1);
        Self { told_by, told }
    }
}

/// When the link's timers are due and what they measure.
struct Timing {
    /// The time of the step the link is in.  Every deadline and
    /// timestamp is reckoned from it, and nothing but the run loop
    /// reads the clock: a simulation steps the link at the times it
    /// chooses (docs/packetd/design/simulation.md).
    now: Instant,
    /// When each timer is due, while it runs.
    timers: Deadlines,
    /// When the link was last in use: data delivered,
    /// or data taken into the transmit window.  The
    /// kill timer reaps a link idle in both directions for
    /// `kill_timeout`.
    last_data: Option<Instant>,
    /// When the round trip the link is timing began, while it is.
    round_trip_began: Option<Instant>,
    /// How long the link may be idle before it is reaped; none, for
    /// as long as it likes.
    kill_timeout: Option<Duration>,
    held_for_a_peer: Option<Instant>,
    channel: crate::busy::Seen,
}

/// What the session wrote, waiting for the transmit window.
#[derive(Default)]
struct Queued {
    /// What the session wrote, waiting for the transmit window: the
    /// window takes one piece at a time and refuses the rest until the
    /// peer acknowledges.  The session was told we have it.
    held: Option<Held>,
    waiting: VecDeque<Written>,
    sent: VecDeque<Sent>,
    last_turn: Turn,
    /// The piece the state machine handed back, because the transmit
    /// window is full or the peer is busy.  `offer_held` puts it at
    /// the front of `held` and stops offering.
    refused: Option<(Pid, Bytes)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
enum Turn {
    #[default]
    Packets,
    Stream(Writer),
}

struct Held {
    batch: Batch,
    offered: bool,
    pieces: VecDeque<(Pid, Bytes)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Quiescing {
    #[default]
    No,
    WhenSent,
    Asked,
}

#[derive(Debug, thiserror::Error)]
enum Uncut {
    #[error(transparent)]
    Segmenter(#[from] segment::Error),
    #[error("{len} octets is longer than the {n1} of an I field on a link that does not segment")]
    LongerThanN1 { len: usize, n1: u16 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Writer {
    Text,
    Layer3(Owner),
    Client(ClientPid),
}

impl Writer {
    fn is_client(self) -> bool {
        !matches!(self, Self::Layer3(_))
    }

    fn pid(self) -> Pid {
        match self {
            Self::Text => Pid::NoLayer3,
            Self::Layer3(owner) => owner.pid(),
            Self::Client(listed) => listed.into(),
        }
    }

    fn loses_what_is_on_the_air(self, let_go: bool) -> bool {
        self == Self::Text || let_go
    }

    fn aborts_the_link(self) -> bool {
        !self.is_client()
    }

    fn carried_by(self, link: session::Effective) -> session::Effective {
        let plainly = self == Self::Text && link.modulus == Modulus::Mod8;
        let largest_packet = if link.segments && !plainly {
            SegmentSession::largest_unit(link.n1)
        } else {
            usize::from(link.n1)
        };
        session::Effective { largest_packet, ..link }
    }
}

#[derive(Clone, Copy)]
struct Lost {
    pid: Option<Pid>,
    why: session::Loss,
}

struct Written {
    by: Writer,
    user: Number,
    pid: Pid,
    data: Bytes,
    writes: usize,
    paclen: Option<NonZeroU16>,
    _slot: Option<session::Slot>,
}

impl Written {
    fn cut_from_a_stream(by: Writer, user: Number, frame: stream::Frame, size: NonZeroU16) -> Self {
        let stream::Frame { data, writes } = frame;
        Self { by, user, pid: by.pid(), data, writes, paclen: Some(size), _slot: None }
    }

    fn joins(&self, first: &Self) -> bool {
        (self.user, self.pid, self.paclen) == (first.user, first.pid, first.paclen)
    }

    fn without_slot(&self) -> Self {
        Self { data: self.data.clone(), _slot: None, ..*self }
    }
}

struct Batch {
    first: Written,
    gathered: Vec<Written>,
}

impl Batch {
    fn user(&self) -> Number {
        self.first.user
    }

    fn writes(&self) -> usize {
        self.iter().map(|written| written.writes).sum()
    }

    fn iter(&self) -> impl Iterator<Item = &Written> {
        std::iter::once(&self.first).chain(&self.gathered)
    }

    fn into_writes(self) -> impl Iterator<Item = Written> {
        std::iter::once(self.first).chain(self.gathered)
    }

    fn without_slots(&self) -> Self {
        Self {
            first: self.first.without_slot(),
            gathered: self.gathered.iter().map(Written::without_slot).collect(),
        }
    }
}

struct Sent {
    batch: Batch,
    pieces: usize,
}

impl Held {
    fn whole(written: Written) -> Self {
        let batch = Batch { first: written, gathered: Vec::new() };
        Self { batch, offered: false, pieces: VecDeque::new() }
    }
}

impl Queued {
    fn is_empty(&self) -> bool {
        self.held.is_none() && self.waiting.is_empty()
    }

    fn next(&mut self) -> Option<Held> {
        self.held.take().or_else(|| self.waiting.pop_front().map(Held::whole))
    }

    fn unsent(&self) -> usize {
        let held = self.held.as_ref();
        held.map_or(0, |held| held.pieces.len().max(usize::from(!held.offered)))
            + self.waiting.len()
    }

    fn waiting_from(&self, user: Number) -> impl Iterator<Item = &Written> {
        let held = self.held.iter().flat_map(|held| held.batch.iter());
        held.chain(&self.waiting).filter(move |written| written.user == user)
    }

    fn holds_of_one_before(&self, by: Writer, user: Number) -> bool {
        let held = self.held.iter().flat_map(|held| held.batch.iter());
        held.chain(&self.waiting).any(|written| written.by == by && written.user != user)
    }

    fn took_one(&mut self) {
        let Some(held) = &mut self.held else {
            return;
        };
        match self.sent.back_mut() {
            Some(sent) if held.offered => sent.pieces += 1,
            _ => self.sent.push_back(Sent { batch: held.batch.without_slots(), pieces: 1 }),
        }
        held.offered = true;
        if held.pieces.is_empty() {
            self.held = None;
        }
    }

    fn acknowledged(&mut self) -> Option<Batch> {
        let being_cut = usize::from(self.is_part_way_through_a_packet());
        if self.sent.len() <= being_cut {
            return None;
        }
        self.sent.pop_front_if(|first| first.pieces == 0).map(|sent| sent.batch)
    }

    fn take_acknowledged(&mut self, outstanding: usize) -> Vec<Number> {
        let all: usize = self.sent.iter().map(|sent| sent.pieces).sum();
        let mut taken = all.saturating_sub(outstanding);
        let mut users = Vec::new();
        for sent in &mut self.sent {
            let pieces = sent.pieces.min(taken);
            if pieces > 0 {
                users.push(sent.batch.user());
            }
            sent.pieces -= pieces;
            taken -= pieces;
        }
        users
    }

    fn is_part_way_through_a_packet(&self) -> bool {
        self.held.as_ref().is_some_and(|held| held.offered)
    }

    fn put_back(&mut self, piece: (Pid, Bytes)) {
        if let Some(held) = &mut self.held {
            held.pieces.push_front(piece);
        }
    }

    fn for_a_new_link(&mut self, sent_again_for: &[Number]) {
        let unacknowledged = self.sent.drain(..).flat_map(|sent| sent.batch.into_writes());
        let whole = self.held.take().filter(|held| !held.offered).map(|held| held.batch);
        let waiting = std::mem::take(&mut self.waiting);
        self.waiting = unacknowledged
            .filter(|written| sent_again_for.contains(&written.user))
            .chain(whole.into_iter().flat_map(Batch::into_writes))
            .chain(waiting)
            .collect();
    }

    fn drop_from(&mut self, user: Number) {
        self.held = self.held.take().filter(|held| held.batch.user() != user);
        self.waiting.retain(|written| written.user != user);
    }

    fn any_from(&self, user: Number) -> bool {
        self.waiting_from(user).next().is_some()
            || self.sent.iter().any(|sent| sent.batch.user() == user)
    }

    fn drop_all(&mut self) {
        self.held = None;
        self.waiting.clear();
        self.sent.clear();
    }
}

fn asks_for_a_link(control: ControlField) -> bool {
    matches!(control, ControlField::U { kind: UnnumberedKind::Sabm | UnnumberedKind::Sabme, .. })
}

fn rejects(control: ControlField) -> bool {
    let ControlField::S { kind, .. } = control else {
        return false;
    };
    matches!(kind, SupervisoryKind::Rej | SupervisoryKind::Srej)
}

/// What the session is told of a compressed batch that could not be
/// read.
fn loss_of(error: &compress::Error) -> session::Loss {
    match error {
        compress::Error::DecompressFailed => session::Loss::Decompression,
        compress::Error::OutputTooLarge => session::Loss::BoundExceeded,
        compress::Error::Interleaving => session::Loss::Interleaved,
    }
}

// ---------------------------------------------------------------------------
// Construction
// ---------------------------------------------------------------------------

impl LinkThread {
    /// The link management was told to build, made at `now`: whoever
    /// it is for attached, and, for a link we place, the call made.
    ///
    /// The `key` is (remote, local) — `LinkContext` takes (local, remote).
    pub(crate) fn build(born: switch::Born, switch: switch::Handle, now: Instant) -> Self {
        let channel = switch.busy(born.key.port, now);
        let switch::Origin { route, opened } = born.origin;
        let mut lt = Self {
            registered: Some(*born.registered),
            key: born.key,
            port_name: switch
                .port_name(born.key.port)
                .unwrap_or(crate::port::Name::numbered(born.key.port)),
            mode: born.link_params.mode,
            link: Link::Disconnected(Disconnected),
            ctx: born.link_params.context(&born.key),
            master: None,
            paclen: born.link_params.paclen,
            counts: switch.mac(born.key.port).map(|mac| mac.counts()).unwrap_or_default(),
            inbox: *born.inbox,
            no_route: NoRouteChannel::new(),
            taps: switch.taps(),
            switch,
            timing: Timing {
                now,
                timers: Deadlines::default(),
                last_data: None,
                round_trip_began: None,
                kill_timeout: born.link_params.kill_timeout,
                held_for_a_peer: (opened == Opened::Inbound(Admitted::Peer)).then_some(now),
                channel,
            },
            users: BTreeMap::new(),
            departed: Vec::new(),
            joined: 0,
            awaits_its_user: true,
            let_go: false,
            coming_up: CameUp::Called,
            queued: Queued::default(),
            segments: SegmentSession::new(),
            reassembles: false,
            compression: CompressSession::new(),
            untapped: VecDeque::new(),
            ends_as: None,
            quiescing: Quiescing::default(),
            figures: session::Figures::default(),
            route,
            opened,
        };
        lt.switch.numbered(&lt.key, lt.ctx.modulus());
        // A link not yet up owes nobody an offer: it makes its own when
        // it comes up.
        lt.serve(*born.served);
        if lt.placed_by_us() {
            lt.call();
        }
        lt.report_figures();
        lt
    }

    /// Whether a text service is what admitted this link, and so
    /// whether it is offered one when the link comes up.  A
    /// neighbor's link was admitted by the network layer and is
    /// nobody's until its first frame says whose.
    fn admitted_by_a_text_service(&self) -> bool {
        self.opened == Opened::Inbound(Admitted::TextService)
    }

    fn admitted_for_a_peer(&self) -> bool {
        self.opened == Opened::Inbound(Admitted::Peer)
    }

    fn admitted_for_layer3(&self) -> bool {
        self.opened == Opened::Inbound(Admitted::NetworkLayer)
    }

    fn placed_by_us(&self) -> bool {
        self.opened == Opened::Outbound
    }

    /// Whether the link is up: the peer has answered and the windows
    /// are in force.  A link still calling, or waiting for the answer
    /// to its DISC, is not up, and nothing may be written into it.
    fn is_up(&self) -> bool {
        self.link.connected().is_some()
    }

    /// Whether the kill timer reaps this link when it has been idle: a
    /// link that is up and no owner uses, or a peer's XID answered whose
    /// SABM(E) has not come.
    fn reaped_when_idle(&self) -> bool {
        self.is_up() && !self.an_owner_uses() || matches!(self.link, Link::XidAnswered(_))
    }

    fn has_client(&self) -> bool {
        self.clients().next().is_some()
    }

    fn in_use(&self) -> bool {
        self.users.values().any(|user| !user.leaving)
    }

    fn has_been_used(&self) -> bool {
        !self.awaits_its_user
    }

    fn unused(&self) -> bool {
        self.has_been_used() && !self.in_use()
    }

    /// Give this link a session to serve.
    ///
    /// If the link is already up, the session is told so at once: it
    /// must never have to infer the connection from the first byte.
    /// A link still coming up tells the session when it does.
    pub(crate) fn attach(&mut self, session: session::Attachment, paclen: Option<NonZeroU16>) {
        self.hear_out(Writer::Text);
        self.join(Writer::Text, session, paclen);
        self.drain_to_session();
    }

    fn join(&mut self, by: Writer, end: session::Attachment, paclen: Option<NonZeroU16>) {
        if !by.is_client() || !self.admitted_for_layer3() {
            self.awaits_its_user = false;
        }
        self.take_the_place(by, end, paclen);
        if self.is_up() {
            self.timing.last_data = Some(self.timing.now);
            self.tell_up();
        }
    }

    fn take_the_place(&mut self, by: Writer, end: session::Attachment, paclen: Option<NonZeroU16>) {
        if self.has(by) {
            self.give_figures();
            self.stops_reading(by);
        }
        self.joined += 1;
        let is_stream = end.carries().is_stream();
        let before = self.users.insert(by, User::new(Number(self.joined), end, paclen));
        if is_stream {
            self.becomes_a_stream(by);
        }
        if let Some(before) = before {
            self.departs(by, before);
        }
    }

    fn departs(&mut self, by: Writer, mut user: User) {
        self.queue_the_rest_of_a_stream(by, &mut user);
        let User { number, polls_without_progress, .. } = user;
        if self.queued.any_from(number) {
            self.departed.push(Departed { by, number, polls_without_progress });
        }
        user.close(self.ended_here(session::Closed::Local));
    }

    fn queue_the_rest_of_a_stream(&mut self, by: Writer, user: &mut User) {
        let size = self.stream_size(user.paclen);
        let Some(stream) = &mut user.stream else {
            return;
        };
        stream.end();
        while let Some(frame) = stream.cut(self.timing.now, size.into(), stream::Link::Open) {
            let written = Written::cut_from_a_stream(by, user.number, frame, size);
            self.queued.waiting.push_back(written);
        }
    }

    fn becomes_a_stream(&mut self, by: Writer) {
        let hold_limit = self.ctx.params().resp_delay();
        if let Some(user) = self.users.remove(&by) {
            self.users.insert(by, user.with_stream(hold_limit));
        }
    }

    /// Someone to serve on a link that already exists: a session or
    /// the router's end, each of which the link has one of.  A second
    /// is told the link is busy.
    pub(crate) fn serve(&mut self, served: switch::Served) {
        match served {
            switch::Served::Nobody => {}
            switch::Served::Session(session, paclen) => {
                self.serve_as(Writer::Text, session, paclen);
            }
            switch::Served::Called(session, frame, settings) => {
                self.serve_called(session, *frame, &settings);
            }
            switch::Served::Layer3(owner, end) => self.serve_as(Writer::Layer3(owner), end, None),
            switch::Served::Circuit(pid, attachment, paclen) => {
                self.serve_as(Writer::Client(pid), attachment, paclen);
            }
        }
    }

    fn serve_as(&mut self, by: Writer, end: session::Attachment, paclen: Option<NonZeroU16>) {
        if !by.is_client() {
            self.hear_out(by);
        }
        if let Some(why) = self.refuses(by) {
            end.send_closed(why);
            return;
        }
        self.join(by, end, paclen);
        self.call_if_settling();
    }

    fn refuses(&self, by: Writer) -> Option<session::Closed> {
        match by {
            Writer::Layer3(owner) => self.uses(owner).then_some(session::Closed::AlreadyLinked),
            _ if self.has(by) => Some(session::Closed::AlreadyLinked),
            Writer::Text => self.has_owner().then_some(session::Closed::InternodeLink),
            Writer::Client(_) => None,
        }
    }

    fn serve_called(
        &mut self,
        session: session::Attachment,
        frame: Addressed,
        settings: &urf::packet::wire::Settings<urf::ax25::wire::Setting>,
    ) {
        self.ctx.ask(|params| switch::tuned(params, settings));
        self.timing.kill_timeout = switch::idle_for(self.timing.kill_timeout, settings);
        self.hold_at_most(switch::window(settings));
        self.attach(session, switch::paclen(settings));
        if let Some(frame) = self.read(frame) {
            self.hear(frame, When::AsItComes);
        }
    }

    /// A call placed on a link settling after one it gave up: asked
    /// for now, it goes when the frame lifetime runs out.
    fn call_if_settling(&mut self) {
        if matches!(self.link, Link::Settling(_)) {
            self.call();
        }
    }

    fn users(&self) -> impl Iterator<Item = (Writer, &User)> {
        self.users.iter().map(|(&by, user)| (by, user))
    }

    fn clients(&self) -> impl Iterator<Item = (Writer, &User)> {
        self.users().filter(|(by, _)| by.is_client())
    }

    fn with_number(&mut self, number: Number) -> Option<&mut User> {
        self.users.values_mut().find(|user| user.number == number)
    }

    fn polls_without_progress_of(&mut self, number: Number) -> Option<&mut PollsWithoutProgress> {
        let users =
            self.users.values_mut().map(|user| (user.number, &mut user.polls_without_progress));
        let departed = self
            .departed
            .iter_mut()
            .map(|departed| (departed.number, &mut departed.polls_without_progress));
        users.chain(departed).find(|&(of, _)| of == number).map(|(_, polls)| polls)
    }

    fn hear_out(&mut self, by: Writer) {
        while let Some(user) = self.users.get(&by) {
            match user.end.requests().try_recv() {
                Ok(asked) => self.handle_request(asked.into(), by),
                Err(crossbeam_channel::TryRecvError::Empty) => return,
                Err(crossbeam_channel::TryRecvError::Disconnected) => return self.goes(by),
            }
        }
    }

    /// Call the station at the far end.
    ///
    /// Only for a link we are placing: an inbound link answers the
    /// SABM it is given.
    pub(crate) fn call(&mut self) {
        debug!(
            port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
            "calling"
        );
        self.handle_event(Event::ConnectRequest);
    }
}

// ---------------------------------------------------------------------------
// Event loop
// ---------------------------------------------------------------------------

/// What woke the link thread's loop, with what came.
pub(crate) enum Woke {
    Control(Result<switch::Control, crossbeam_channel::RecvError>),
    Attach(Result<switch::Served, crossbeam_channel::RecvError>),
    ChannelClear,
    NoRoute,
    Polled(Result<(), crossbeam_channel::RecvError>),
    Frame(Result<Addressed, crossbeam_channel::RecvError>),
    Aborted(Writer),
    Asked(Writer, Result<session::Request, crossbeam_channel::RecvError>),
    Timeout,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum When {
    AsItComes,
    InTurn,
}

const INBOXED: usize = 6;

struct Receivers<'a> {
    inbox: &'a switch::Inbox,
    no_route: &'a crossbeam_channel::Receiver<NoRoute>,
    attach: &'a crossbeam_channel::Receiver<switch::Served>,
    aborts: Vec<(Writer, &'a crossbeam_channel::Receiver<Option<session::Clear>>)>,
    requests: Vec<(Writer, &'a crossbeam_channel::Receiver<session::Asked>)>,
}

impl<'a> Receivers<'a> {
    fn select(&self) -> crossbeam_channel::Select<'a> {
        let inbox = self.inbox;
        let mut select = crossbeam_channel::Select::new();
        select.recv(&inbox.control);
        select.recv(self.attach);
        select.recv(&inbox.clear);
        select.recv(&inbox.polled);
        select.recv(self.no_route);
        select.recv(&inbox.frames);
        for &(_, rx) in &self.aborts {
            select.recv(rx);
        }
        for &(_, rx) in &self.requests {
            select.recv(rx);
        }
        select
    }

    fn woke(&self, op: crossbeam_channel::SelectedOperation<'_>) -> Woke {
        let index = op.index();
        if index < INBOXED {
            return self.inboxed(op, index);
        }
        let index = index - INBOXED;
        if let Some(&(by, rx)) = self.aborts.get(index) {
            let _ = op.recv(rx);
            return Woke::Aborted(by);
        }
        let (by, rx) = self.requests[index - self.aborts.len()];
        Woke::Asked(by, op.recv(rx).map(session::Request::from))
    }

    fn inboxed(&self, op: crossbeam_channel::SelectedOperation<'_>, index: usize) -> Woke {
        match index {
            0 => Woke::Control(op.recv(&self.inbox.control)),
            1 => Woke::Attach(op.recv(self.attach)),
            2 => {
                let _ = op.recv(&self.inbox.clear);
                Woke::ChannelClear
            }
            3 => Woke::Polled(op.recv(&self.inbox.polled)),
            4 => {
                let _ = op.recv(self.no_route);
                Woke::NoRoute
            }
            _ => Woke::Frame(op.recv(&self.inbox.frames)),
        }
    }
}

impl LinkThread {
    /// Main event loop — blocks until the frame channel disconnects.
    ///
    /// On exit, notifies the switch by dropping its [`switch::Registered`].
    pub(crate) fn run(&mut self) {
        loop {
            let patience = self.deadline().map_or(SHUTDOWN_CHECK, |due| {
                due.saturating_duration_since(Instant::now()).min(SHUTDOWN_CHECK)
            });
            let woke = self.wait(patience);
            if !self.step(woke, Instant::now()) {
                break;
            }
        }
    }

    fn reckon_from(&mut self, now: Instant) {
        let seen = self.switch.busy(self.key.port, now);
        let before = std::mem::replace(&mut self.timing.channel, seen);
        let busy = seen.added_since(before);
        self.timing.now = now;
        self.timing.timers.shift(TimerId::T1, busy);
        if let Some(began) = &mut self.timing.round_trip_began {
            *began += busy;
        }
        if seen.busy != before.busy {
            debug!(
                port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
                busy = seen.busy, busy_ms = busy.as_millis(), "channel changed"
            );
        }
    }

    fn follow_neighbors_options(&mut self) {
        let Some(mac) = self.switch.mac(self.key.port) else {
            return;
        };
        let remote = self.key.remote;
        let segments = mac.neighbor_has(remote, ax25::wire::Workaround::SegmentUnnegotiated);
        self.ctx.set_least_receive_limit(mac.least_receive_limit(remote));
        self.ctx.set_segment_unnegotiated(segments);
    }

    /// Wait up to `patience` for something to wake the link: control,
    /// an attachment, a frame, or a request from the session or an
    /// owner.  `Timeout` when nothing did.
    fn wait(&self, patience: Duration) -> Woke {
        if let Some(by) = self.aborted() {
            return Woke::Aborted(by);
        }
        self.wait_in_turn(patience)
    }

    fn aborted(&self) -> Option<Writer> {
        self.users().find(|(_, user)| user.end.aborts().try_recv().is_ok()).map(|(by, _)| by)
    }

    fn wait_in_turn(&self, patience: Duration) -> Woke {
        let requests = |(by, _)| Some((by, self.requests_of(by)?));
        let nobody = crossbeam_channel::never();
        let receivers = Receivers {
            inbox: &self.inbox,
            no_route: &self.no_route.told,
            attach: if self.awaits_release() { &nobody } else { &self.inbox.attach },
            aborts: self.users().map(|(by, user)| (by, user.end.aborts())).collect(),
            requests: self.users().filter_map(requests).collect(),
        };
        let mut select = receivers.select();
        let Ok(op) = select.select_timeout(patience) else {
            return Woke::Timeout;
        };
        receivers.woke(op)
    }

    /// What `by` asks of the link, while it has an end and the
    /// window has taken everything it wrote before: a request would
    /// otherwise wait in its channel.
    fn requests_of(&self, by: Writer) -> Option<&crossbeam_channel::Receiver<session::Asked>> {
        let user = self.users.get(&by)?;
        let waiting = self.queued.waiting_from(user.number).count();
        let has_room = match &user.stream {
            Some(stream) => {
                let full_frames = stream.full_frames(self.stream_size(user.paclen).into());
                waiting + full_frames < self.link.window(&self.ctx).into()
            }
            None => waiting == 0,
        };
        let reads = !user.leaving && has_room;
        reads.then(|| user.end.requests())
    }

    /// One wake's work, done at `now`: `Timeout` when a deadline came
    /// and nothing else did.  False when the link is finished with.
    pub(crate) fn step(&mut self, woke: Woke, now: Instant) -> bool {
        self.reckon_from(now);
        self.follow_neighbors_options();
        let disconnect =
            if self.disconnect_pending() { Disconnect::Pending } else { Disconnect::NotPending };
        self.ctx.set_disconnect(disconnect);
        if !self.on_woke(woke) {
            return false;
        }
        // Anything at all may have made room: an ack that opened the
        // transmit window, or a session that read.
        self.drain_to_session();
        self.hold_streams_for_t2();
        self.offer_held(When::AsItComes);
        self.disconnect_if_sent();
        self.quiesce_if_sent();
        self.report_figures();
        if self.finished() {
            debug!(
                port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
                "link finished"
            );
            self.pass_on_calls();
            return false;
        }
        true
    }

    /// When the link next has something to do that nothing wakes it
    /// for: a timer, what a full session or tap could not take offered
    /// again, or the kill timer reaping an idle link.
    fn idle_deadline(&self) -> Option<Instant> {
        match (self.timing.kill_timeout, self.timing.last_data) {
            (Some(kill_timeout), Some(last))
                if self.reaped_when_idle() || self.is_up() && self.has_client() =>
            {
                Some(last + kill_timeout)
            }
            _ => None,
        }
    }

    pub(crate) fn deadline(&self) -> Option<Instant> {
        let retry = if self.waiting_for_room() { Some(self.timing.now + ROOM_RETRY) } else { None };
        let kill = self.idle_deadline();
        let peer = self.timing.held_for_a_peer.map(|heard| heard + crate::neighbor::QUIET);
        let cut = self.next_cut();
        [self.timing.timers.next_but(self.held()), retry, kill, peer, cut]
            .into_iter()
            .flatten()
            .min()
    }

    /// Whether something waits for room its taker did not have: a
    /// frame for a tap, text, or a reset for the session, or frames the
    /// receive window holds for them.
    fn waiting_for_room(&self) -> bool {
        !self.untapped.is_empty()
            || self.users.values().any(|user| !user.unread.is_empty())
            || self.link.connected().is_some_and(|link| link.next_rx_pid().is_some())
    }

    fn on_asked(
        &mut self,
        by: Writer,
        asked: Result<session::Request, crossbeam_channel::RecvError>,
    ) {
        match asked {
            Ok(request) => self.handle_request(request, by),
            Err(_) => self.goes(by),
        }
    }

    fn goes(&mut self, by: Writer) {
        if let Some(user) = self.users.get_mut(&by) {
            user.leaving = true;
            user.stream.iter_mut().for_each(Stream::end);
        }
    }

    /// Act on what woke the link.  False when the link is finished
    /// with: its frame channel let go.
    fn on_woke(&mut self, woke: Woke) -> bool {
        match woke {
            Woke::Control(Ok(switch::Control::Disconnect)) => {
                self.disconnect_as(session::Closed::LinkFailure);
            }
            Woke::Control(Ok(switch::Control::Quiesce)) => {
                if self.quiescing == Quiescing::No {
                    self.quiescing = Quiescing::WhenSent;
                }
            }
            Woke::NoRoute => self.handle_event(Event::NoRoute),
            Woke::Polled(Ok(())) => {
                self.offer_held(When::InTurn);
                self.take_turn();
            }
            Woke::ChannelClear if self.master.is_none() => self.offer_held(When::InTurn),
            Woke::ChannelClear
            | Woke::Polled(Err(_))
            | Woke::Control(Err(_))
            | Woke::Attach(Err(_)) => {}
            Woke::Attach(Ok(served)) => self.serve(served),
            Woke::Frame(Ok(frame)) => self.handle_frame(frame),
            Woke::Frame(Err(_)) => {
                // Channel disconnected — graceful shutdown.
                self.graceful_shutdown();
                return false;
            }
            Woke::Asked(by, asked) => self.on_asked(by, asked),
            Woke::Aborted(by) => self.abort(by),
            Woke::Timeout => {
                self.fire_expired_timers();
                self.reap_if_idle();
                self.let_go_of_a_quiet_peer();
            }
        }
        true
    }

    /// Whether this link has nothing left to do.
    ///
    /// A link thread serves one connection.  Once that connection is
    /// down and the session that was using it has gone, the thread has
    /// no reason to exist -- and every reason not to: while it lives,
    /// its entry stays in the switch's link table, and the next caller
    /// from the same station is routed into it instead of being
    /// offered to a listener.  That caller would connect to nobody.
    fn finished(&self) -> bool {
        let down = match self.link {
            Link::Disconnected(_) => true,
            Link::Settling(_) => self.quiescing != Quiescing::No,
            _ => false,
        };
        self.registered.is_none() || self.users.is_empty() && down
    }

    fn awaits_release(&self) -> bool {
        matches!(self.link, Link::AwaitingRelease(_)) && self.quiescing == Quiescing::No
    }

    fn pass_on_calls(&mut self) {
        self.registered = None;
        for served in self.inbox.attach.try_iter() {
            self.switch.place_next(self.key, self.route.clone(), self.mode, served);
        }
    }

    fn leave_if_finished(&mut self) {
        if self.finished() {
            self.registered = None;
        }
    }
}

// ---------------------------------------------------------------------------
// Frame and event dispatch
// ---------------------------------------------------------------------------

impl LinkThread {
    /// Wrap a received frame in an Event and dispatch it.
    /// Read a frame under this link's modulus and give it to the
    /// state machine.
    ///
    /// The switch parses only the addresses, because the width of an
    /// I- or S-frame's control field is this link's negotiated
    /// modulus, which only this thread knows.  What does not read as
    /// a frame under it is logged and dropped: there is nothing else
    /// it could be.
    fn handle_frame(&mut self, frame: Addressed) {
        if (*frame.dst_id(), *frame.src_id()) == (self.key.remote, self.key.local)
            && self.key.remote != self.key.local
        {
            self.repeated(&frame);
            return;
        }
        let Some(frame) = self.read(frame) else {
            return;
        };
        // A DAMA master polls the station, not the link: every
        // link on the port has its turn.
        if frame.is_dama_poll() {
            self.hear(frame, When::InTurn);
            self.offer_held(When::InTurn);
            self.take_turn();
            self.switch.polled(&self.key);
        } else {
            self.hear(frame, When::AsItComes);
        }
    }

    fn read(&mut self, frame: Addressed) -> Option<urf::ax25::codec::Frame> {
        self.figures.frames.hear(self.timing.now);
        frame
            .into_frame(self.ctx.modulus())
            .inspect_err(|e| {
                debug!(
                    port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
                    error = %e, "frame this link cannot read"
                );
            })
            .ok()
    }

    fn hear(&mut self, frame: urf::ax25::codec::Frame, when: When) {
        trace!(
            port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
            control = ?frame.control(), "frame in"
        );
        if asks_for_a_link(frame.control()) {
            self.coming_up = CameUp::Answered;
        }
        self.dispatch(Event::FrameReceived(frame), when);
    }

    fn handle_event(&mut self, event: Event) {
        self.dispatch(event, When::AsItComes);
    }

    /// Core dispatch: drive the link state machine with an event.
    ///
    /// Takes ownership of `self.link` (temporarily replacing with
    /// Disconnected), calls `Link::handle`, processes effects, and
    /// stores the new link state.
    fn dispatch(&mut self, event: Event, when: When) {
        self.forget_acknowledged();
        let link = std::mem::replace(&mut self.link, Link::Disconnected(Disconnected));
        let was_disconnected = matches!(link, Link::Disconnected(_));
        let negotiating =
            matches!(link, Link::XidSent(_) | Link::SabmeTried(_) | Link::SabmeRefused(_));

        trace!(
            port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
            state = %link, event = %event, "dispatching link event"
        );

        let modulus = self.ctx.modulus();
        let (new_link, effects) = link.handle(&mut self.ctx, event);
        self.renumbered(modulus);

        if effects == Effects::EMPTY {
            trace!(
                port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
                state = %new_link, "event had no effect"
            );
        }

        // Track transitions out of Disconnected (new connection).
        // An XID answered starts the wait for its SABM(E) over.
        if matches!(new_link, Link::XidAnswered(_)) {
            self.timing.last_data = Some(self.timing.now);
        }

        if was_disconnected && !matches!(new_link, Link::Disconnected(_)) {
            crate::metrics::record_link_created(&self.port_name);
        }

        if matches!(new_link, Link::AwaitingRelease(_)) {
            self.let_go = true;
        }

        self.link = new_link;
        self.report_asking(&effects, negotiating);
        self.process_effects(effects, when);
        self.follow_master();
        self.reassembles = self.ctx.segments();
    }

    fn take_turn(&mut self) {
        let link = std::mem::replace(&mut self.link, Link::Disconnected(Disconnected));
        let (link, effects) = link.take_turn(&mut self.ctx);
        self.link = link;
        self.process_effects(effects, When::InTurn);
        self.follow_master();
    }

    fn follow_master(&mut self) {
        if !matches!(self.ctx.dama(), Dama::UnderMaster { .. }) {
            self.master = None;
        } else if self.master.is_none() {
            self.master = self.switch.mac(self.key.port).map(|mac| mac.master_speaks());
        }
    }

    fn renumbered(&self, before: Modulus) {
        if self.ctx.modulus() != before {
            self.switch.numbered(&self.key, self.ctx.modulus());
        }
    }

    /// Do what the session asked.
    fn take_data(&mut self, pid: Pid, data: bytes::Bytes, by: Writer) {
        // Accepted here and answered for later: the session is
        // entitled to assume we keep what we take.
        let Some(user) = self.users.get_mut(&by) else {
            return;
        };
        let pid = match by {
            Writer::Client(listed) => listed.into(),
            Writer::Text | Writer::Layer3(_) => pid,
        };
        user.taken += 1;
        if let Some(stream) = &mut user.stream {
            return stream.write(self.timing.now, data);
        }
        let (paclen, user) = (user.paclen, user.number);
        let written = Written { by, user, pid, data, writes: 1, paclen, _slot: None };
        self.queued.waiting.push_back(written);
    }

    fn flush(&mut self, by: Writer) {
        let user = self.users.get_mut(&by);
        user.and_then(|user| user.stream.as_mut()).into_iter().for_each(Stream::flush);
    }

    fn paclen_asked(&self, by: Writer) -> Option<NonZeroU16> {
        self.users.get(&by).and_then(|user| user.paclen)
    }

    fn handle_request(&mut self, request: session::Request, by: Writer) {
        match request {
            session::Request::Data { pid, data } => self.take_data(pid, data, by),
            session::Request::Flush => self.flush(by),
            session::Request::Ax25(tuning) => self.tune(tuning, by),
            session::Request::Reset(resetting) if by == Writer::Text => {
                resetting.answer(self.reset_asked_by(by));
            }
            session::Request::Qualified(_)
            | session::Request::Netrom(_)
            | session::Request::Rose(_)
            | session::Request::Interrupt(_)
            | session::Request::Reset(_) => debug!(
                port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
                ?request, "not AX.25's; dropped"
            ),
            session::Request::Disconnect(_) => {
                debug!(
                    port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
                    ?by, "asked to disconnect"
                );
                self.goes(by);
            }
        }
    }

    fn reset_asked_by(&mut self, by: Writer) -> Result<(), ResetRefused> {
        if self.is_being_ended() {
            return Err(ResetRefused::NotReady);
        }
        let user = self.users.get_mut(&by).filter(|user| user.told_up && !user.leaving);
        user.ok_or(ResetRefused::NotReady)?.starting_over = StartingOver::Asked;
        if self.is_up() {
            self.start_over();
        }
        Ok(())
    }

    fn is_being_ended(&self) -> bool {
        self.ends_as.is_some() || self.quiescing == Quiescing::Asked
    }

    fn start_over(&mut self) {
        self.handle_event(Event::ConnectRequest);
        self.cut_short();
    }

    fn tune(&mut self, tuning: session::Tuning<Setting>, by: Writer) {
        if let session::Ask::Set(setting) = &tuning.ask {
            self.set(setting, by);
            self.report_figures();
        }
        let value = self.value(tuning.ask.name(), by);
        tuning.answer(value);
    }

    fn set(&mut self, setting: &Setting, by: Writer) {
        match setting {
            Setting::Paclen(_) => {
                if let Some(user) = self.users.get_mut(&by) {
                    user.paclen = switch::paclen(std::slice::from_ref(setting));
                }
            }
            Setting::Window(_) => self.hold_at_most(switch::window(std::slice::from_ref(setting))),
            Setting::Idle(idle) => {
                self.timing.kill_timeout = *idle;
                self.timing.last_data = Some(self.timing.now);
            }
            Setting::T2(t2) => {
                let t2 = Setting::T2((*t2).min(self.ctx.params().ack_timeout()));
                self.ctx.ask(|params| switch::tuned(params, std::slice::from_ref(&t2)));
            }
            Setting::N2(_) | Setting::T1(_) | Setting::T3(_) => {
                self.ctx.ask(|params| switch::tuned(params, std::slice::from_ref(setting)));
            }
            Setting::EveryPid(true) if by == Writer::Text => {
                let carries = self.switch.every_pid_of(&self.key);
                if let Some(user) = self.users.remove(&by) {
                    let end = user.end.carrying(carries);
                    self.users.insert(by, User { end, ..user });
                }
            }
            Setting::Stream(true) => self.becomes_a_stream(by),
            Setting::Version(_)
            | Setting::N1(_)
            | Setting::Pid(_)
            | Setting::Compression(_)
            | Setting::EveryPid(_)
            | Setting::Stream(_) => {}
        }
    }

    fn hold_at_most(&mut self, window: Option<Window<127>>) {
        if let Some(window) = window {
            self.link.hold_at_most(&mut self.ctx, window);
        }
    }

    fn value(&self, name: OptionName, by: Writer) -> Option<Setting> {
        let params = self.ctx.params();
        match name {
            OptionName::Paclen => self.paclen_in_force(by).map(Setting::Paclen),
            OptionName::Version => Some(Setting::Version(match self.ctx.modulus() {
                Modulus::Mod8 => ax25::wire::Version::V2_0,
                Modulus::Mod128 => ax25::wire::Version::V2_2,
            })),
            OptionName::Window => {
                Bounded::new(self.link.window(&self.ctx).into()).map(Setting::Window)
            }
            OptionName::N1 => Bounded::new(self.ctx.max_info_len().get().into()).map(Setting::N1),
            OptionName::N2 => ax25::N2::new(params.max_retries()).map(Setting::N2),
            OptionName::T1 => ax25::T1::new(params.ack_timeout()).map(Setting::T1),
            OptionName::T2 => Some(Setting::T2(params.resp_delay())),
            OptionName::T3 => Some(Setting::T3(params.idle_timeout())),
            OptionName::Idle => Some(Setting::Idle(self.timing.kill_timeout)),
            OptionName::Compression => Some(Setting::Compression(self.ctx.compression())),
            OptionName::Pid
            | OptionName::EveryPid
            | OptionName::Stream
            | OptionName::Unspecified => None,
        }
    }

    fn paclen_in_force(&self, by: Writer) -> Option<Bounded<1, 65_535>> {
        Bounded::new(self.held_to_n1(self.paclen_asked(by)).get().into())
    }

    fn held_to_n1(&self, asked: Option<NonZeroU16>) -> NonZeroU16 {
        session::held_to_providers(asked, self.paclen.ceiling()).min(self.ctx.max_info_len())
    }

    fn stream_size(&self, asked: Option<NonZeroU16>) -> NonZeroU16 {
        let range = self.paclen.held_to(self.held_to_n1(asked));
        paclen::effective(self.counts.loss().unwrap_or_default(), self.overhead(), range)
    }

    fn overhead(&self) -> usize {
        framing::overhead(self.ctx.modulus(), self.route.digipeaters())
    }

    fn cut(&self, written: &Written) -> Result<VecDeque<(Pid, Bytes)>, Uncut> {
        let (pid, data) = (written.pid, written.data.clone());
        // Cut to the I-field: segments where the link segments, at v2.2
        // or under a client's PID or for layer 3, plain pieces of text
        // otherwise.
        let longest = self.held_to_n1(written.paclen).get();
        if pid == Pid::NoLayer3 && self.cuts_plainly(written.by) {
            return Ok(data
                .chunks(usize::from(longest))
                .map(|piece| (pid, data.slice_ref(piece)))
                .collect());
        }
        self.segmented(pid, data, longest)
    }

    fn compressed(&mut self, batch: &mut Batch) -> Option<VecDeque<(Pid, Bytes)>> {
        let Batch { first, gathered } = batch;
        if !self.compresses(first.pid) {
            return None;
        }
        let mut asked = self.asked_behind(first);
        let waiting = self.queued.waiting.iter().take_while(|next| next.joins(first));
        let joining = waiting.clone().count();
        let writes: Vec<&Bytes> = std::iter::once(&first.data)
            .chain(waiting.map(|next| &next.data))
            .chain(asked.iter().map_while(session::Asked::text))
            .collect();
        let longest = self.held_to_n1(first.paclen).get().into();
        let window = self.link.window(&self.ctx);
        let cut = self.compression.compress_outbound(first.pid, &writes, longest, window);

        let more = cut.as_ref().map_or(0, |cut| cut.writes - 1);
        let from_waiting = more.min(joining);
        gathered.extend(self.queued.waiting.drain(..from_waiting));
        for (data, slot) in asked.drain(..more - from_waiting).filter_map(session::Asked::into_text)
        {
            gathered.push(Written { data, writes: 1, _slot: slot, ..*first });
            if let Some(user) = self.with_number(first.user) {
                user.taken += 1;
            }
        }
        if let Some(text) = self.users.get(&Writer::Text) {
            text.end.put_back(asked);
        }
        Some(cut?.frames.into())
    }

    fn compresses(&self, pid: Pid) -> bool {
        self.ctx.compression() && pid == Pid::NoLayer3
    }

    fn asked_behind(&self, first: &Written) -> Vec<session::Asked> {
        let mut behind = self.queued.waiting.iter().skip_while(|next| next.joins(first));
        let text = self.users.get(&Writer::Text).filter(|text| {
            text.stream.is_none()
                && (text.number, text.paclen) == (first.user, first.paclen)
                && behind.all(|next| next.user != text.number)
        });
        text.map_or_else(Vec::new, |text| text.end.take_waiting())
    }

    fn cuts_plainly(&self, by: Writer) -> bool {
        by == Writer::Text && (self.ctx.modulus() == Modulus::Mod8 || !self.ctx.segments())
    }

    fn segmented(
        &self,
        pid: Pid,
        data: Bytes,
        longest: u16,
    ) -> Result<VecDeque<(Pid, Bytes)>, Uncut> {
        let n1 = self.ctx.max_info_len().get();
        if self.ctx.segments() {
            let shortest = u16::try_from(SegmentSession::shortest_piece(data.len()));
            let longest = longest.max(shortest.unwrap_or(n1)).min(n1);
            return Ok(self.segments.segment_outbound(pid, &data, longest).map(VecDeque::from)?);
        }
        if data.len() > usize::from(n1) {
            return Err(Uncut::LongerThanN1 { len: data.len(), n1 });
        }
        Ok(VecDeque::from([(pid, data)]))
    }

    fn next_piece(&mut self) -> Option<(Pid, Bytes)> {
        while let Some(mut held) = self.queued.next() {
            if held.pieces.is_empty() {
                held.pieces = self
                    .compressed(&mut held.batch)
                    .unwrap_or_else(|| self.cut_or_dropped(&held.batch.first));
            }
            if let Some(piece) = held.pieces.pop_front() {
                self.queued.held = Some(held);
                return Some(piece);
            }
        }
        None
    }

    fn cut_or_dropped(&self, written: &Written) -> VecDeque<(Pid, Bytes)> {
        self.cut(written).unwrap_or_else(|e| {
            warn!(
                port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
                error = %e, len = written.data.len(), "a write the link cannot cut is dropped"
            );
            crate::metrics::record_frame_dropped("link_cannot_cut");
            VecDeque::new()
        })
    }

    fn report_figures(&mut self) {
        let unacknowledged = if self.is_up() {
            self.link.outstanding().into()
        } else {
            self.figures.sending.unacknowledged
        };
        self.figures.sending = session::Sending {
            round_trip: self.ctx.round_trip(),
            window: self.link.at_once().or(self.figures.sending.window),
            unsent: 0,
            unacknowledged,
            sequence: self.link.sequence(),
        };
        self.figures.link = self.effective_while_up().or(self.figures.link);
        self.figures.call = Some(session::Call::Ax25(self.timers_running()));
        self.give_figures();
    }

    fn timers_running(&self) -> session::Ax25Call {
        let timers = &self.timing.timers;
        let t1 = timers.at(TimerId::T1);
        session::Ax25Call {
            t1,
            t2: timers.at(TimerId::T2),
            t3: timers.at(TimerId::T3),
            idle: self.idle_deadline(),
            tries: session::tries(t1, self.link.tries()),
        }
    }

    fn effective_while_up(&self) -> Option<session::Effective> {
        self.is_up().then(|| self.effective(Writer::Text))
    }

    fn give_figures(&self) {
        for (by, user) in self.users() {
            user.end.report_figures(self.figures_of(by, user));
        }
    }

    fn figures_of(&self, by: Writer, user: &User) -> session::Figures {
        let waiting: usize =
            self.queued.waiting_from(user.number).map(|written| written.writes).sum();
        let unsent = waiting + user.stream.as_ref().map_or(0, Stream::unsent);
        session::Figures {
            taken: user.taken,
            acknowledged: user.acknowledged,
            sending: session::Sending { unsent, ..self.figures.sending },
            paclen: self.paclen_in_force(by),
            effective_packet_size: Bounded::new(self.stream_size(user.paclen).get().into()),
            link: self.figures.link.map(|link| by.carried_by(link)),
            resets: user.resets,
            ..self.figures
        }
    }

    /// Pieces the session wrote that the peer has not taken: those
    /// still held for the transmit window, and those in it that the
    /// peer has not acknowledged.
    ///
    /// A DISC would discard both, so a session's disconnect waits for
    /// this to reach zero.  Nothing new is taken from the session
    /// meanwhile, and the wait is bounded by T1 and N2: a peer that
    /// never acknowledges ends the link as a timeout instead.
    fn owed_to_the_peer(&self) -> usize {
        let unacknowledged: usize = self.queued.sent.iter().map(|sent| sent.pieces).sum();
        self.queued.unsent() + unacknowledged
    }

    fn disconnect_pending(&self) -> bool {
        if self.quiescing != Quiescing::No {
            return true;
        }
        self.has_been_used() && self.users.values().all(User::asked_to_leave)
    }

    fn disconnect_if_sent(&mut self) {
        self.forget_acknowledged();
        self.close_if_sent();
        self.give_up_on_the_leaving();
        if !self.unused() || self.holds_data() {
            return;
        }
        if self.is_up() {
            info!(
                port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
                "nothing uses the link; disconnecting"
            );
        }
        self.handle_event(Event::DisconnectRequest);
    }

    fn close_if_sent(&mut self) {
        if matches!(self.link, Link::AwaitingRelease(_)) {
            return;
        }
        let sent: Vec<Writer> = self
            .users()
            .filter(|(_, user)| user.leaving && !self.owes_data_of(user))
            .map(|(by, _)| by)
            .collect();
        for by in sent {
            if !self.takes_the_link_down(by) {
                self.drop_user(by, session::Closed::Local);
            }
        }
        self.departed.retain(|departed| self.queued.any_from(departed.number));
    }

    fn takes_the_link_down(&self, by: Writer) -> bool {
        !matches!(self.link, Link::Disconnected(_) | Link::Settling(_))
            && self.has_been_used()
            && self.users.keys().all(|&other| other == by)
    }

    fn give_up_on_the_leaving(&mut self) {
        if !self.link.take_polled() || self.disconnect_pending() {
            return;
        }
        let n2 = self.ctx.params().max_retries();
        let leaving: Vec<Writer> =
            self.users().filter(|(_, user)| user.asked_to_leave()).map(|(by, _)| by).collect();
        for by in leaving {
            let Some(user) = self.users.get_mut(&by) else {
                continue;
            };
            if !user.polls_without_progress.run_out(n2) {
                continue;
            }
            info!(
                port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
                ?by, "the peer has acknowledged nothing of a user that is leaving; closing it"
            );
            self.drop_user(by, session::Closed::Timeout);
        }
        self.give_up_on_the_departed(n2);
    }

    fn give_up_on_the_departed(&mut self, n2: u8) {
        let given_up =
            self.departed.extract_if(.., |departed| departed.polls_without_progress.run_out(n2));
        for Departed { by, number, .. } in given_up {
            info!(
                port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
                ?by, "the peer has acknowledged nothing of a user that has gone; dropping the rest"
            );
            self.queued.drop_from(number);
        }
    }

    fn drop_departed(&mut self, by: Writer) {
        for departed in self.departed.extract_if(.., |departed| departed.by == by) {
            self.queued.drop_from(departed.number);
        }
    }

    fn quiesce_if_sent(&mut self) {
        if self.quiescing != Quiescing::WhenSent || self.has_more_to_send() {
            return;
        }
        self.quiescing = Quiescing::Asked;
        if self.finished() {
            return;
        }
        info!(
            port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
            "packetd is stopping; disconnecting"
        );
        self.handle_event(Event::DisconnectRequest);
    }

    fn has_more_to_send(&self) -> bool {
        self.holds_data() || self.users().any(|(_, user)| !user.end.requests().is_empty())
    }

    fn holds_data(&self) -> bool {
        self.owed_to_the_peer() > 0
            || !self.queued.is_empty()
            || self.users().any(|(_, user)| user.holds_a_stream())
    }

    fn forget_acknowledged(&mut self) {
        if self.is_up() {
            for user in self.queued.take_acknowledged(self.link.outstanding().into()) {
                if let Some(polls) = self.polls_without_progress_of(user) {
                    *polls = PollsWithoutProgress::default();
                }
            }
            while let Some(batch) = self.queued.acknowledged() {
                if let Some(user) = self.with_number(batch.user()) {
                    user.acknowledged += batch.writes() as u64;
                }
            }
        }
    }

    fn drop_user(&mut self, by: Writer, why: session::Closed) {
        self.give_figures();
        let why = self.ended_here(why);
        self.stops_reading(by);
        if let Some(user) = self.users.remove(&by) {
            self.queued.drop_from(user.number);
            self.leave_if_finished();
            user.close(why);
        }
    }

    fn stops_reading(&mut self, by: Writer) {
        if by == Writer::Text {
            self.take_the_window();
            self.cut_text_short();
        } else {
            self.leaves_a_unit_under_way(by);
        }
    }

    fn take_the_window(&mut self) {
        while self.untapped.is_empty()
            && let Some((pid, data, effects)) = self.link.take_rx_data(&self.ctx)
        {
            self.process_effects(effects, When::AsItComes);
            self.deliver_last(pid, data);
        }
    }

    fn abort(&mut self, by: Writer) {
        debug!(
            port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
            ?by, "aborted"
        );
        self.drop_what_waits(by);
        self.goes(by);
        self.forget_acknowledged();
        let starts_over = by.aborts_the_link() && self.is_shared() && self.is_up();
        if !starts_over && self.unused() && !self.others_wait_for_the_peer(by) {
            self.handle_event(Event::DisconnectRequest);
        }
        self.drop_user(by, session::Closed::Local);
        if starts_over {
            self.start_over();
        }
    }

    fn drop_what_waits(&mut self, by: Writer) {
        if let Some(user) = self.users.get(&by) {
            self.queued.drop_from(user.number);
        }
        if by.aborts_the_link() {
            self.drop_departed(by);
        }
    }

    fn is_shared(&self) -> bool {
        self.users.len() > 1 || self.owes_data_of_the_departed()
    }

    fn others_wait_for_the_peer(&self, by: Writer) -> bool {
        let mut others = self.users().filter(|&(other, _)| other != by);
        others.any(|(_, user)| self.owes_data_of(user)) || self.owes_data_of_the_departed()
    }

    fn owes_data_of_the_departed(&self) -> bool {
        self.departed.iter().any(|departed| self.queued.any_from(departed.number))
    }

    fn owes_data_of(&self, user: &User) -> bool {
        user.holds_a_stream() || self.queued.any_from(user.number)
    }

    fn discard(&self, received: &session::Received) {
        if let session::Received::Data { data, .. } = received {
            self.switch.discarded().text(data);
        }
    }

    /// Offer what is held to the transmit window, piece by piece.
    ///
    /// The state machine hands data back when its window is full or
    /// the peer is busy.  What comes back stays held, at the front,
    /// and is offered again when the window next opens, because the
    /// session was told we had it.
    fn offer_held(&mut self, when: When) {
        if !matches!(self.link, Link::Connected(_) | Link::TimerRecovery(_)) {
            return;
        }
        while let Some(turn) = self.next_turn(when)
            && self.give_turn(turn, when).is_continue()
        {}
    }

    fn next_turn(&self, when: When) -> Option<Turn> {
        let link = self.link_for_streams(when);
        let is_due =
            |by, user| self.next_cut_of(by, user, link).is_some_and(|due| due <= self.timing.now);
        let streams = self.users().filter(|&(by, user)| is_due(by, user));
        let packets = (!self.queued.is_empty()).then_some(Turn::Packets);
        let ready: Vec<Turn> =
            packets.into_iter().chain(streams.map(|(by, _)| Turn::Stream(by))).collect();
        let next = ready.iter().find(|&&turn| turn > self.queued.last_turn);
        next.or(ready.first()).copied()
    }

    fn give_turn(&mut self, turn: Turn, when: When) -> ControlFlow<()> {
        match turn {
            Turn::Packets => self.offer_piece()?,
            Turn::Stream(by) => self.cut_stream(by, when),
        }
        self.queued.last_turn = turn;
        ControlFlow::Continue(())
    }

    fn offer_piece(&mut self) -> ControlFlow<()> {
        let Some((pid, data)) = self.next_piece() else {
            return ControlFlow::Continue(());
        };
        self.handle_event(Event::DataRequest(pid, data));
        if let Some(refused) = self.queued.refused.take() {
            self.queued.put_back(refused);
            return ControlFlow::Break(());
        }
        self.queued.took_one();
        self.timing.last_data = Some(self.timing.now);
        ControlFlow::Continue(())
    }

    fn link_for_streams(&self, when: When) -> stream::Link {
        let channel_is_ours =
            when == When::InTurn || self.master.is_none() && !self.timing.channel.busy;
        let can_send = self.link.can_send() && !self.queued.is_part_way_through_a_packet();
        if channel_is_ours && can_send { stream::Link::Open } else { stream::Link::Closed }
    }

    fn next_cut(&self) -> Option<Instant> {
        let link = self.link_for_streams(When::AsItComes);
        self.users().filter_map(|(by, user)| self.next_cut_of(by, user, link)).min()
    }

    fn next_cut_of(&self, by: Writer, user: &User, link: stream::Link) -> Option<Instant> {
        if self.queued.holds_of_one_before(by, user.number) {
            return None;
        }
        user.stream.as_ref()?.due_at(self.stream_size(user.paclen).into(), link)
    }

    fn hold_streams_for_t2(&mut self) {
        let t2 = self.ctx.params().resp_delay();
        for stream in self.users.values_mut().filter_map(|user| user.stream.as_mut()) {
            stream.set_hold_limit(t2);
        }
    }

    fn cut_stream(&mut self, by: Writer, when: When) {
        if self.compresses(by.pid()) {
            while let Some(written) = self.next_cut_from(by, when) {
                self.queued.waiting.push_back(written);
            }
            return;
        }
        let Some(first) = self.next_cut_from(by, when) else {
            return;
        };
        self.handle_event(Event::DataRequest(first.pid, first.data.clone()));
        self.queued.sent.push_back(Sent { batch: Batch { first, gathered: vec![] }, pieces: 1 });
        self.timing.last_data = Some(self.timing.now);
    }

    fn next_cut_from(&mut self, by: Writer, when: When) -> Option<Written> {
        let (now, link) = (self.timing.now, self.link_for_streams(when));
        let size = self.stream_size(self.users.get(&by)?.paclen);
        let user = self.users.get_mut(&by)?;
        let frame = user.stream.as_mut()?.cut(now, size.into(), link)?;
        Some(Written::cut_from_a_stream(by, user.number, frame, size))
    }

    fn take_back_streams(&mut self) {
        let again = std::mem::take(&mut self.queued.waiting);
        for written in again.into_iter().rev() {
            let user = self.users.get_mut(&written.by).filter(|user| user.number == written.user);
            match user.and_then(|user| user.stream.as_mut()) {
                Some(stream) => {
                    let Written { data, writes, .. } = written;
                    stream.take_back(self.timing.now, stream::Frame { data, writes });
                }
                None => self.queued.waiting.push_front(written),
            }
        }
    }

    /// Move what the peer sent to whoever it is for.
    ///
    /// Text goes to the session, and only while the session has room
    /// for it: what is left behind stays in the receive window, which
    /// is what fills it, sets `own_busy`, and puts RNR on the wire --
    /// the peer stops talking because the application stopped
    /// listening, which is the whole point of the flow control AX.25
    /// already has.  NET/ROM, ROSE and FlexNet go to their taps the same
    /// way: a tap with no room holds the frame, what is behind it fills the
    /// window, and the peer hears RNR; nothing is lost.  A PID nobody
    /// consumes is dropped and counted.
    fn drain_to_session(&mut self) {
        while self.flush_pending() && self.take_one() {
            if self.text_is_at_a_gap() {
                return self.start_over_at_a_gap();
            }
        }
    }

    fn start_over_at_a_gap(&mut self) {
        info!(
            port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
            "a unit of a ROSE user's was lost; the link starts over"
        );
        self.start_over();
    }

    /// Deliver what an earlier drain could not: a frame a full tap
    /// refused, and text, a loss or a reset the session had no room
    /// for.  False when something still has to wait.
    fn flush_pending(&mut self) -> bool {
        self.flush_taps() && self.flush_unread()
    }

    fn flush_unread(&mut self) -> bool {
        let unread = self.users().filter(|(_, user)| !user.unread.is_empty());
        for by in unread.map(|(by, _)| by).collect::<Vec<_>>() {
            if !self.flush_user(by) && by == Writer::Text {
                return false;
            }
        }
        true
    }

    fn flush_user(&mut self, by: Writer) -> bool {
        while let Some(user) = self.users.get_mut(&by)
            && let Some(received) = user.unread.pop_front()
        {
            match user.end.room() {
                Ok(Some(slot)) => {
                    trace!(
                        port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
                        "delivering to session"
                    );
                    if matches!(received, session::Received::Data { .. }) {
                        self.timing.last_data = Some(self.timing.now);
                    }
                    slot.send(received);
                }
                Ok(None) => {
                    user.unread.push_front(received);
                    return false;
                }
                Err(session::Gone) => self.nobody_reads(&received),
            }
        }
        true
    }

    fn nobody_reads(&self, received: &session::Received) {
        if self.outlasts_text() {
            self.discard(received);
        }
        crate::metrics::record_frame_dropped("no_session");
        debug!(
            port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
            "what the peer sent is dropped: nobody is reading"
        );
    }

    fn taker(&self, pid: Pid) -> Option<Writer> {
        if pid == Pid::NoLayer3 {
            return Some(Writer::Text);
        }
        let listed = || ClientPid::try_from(u8::from(pid)).ok().map(Writer::Client);
        let owner = self.taps.owner_of(pid).filter(|&owner| self.port_runs(owner));
        let place = owner.map(Writer::Layer3).or_else(listed);
        let claimed = place.is_some_and(|by| self.has(by));
        if !claimed && self.text_carries(pid) { Some(Writer::Text) } else { place }
    }

    fn text_carries(&self, pid: Pid) -> bool {
        let text = self.users.get(&Writer::Text);
        text.is_some_and(|text| text.end.carries().check(pid).is_ok())
    }

    /// Take the next frame out of the receive window and hand it to
    /// whoever consumes its PID.  Nothing when the window is empty or
    /// its head must wait for room.
    fn take_one(&mut self) -> bool {
        let Some(head) =
            self.link.connected().and_then(protocol::ax25::state::Connected::next_rx_pid)
        else {
            return false;
        };
        // Text is taken only when the session has room for it.
        // On a link the router uses, text nobody serves is taken
        // and dropped, so what follows it is not held up.
        let has_room = match self.taker(head) {
            Some(Writer::Layer3(owner)) => !self.tap_is_full(owner),
            Some(Writer::Text) => self.takes_text(),
            Some(Writer::Client(_)) | None => true,
        };
        if !has_room {
            return false;
        }
        // In recovery too: that is about the peer answering our
        // poll, and what it sent before is delivered as the model
        // has it (SessionConsumes in TimerRecovery).
        let Some((pid, data, effects)) = self.link.take_rx_data(&self.ctx) else {
            return false;
        };
        // The drain may have cleared the busy condition, in which
        // case these effects hold the RR that says so.
        self.process_effects(effects, When::AsItComes);
        let mut lost = Vec::new();
        let read = self.readable(pid, data, &mut lost);
        self.start_over_or_tell_of(lost);
        let Some((pid, data)) = read else {
            return true;
        };
        if let Some(Writer::Client(_)) | None = self.taker(pid) {
            self.heard_for_a_peer();
            self.ring_if_new(pid);
        }
        self.deliver(pid, data)
    }

    fn start_over_or_tell_of(&mut self, lost: Vec<Lost>) {
        if lost.iter().any(|lost| self.starts_over_at(lost))
            && let Some(text) = self.users.get_mut(&Writer::Text)
        {
            text.starting_over = StartingOver::AtAGap;
        }
        lost.into_iter().for_each(|lost| self.tell_of(lost));
    }

    fn starts_over_at(&self, lost: &Lost) -> bool {
        let text = self.users.get(&Writer::Text);
        self.taker_of(lost.pid) == Some(Writer::Text)
            && text
                .is_some_and(|text| text.end.carries().resets_at_a_gap() && !text.asked_to_leave())
    }

    fn text_is_at_a_gap(&self) -> bool {
        let text = self.users.get(&Writer::Text);
        text.is_some_and(|text| text.starting_over == StartingOver::AtAGap)
    }

    fn deliver(&mut self, pid: Pid, data: Bytes) -> bool {
        match self.taker(pid) {
            Some(Writer::Text) if self.is_flexnet_timing_in_text(&data) => {
                self.tap(Owner::Flexnet, data);
            }
            Some(Writer::Text) => {
                return self.deliver_text(session::Received::Data { pid, data });
            }
            Some(Writer::Layer3(owner)) => self.tap(owner, data),
            Some(Writer::Client(_)) | None => self.pass_to_circuit(pid, data),
        }
        true
    }

    fn is_flexnet_timing_in_text(&self, data: &[u8]) -> bool {
        !self.has(Writer::Text)
            && self.uses(Owner::Flexnet)
            && self.switch.is_relaxed_flexnet_neighbor(&self.key.far_end())
            && matches!(
                Message::parse_under(Rules::Relaxed, data),
                Ok(Message::LinkTime(_) | Message::Probe)
            )
    }

    fn heard_for_a_peer(&mut self) {
        if let Some(heard) = &mut self.timing.held_for_a_peer {
            *heard = self.timing.now;
        }
    }

    fn let_go_of_a_quiet_peer(&mut self) {
        let quiet = self.timing.held_for_a_peer.is_some_and(|heard| {
            self.timing.now.saturating_duration_since(heard) >= crate::neighbor::QUIET
        });
        if !quiet {
            return;
        }
        self.timing.held_for_a_peer = None;
        if self.has_been_used() {
            return;
        }
        info!(
            port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
            "a peer's link quiet for five minutes; disconnecting"
        );
        self.handle_event(Event::DisconnectRequest);
    }

    fn ring_if_new(&mut self, pid: Pid) {
        if let Ok(listed) = ClientPid::try_from(u8::from(pid))
            && !self.has(Writer::Client(listed))
        {
            self.ring(listed);
        }
    }

    fn pass_to_circuit(&mut self, pid: Pid, data: Bytes) {
        let listed = ClientPid::try_from(u8::from(pid)).ok().map(Writer::Client);
        let Some(by) = listed.filter(|&by| self.has(by)) else {
            crate::metrics::record_frame_dropped("no_consumer");
            debug!(
                port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
                ?pid, len = data.len(), "no consumer for this PID"
            );
            return;
        };
        self.timing.last_data = Some(self.timing.now);
        let has_read = self.flush_user(by);
        let Some(user) = self.users.get_mut(&by) else {
            return;
        };
        match user.end.room() {
            Ok(Some(slot)) if has_read => {
                slot.send(session::Received::Data { pid, data });
            }
            Ok(_) => user.drop_one(),
            Err(session::Gone) => crate::metrics::record_frame_dropped("circuit_gone"),
        }
    }

    fn ring(&mut self, pid: ClientPid) {
        if !self.is_up() {
            return;
        }
        let (attachment, session) = session::attach();
        let call = crate::listener::Incoming::Link {
            key: self.key,
            mode: self.mode,
            via: self.route.ahead(),
            modulus: self.ctx.modulus(),
            session,
            rides_link: true,
            pid,
        };
        if self.switch.listeners().offer(call).is_err() {
            return;
        }
        self.join(Writer::Client(pid), attachment, None);
    }

    /// What waits for room already goes first, so this waits behind it.
    /// False when the session has no room and the text waits.
    fn deliver_text(&mut self, received: session::Received) -> bool {
        if self.text_is_at_a_gap() {
            return true;
        }
        if !self.has(Writer::Text) && !self.offer_connection(true) {
            self.nobody_reads(&received);
            return true;
        }
        if let Some(text) = self.users.get_mut(&Writer::Text) {
            text.unread.push_back(received);
        }
        self.flush_user(Writer::Text)
    }

    /// A frame off the wire as the session reads it, or `None` when
    /// there is nothing yet to read.
    ///
    /// Segments are put back together, then what was agreed compressed
    /// is decompressed; a piece of either is not delivered.  What does
    /// not fit what came before is discarded and its loss is added to
    /// `lost`; the frame that cut a unit off is then read as it
    /// would have been (AX.25 2.2 C6.3.2).
    fn readable(&mut self, pid: Pid, data: Bytes, lost: &mut Vec<Lost>) -> Option<(Pid, Bytes)> {
        let (pid, data) = self.reassembled_where_segmenting(pid, data, lost)?;
        self.decompressed(pid, data, lost)
    }

    fn reassembled_where_segmenting(
        &mut self,
        pid: Pid,
        data: Bytes,
        lost: &mut Vec<Lost>,
    ) -> Option<(Pid, Bytes)> {
        if !self.reassembles {
            if pid == Pid::SegmentationFragment && self.taker(pid) != Some(Writer::Text) {
                warn!(
                    port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
                    len = data.len(), option = %ax25::wire::Workaround::SegmentUnnegotiated,
                    "segment dropped: the link has not agreed to segment and the neighbor \
                     does not have the option"
                );
            }
            return Some((pid, data));
        }
        self.reassembled(pid, data, lost)
    }

    /// A frame with its segments put back together, or `None` while
    /// a unit is being put together or when the frame was lost.
    fn reassembled(&mut self, pid: Pid, data: Bytes, lost: &mut Vec<Lost>) -> Option<(Pid, Bytes)> {
        let under_way = self.segments.pid_under_way();
        match self.segments.reassemble_inbound(pid, data) {
            ReassembleResult::Data(pid, data) | ReassembleResult::Reassembled(pid, data) => {
                Some((pid, data))
            }
            ReassembleResult::Accumulating => None,
            ReassembleResult::Error(e) => {
                self.warn_of_a_loss(&e);
                lost.push(Lost { pid: under_way, why: session::Loss::Reassembly });
                None
            }
            ReassembleResult::Abandoned { lost: error, then } => {
                self.warn_of_a_loss(&error);
                lost.push(Lost { pid: under_way, why: session::Loss::Reassembly });
                then
            }
        }
    }

    /// A frame decompressed if it closes a compressed batch, or
    /// `None` while a batch is being put together or when it was lost.
    fn decompressed(
        &mut self,
        pid: Pid,
        data: Bytes,
        lost: &mut Vec<Lost>,
    ) -> Option<(Pid, Bytes)> {
        let under_way = self.compression.pid_under_way();
        match self.compression.decompress_inbound(pid, data) {
            DecompressResult::Data(data) => Some((pid, data)),
            DecompressResult::Decompressed(pid, data) => Some((pid, data)),
            DecompressResult::Accumulating => None,
            DecompressResult::Error(e) => {
                self.warn_of_a_loss(&e);
                lost.push(Lost { pid: under_way, why: loss_of(&e) });
                None
            }
            DecompressResult::Abandoned { lost: error, then } => {
                self.warn_of_a_loss(&error);
                lost.push(Lost { pid: under_way, why: loss_of(&error) });
                Some((pid, then))
            }
        }
    }

    fn warn_of_a_loss(&self, error: &dyn std::fmt::Display) {
        warn!(
            port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
            %error, "what the peer sent cannot be read and is lost"
        );
    }

    /// Hand over what the peer sent before the link went.
    ///
    /// The window it was in is dropped with the state that held it, so
    /// the teardown hands it out and this is the last chance to pass
    /// it on.  The peer was told it arrived, so text the
    /// session has no room for waits for it as any other does, and
    /// the session hears the link is gone after it.
    fn deliver_last(&mut self, pid: Pid, data: Bytes) {
        let mut lost = Vec::new();
        let read = self.readable(pid, data, &mut lost);
        lost.into_iter().for_each(|lost| self.tell_of(lost));
        let Some((pid, data)) = read else {
            return;
        };
        self.deliver(pid, data);
    }

    fn cut_short(&mut self) {
        self.cut_segments_short();
        self.cut_batch_short();
    }

    fn cut_text_short(&mut self) {
        if self.taker_of(self.segments.pid_under_way()) == Some(Writer::Text) {
            self.cut_segments_short();
        }
        if self.taker_of(self.compression.pid_under_way()) == Some(Writer::Text) {
            self.cut_batch_short();
        }
    }

    fn cut_segments_short(&mut self) {
        let under_way = self.segments.pid_under_way();
        if self.segments.is_accumulating() {
            self.segments.reset();
            self.tell_of(Lost { pid: under_way, why: session::Loss::Reassembly });
        }
    }

    fn cut_batch_short(&mut self) {
        let under_way = self.compression.pid_under_way();
        if self.compression.is_accumulating() {
            self.compression.reset();
            self.tell_of(Lost { pid: under_way, why: session::Loss::Interleaved });
        }
    }

    fn leaves_a_unit_under_way(&mut self, by: Writer) {
        let under_way = self.segments.pid_under_way();
        if under_way.is_some() && self.taker_of(under_way) == Some(by) {
            self.tell_of(Lost { pid: under_way, why: session::Loss::Reassembly });
        }
    }

    fn taker_of(&self, under_way: Option<Pid>) -> Option<Writer> {
        match under_way {
            None | Some(Pid::CompressedMore | Pid::CompressedFinal) => Some(Writer::Text),
            Some(pid) => self.taker(pid),
        }
    }

    fn tell_of(&mut self, lost: Lost) {
        let client = self.taker_of(lost.pid).filter(|by| by.is_client());
        if let Some(user) = client.and_then(|by| self.users.get_mut(&by))
            && user.starting_over == StartingOver::No
        {
            user.unread.push_back(session::Received::Lost(lost.why));
        }
    }

    /// The link is up, with the parameters XID settled on: what sits
    /// above the window starts afresh with them.
    fn link_came_up(&mut self, why: session::Reset) {
        let let_go = std::mem::take(&mut self.let_go);
        self.cut_short();
        let mut started_over = if let_go || !self.rose_calls_survive_resets() {
            self.give_rose_a_new_end()
        } else {
            None
        };
        let mut sent_again_for = Vec::new();
        for (by, user) in &mut self.users {
            if by.loses_what_is_on_the_air(let_go) {
                user.start_over(why);
            } else {
                sent_again_for.push(user.number);
            }
        }
        let goes_again = |departed: &&Departed| !departed.by.loses_what_is_on_the_air(let_go);
        let departed = self.departed.iter().filter(goes_again);
        sent_again_for.extend(departed.map(|departed| departed.number));
        self.queued.for_a_new_link(&sent_again_for);
        self.take_back_streams();
        self.report_figures();
        let how = std::mem::replace(&mut self.coming_up, CameUp::Called);
        let via = self.key.far_end();
        for &owner in Owner::VARIANTS {
            if let Some(started_over) = started_over.take_if(|_| owner == Owner::Rose) {
                self.offer_tap(owner, switch::FromLink::StartedOver(started_over));
            } else if self.switch.is_neighbor_of(owner, &via) {
                let how = self.came_up_for(owner, how);
                self.offer_tap(owner, switch::FromLink::Up(self.key, how));
            }
        }
    }

    fn rose_calls_survive_resets(&self) -> bool {
        let mac = self.switch.mac(self.key.port);
        mac.is_some_and(|mac| mac.calls_survive_link_reset(self.key.remote))
    }

    fn give_rose_a_new_end(&mut self) -> Option<switch::StartedOver> {
        self.drop_departed(Writer::Layer3(Owner::Rose));
        let user = self.users.get_mut(&Writer::Layer3(Owner::Rose))?;
        self.queued.drop_from(user.number);
        self.joined += 1;
        user.number = Number(self.joined);
        user.leaving = user.asked_to_leave();
        if !user.told_up || user.leaving {
            return None;
        }
        let (attachment, session) = session::attach();
        let again = User::new(user.number, attachment, None);
        let User { end: ended, .. } = std::mem::replace(user, again);
        Some(switch::StartedOver { key: self.key, ended, session })
    }

    fn came_up_for(&self, owner: Owner, how: CameUp) -> CameUp {
        let user = self.users.get(&Writer::Layer3(owner)).filter(|user| !user.leaving);
        if user.is_some_and(|user| user.told_up) { CameUp::StartedOver } else { how }
    }

    /// Offer the connection to whoever listens for the address the
    /// peer dialled.
    ///
    /// A connection is what is offered, and what an answer takes; what
    /// the client makes of it is its own business.  So it is offered
    /// when the link comes up, not when the first text frame proves
    /// somebody wants text: a caller that waits for a banner, which
    /// is every TNC user, would otherwise wait for ever.
    ///
    /// `ends_it` says whether nobody taking it should end the link.
    /// A link exists at all because something above it was in service
    /// on the station ID dialled: a text service, which is what this
    /// offer goes to, or the network layer on this node's own
    /// callsign, which is how a neighbor's link arrives and has no
    /// text service behind it.  So the offer at connect finds nobody
    /// for a neighbor's link, or where the text service has gone or
    /// filled its backlog since the SABM was answered; in both the
    /// link stays and the first text frame asks again, and it is that
    /// ask which ends a link nothing serves.
    fn offer_connection(&mut self, ends_it: bool) -> bool {
        if !self.is_up() {
            return false;
        }
        let (attachment, session) = session::attach();
        let call = crate::listener::Incoming::Link {
            key: self.key,
            mode: self.mode,
            via: self.route.ahead(),
            modulus: self.ctx.modulus(),
            session,
            rides_link: self.layer3_uses() || self.admitted_for_a_peer(),
            pid: ClientPid::TEXT,
        };
        match self.offer(call) {
            Ok(()) => {
                info!(
                    port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
                    "connection offered"
                );
                self.join(Writer::Text, attachment, None);
                true
            }
            Err(_) if self.outlasts_text() => {
                // The router, ROSE or FlexNet uses this link: it stays, and
                // the text nobody serves is dropped.
                warn!(
                    port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
                    "text arrived and nobody will take a session for it — dropped; the router uses the link"
                );
                false
            }
            Err(_) if ends_it => {
                warn!(
                    port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
                    "text arrived and nobody will take a session for it — disconnecting"
                );
                self.handle_event(Event::DisconnectRequest);
                false
            }
            // Nobody is listening for the address the peer dialled,
            // and what the link is for is not settled yet.
            Err(_) => false,
        }
    }

    fn offer(&self, call: crate::listener::Incoming) -> Result<(), crate::listener::NotTaken> {
        if self.placed_by_us() {
            return Err(crate::listener::NotTaken::Refused);
        }
        self.switch.listeners().offer(call)
    }

    /// Whether text nobody serves is dropped rather than ending the
    /// link: on a link the router uses, the link is worth more than
    /// the text.
    fn outlasts_text(&self) -> bool {
        self.layer3_uses()
            || self.users.keys().any(|by| matches!(by, Writer::Client(_)))
            || self.admitted_for_a_peer()
    }

    fn layer3_uses(&self) -> bool {
        self.awaits_its_user && self.admitted_for_layer3() || self.an_owner_uses()
    }

    fn an_owner_uses(&self) -> bool {
        Owner::VARIANTS.iter().any(|&owner| self.uses(owner))
    }

    fn uses(&self, owner: Owner) -> bool {
        self.users.get(&Writer::Layer3(owner)).is_some_and(|user| !user.leaving)
    }

    /// Whether the router, ROSE or FlexNet uses this link.
    fn has_owner(&self) -> bool {
        Owner::VARIANTS.iter().any(|&owner| self.has(Writer::Layer3(owner)))
    }

    fn has(&self, by: Writer) -> bool {
        self.users.contains_key(&by)
    }

    /// Whether `owner`'s tap can take nothing more now.
    fn tap_is_full(&self, owner: Owner) -> bool {
        self.taps.get(owner).is_some_and(switch::Tap::is_full)
    }

    fn takes_text(&mut self) -> bool {
        if !self.has(Writer::Text) && (self.outlasts_text() || !self.offer_connection(true)) {
            return true;
        }
        let text = self.users.get(&Writer::Text);
        text.is_none_or(|text| !matches!(text.end.room(), Ok(None)))
    }

    /// A frame of `owner`'s to its tap.  The first one off a link the
    /// owner did not place brings the owner its end of the link.
    fn tap(&mut self, owner: Owner, data: Bytes) {
        self.timing.last_data = Some(self.timing.now);
        let session = if self.uses(owner) {
            None
        } else {
            let (attachment, session) = session::attach();
            self.join(Writer::Layer3(owner), attachment, None);
            Some(session)
        };
        let tapped = switch::Tapped { key: self.key, data, session };
        self.offer_tap(owner, switch::FromLink::Frame(tapped));
    }

    fn port_runs(&self, owner: Owner) -> bool {
        self.switch.mac(self.key.port).is_some_and(|mac| mac.runs(owner))
    }

    fn offer_tap(&mut self, owner: Owner, from_link: switch::FromLink) {
        self.untapped.push_back((owner, from_link));
        self.flush_taps();
    }

    /// A frame to its tap: taken, or kept for the next try while the
    /// tap has no room.  Whether the drain may go on.
    fn flush_taps(&mut self) -> bool {
        while let Some((owner, from_link)) = self.untapped.pop_front() {
            let Some(tap) = self.taps.get(owner).filter(|_| self.port_runs(owner)) else {
                if matches!(from_link, switch::FromLink::Frame(_)) {
                    crate::metrics::record_frame_dropped("no_consumer");
                }
                continue;
            };
            match tap.sender().try_send(from_link) {
                Ok(()) => {}
                Err(crossbeam_channel::TrySendError::Full(from_link)) => {
                    self.untapped.push_front((owner, from_link));
                    return false;
                }
                Err(crossbeam_channel::TrySendError::Disconnected(_)) => {
                    crate::metrics::record_frame_dropped("tap_gone");
                    warn!(
                        port = %self.port_name, remote = %self.key.remote,
                        local = %self.key.local,
                        tap = owner.name(), "tap gone; frame lost"
                    );
                }
            }
        }
        true
    }

    fn effective(&self, by: Writer) -> session::Effective {
        let modulus = self.ctx.modulus();
        let n1 = self.ctx.max_info_len().get();
        by.carried_by(session::Effective {
            modulus,
            window: self.link.window(&self.ctx),
            n1,
            paclen: self.held_to_n1(None).get(),
            compression: self.ctx.compression(),
            largest_packet: usize::from(n1),
            segments: self.ctx.segments(),
        })
    }

    fn established(&self, by: Writer) -> session::Established {
        session::Established::Ax25(self.effective(by))
    }

    fn progress(&self, progress: session::Progress) {
        if let Some(text) = self.users.get(&Writer::Text) {
            text.end.progress(progress);
        }
    }

    fn report_asking(&self, effects: &Effects, negotiating: bool) {
        let Some(Attempt { number, of }) = self.link.attempt(&self.ctx) else {
            return;
        };
        if !effects.transmit.iter().any(|frame| asks_for_a_link(frame.control())) {
            return;
        }
        if negotiating && !matches!(self.link, Link::SabmeTried(_)) {
            self.progress(session::Progress::Negotiated(self.effective(Writer::Text)));
        }
        self.progress(session::Progress::Attempt { number, of });
    }

    fn repeated(&self, frame: &Addressed) {
        let ahead = self.route.ahead();
        let by =
            frame.path().hops().filter(|(hop, repeated)| *repeated && ahead.contains(hop)).last();
        if let Some((by, _)) = by
            && self.link.attempt(&self.ctx).is_some()
        {
            self.progress(session::Progress::RepeatedBy(by));
        }
    }

    /// Tell the users of the link it is up, if they have room to
    /// hear it.
    ///
    /// The channel has a slot free when a session is first told, so
    /// Connected has its slot.
    fn tell_up(&mut self) {
        let untold: Vec<Writer> =
            self.users().filter(|(_, user)| !user.told_up).map(|(by, _)| by).collect();
        for by in untold {
            let up = self.established(by);
            let Some(user) = self.users.get_mut(&by) else { continue };
            if user.tell_up(up) == Ok(false) && by == Writer::Text {
                warn!(
                    port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
                    "the session has no room to be told the link is up"
                );
            }
        }
    }

    /// Send a DisconnectRequest through the state machine so DISC
    /// is transmitted before the thread exits.
    fn graceful_shutdown(&mut self) {
        if !matches!(self.link, Link::Disconnected(_)) {
            debug!(
                port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
                "graceful shutdown — sending DisconnectRequest"
            );
            self.handle_event(Event::DisconnectRequest);
        }
        // packetd is taking the link with it, and the session, if
        // one is still attached, hears why.
        self.close_session(session::Closed::DaemonShutdown);
    }

    fn idle_too_long(&self) -> bool {
        self.idle_deadline().is_some_and(|due| due <= self.timing.now)
    }

    /// Kill timer: end what is idle if no user data for `kill_timeout`.
    fn reap_if_idle(&mut self) {
        if !self.idle_too_long() {
            return;
        }
        if self.reaped_when_idle() {
            self.disconnect_as_idle();
        } else {
            self.end_idle_circuits();
        }
    }

    fn disconnect_as_idle(&mut self) {
        info!(
            port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
            "kill timer: disconnecting idle link"
        );
        self.disconnect_as(session::Closed::Idle);
    }

    fn disconnect_as(&mut self, why: session::Closed) {
        self.ends_as = Some(why);
        self.handle_event(Event::DisconnectRequest);
        if matches!(self.link, Link::Disconnected(_) | Link::Settling(_)) {
            self.ends_as = None;
        }
    }

    fn end_idle_circuits(&mut self) {
        info!(
            port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
            "kill timer: ending idle circuits; layer 3 keeps the link"
        );
        let idle: Vec<Writer> = self.clients().map(|(by, _)| by).collect();
        idle.into_iter().for_each(|by| self.drop_user(by, session::Closed::Idle));
    }
}

// ---------------------------------------------------------------------------
// Effects processing
// ---------------------------------------------------------------------------

impl LinkThread {
    /// Effects applied at the step's time, which the round trips they
    /// begin and end are measured from.
    fn process_effects(&mut self, effects: Effects, when: When) {
        if let Some(lesson) = effects.lesson {
            self.switch.remember(self.key.port, self.key.remote, lesson, self.timing.now);
        }
        self.time(effects.round_trip);
        self.put_on_the_air(effects.transmit, when);
        for (timer, change) in effects.timers.each() {
            self.apply_timer(timer, change);
        }

        for indication in effects.indications {
            let is_teardown = indication.is_terminal();
            self.handle_indication(indication);

            // A link settling after a call it gave up keeps the frame
            // lifetime it waits out; its other timers
            // the transition has already stopped.
            if is_teardown && !matches!(self.link, Link::Settling(_)) {
                debug!(
                    port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
                    "link teardown — clearing timers"
                );
                self.timing.timers.clear();
                self.timing.round_trip_began = None;
                self.timing.last_data = None;
                self.compression.reset();
            }
        }
    }

    fn time(&mut self, round_trip: RoundTrip) {
        match round_trip {
            RoundTrip::None => {}
            RoundTrip::Begin => self.timing.round_trip_began = Some(self.timing.now),
            RoundTrip::Discard => self.timing.round_trip_began = None,
            RoundTrip::End { allowance } => {
                if let Some(began) = self.timing.round_trip_began.take() {
                    let round_trip = self.timing.now.saturating_duration_since(began) + allowance;
                    self.ctx.measured(round_trip);
                    trace!(
                        port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
                        ?round_trip, t1 = ?self.ctx.t1(), "round trip"
                    );
                }
            }
        }
    }

    fn put_on_the_air(&mut self, frames: Vec<urf::ax25::codec::Frame>, when: When) {
        let goes_in_turn = when == When::InTurn && self.ctx.dama() != Dama::None;
        let mut next_hop = None;
        let mut turn = dama::Turn::default();
        for mut frame in frames {
            trace!(
                port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
                control = ?frame.control(), "frame out"
            );
            self.route.address(&mut frame);
            next_hop = Some(frame.path().next_hop());
            self.figures.frames.send(rejects(frame.control()));
            let link = Some(self.no_route.told_by.clone());
            let leaving = self.switch.leaving(self.key.port, &frame, self.mode, link);
            let Some((mac, leaving)) = leaving else {
                continue;
            };
            if !goes_in_turn {
                mac.transmit(leaving);
            } else if matches!(frame.control(), ControlField::I { .. }) {
                turn.data.push(leaving);
            } else {
                turn.answer.push(leaving);
            }
        }
        if !turn.is_empty()
            && let Some(mac) = self.switch.mac(self.key.port)
        {
            mac.take_turn(turn);
        }
        self.tally();
        let sent_again = self.link.take_sent_again();
        self.figures.frames.again += sent_again;
        if let Some(next_hop) = next_hop.filter(|_| sent_again > 0) {
            self.switch.sent_again(self.key.port, next_hop, sent_again);
        }
    }

    fn tally(&mut self) {
        let (tally, overhead) = (self.link.take_tally(), self.overhead());
        self.counts.add(tally, overhead);
        if let Some(mac) = self.switch.mac(self.key.port) {
            mac.tally(tally, overhead);
        }
    }

    fn offer_to_a_text_service(&mut self) {
        // The peer opened this, and a text service is what let
        // it: offer the connection now, so that whoever serves
        // the address it dialled can greet the caller without
        // waiting to be spoken to first.  A neighbor's link
        // was admitted by the network layer and waits for its
        // first frame to say whose it is.
        if !self.has(Writer::Text) && self.admitted_by_a_text_service() {
            self.offer_connection(false);
        }
    }

    fn handle_indication(&mut self, ind: Indication) {
        let came_up = match ind {
            // The peer's SABM(E) on a link that was up: the
            // link is up again, from zero.
            Indication::Connect { .. } | Indication::Error { code: ErrorCode::F } => {
                Some(session::Reset::Remote)
            }
            Indication::ConnectConfirm => Some(session::Reset::FrameReject),
            _ => None,
        };
        if let Some(why) = came_up {
            self.link_came_up(why);
        }
        let remote = &self.key.remote;
        let local = &self.key.local;
        match ind {
            Indication::Connect { remote: ref r } => {
                info!(port = %self.port_name, %r, %local, "link connected");
                self.timing.last_data = Some(self.timing.now);
                self.offer_to_a_text_service();
            }
            Indication::ConnectConfirm => {
                info!(port = %self.port_name, %remote, %local, "connection confirmed");
                self.timing.last_data = Some(self.timing.now);
            }
            Indication::Disconnect { remote: ref r } => {
                info!(port = %self.port_name, %r, %local, "link disconnected");
                self.close_session(session::Closed::Normal);
            }
            Indication::ConnectRefused => {
                info!(
                    port = %self.port_name, %remote, %local,
                    "peer asked for v2.2, which this link does not speak — refused"
                );
                self.close_session(session::Closed::Reset);
            }
            Indication::Failed => {
                info!(
                    port = %self.port_name, %remote, %local,
                    "link to be established again before the peer took anything on it — given up"
                );
                self.close_session(session::Closed::FrameReject);
            }
            Indication::NoLink { remote: ref r } => {
                info!(port = %self.port_name, %r, %local, "peer has no link with us");
                self.close_session(session::Closed::NoLink);
            }
            Indication::NoRoute => {
                info!(
                    port = %self.port_name, %remote, %local,
                    "the modem has no route to the station; ending the link"
                );
                self.link_ended_here(session::Closed::NoRoute);
            }
            Indication::MissingFrame { ns, polls } => {
                warn!(
                    port = %self.port_name, %remote, %local, %ns, polls,
                    "the peer has polled this many times and the I frame with this N(S) has \
                     not come; ending the link"
                );
                self.link_ended_here(session::Closed::Timeout);
            }
            Indication::DisconnectConfirm => {
                info!(port = %self.port_name, %remote, %local, "disconnect confirmed");
                self.link_ended_here(session::Closed::Local);
            }
            Indication::Data { pid, data } => {
                self.deliver_last(pid, data);
            }
            Indication::Error { code } => {
                warn!(port = %self.port_name, %remote, %local, %code, "link error");
                self.link_error(code);
            }
            Indication::ReceiveLimitIgnored { octets } => {
                warn!(
                    port = %self.port_name, %remote, %local, octets,
                    "peer's XID names a receive limit below 256 octets; keeping 256"
                );
            }
            Indication::SrejListUnreadable { list } => {
                warn!(
                    port = %self.port_name, %remote, %local, ?list,
                    "peer's SREJ lists frames in octets that cannot be read; sending its N(R)'s frame alone"
                );
            }
            Indication::XidAnsweredOnlyOnTheLink => {
                info!(
                    port = %self.port_name, %remote, %local,
                    "peer left the XID before the link unanswered and answered the one on it; \
                     naming it v22- under peers saves that wait"
                );
            }
            Indication::DataRequestRejected { pid, data } => {
                // The window is full or the peer is busy.  We keep the
                // piece and offer it again when the window opens;
                // offer_held puts it back at the front.
                debug!(
                    port = %self.port_name, %remote, %local,
                    len = data.len(), "transmit window would not take it yet"
                );
                self.queued.refused = Some((pid, data));
            }
        }
        if came_up.is_some() {
            self.tell_up();
            self.drain_to_session();
        }
    }

    fn link_error(&mut self, code: ErrorCode) {
        if let Some(fatal) = code.fatal() {
            match fatal {
                Fatal::RetriesExhausted => self.link_ended_here(session::Closed::Timeout),
                Fatal::NoMachine => self.close_session(session::Closed::LinkFailure),
            }
        }
    }

    fn link_ended_here(&mut self, why: session::Closed) {
        let why = self.ends_as.take().unwrap_or(why);
        self.close_session(self.ended_here(why));
    }

    fn ended_here(&self, why: session::Closed) -> session::Closed {
        match self.quiescing {
            Quiescing::No => why,
            Quiescing::WhenSent | Quiescing::Asked => session::Closed::DaemonShutdown,
        }
    }

    /// Tell the session, and the router, the link is down, once: the
    /// session after what it has not yet read.
    fn close_session(&mut self, why: session::Closed) {
        self.coming_up = CameUp::Called;
        self.report_figures();
        self.figures = session::Figures::default();
        self.cut_short();
        let users = std::mem::take(&mut self.users);
        self.awaits_its_user = true;
        self.leave_if_finished();
        for user in users.into_values() {
            user.close(why);
        }
        // Nothing left to send it to.
        self.queued.drop_all();
        self.departed.clear();
    }
}

// ---------------------------------------------------------------------------
// Timer management
// ---------------------------------------------------------------------------

impl LinkThread {
    fn apply_timer(&mut self, id: TimerId, change: TimerChange) {
        match change {
            // A timer has one deadline: starting one that runs sets
            // it, which is what starting it over is too.
            TimerChange::Start(dur) => {
                debug!(
                    port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
                    timer = %id, duration_ms = dur.as_millis(), "timer start"
                );
                self.timing.timers.set(id, self.timing.now + dur);
            }
            TimerChange::Stop => {
                debug!(
                    port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
                    timer = %id, "timer stop"
                );
                self.timing.timers.cancel(id);
            }
        }
    }

    /// The timers that do not run out now.  T1 is paused while the
    /// channel is busy: it stays due, and is pushed back by the pause.
    fn held(&self) -> &'static [TimerId] {
        if self.timing.channel.busy { &[TimerId::T1] } else { &[] }
    }

    fn fire_expired_timers(&mut self) {
        while let Some(timer_id) = self.timing.timers.take_due(self.timing.now, self.held()) {
            crate::metrics::record_timer_fire(&self.port_name, timer_id);
            debug!(
                port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
                timer = %timer_id, "timer fired"
            );
            let event = match timer_id {
                TimerId::T1 => Event::T1Expired,
                TimerId::T2 => Event::T2Expired,
                TimerId::T3 => Event::T3Expired,
                TimerId::Lifetime => Event::LifetimeExpired,
            };
            self.handle_event(event);
        }
    }
}

#[cfg(test)]
mod tests;

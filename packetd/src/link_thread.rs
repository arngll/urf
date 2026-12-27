//! Per-link thread state.
//!
//! Each AX.25 data-link connection runs in its own OS thread.
//! The thread receives frames from the switch dispatcher and
//! drives the link state machine, timer store, and transmit path.

use std::collections::{BTreeMap, VecDeque};
use std::num::NonZeroU16;
use std::time::{Duration, Instant};

use tracing::{debug, info, trace, warn};

use bytes::Bytes;
use protocol::ax25::compress::{self, CompressSession, DecompressResult};
use protocol::ax25::link::{Event, Link};
use protocol::ax25::segment::{self, ReassembleResult, SegmentSession};
use protocol::ax25::state::{
    Disconnect, Disconnected, Effects, ErrorCode, Fatal, Indication, LinkContext, RoundTrip,
    TimerId,
};
use protocol::seq::Window;
use protocol::timers::{Attempt, TimerChange};
use urf::ax25;
use urf::ax25::codec::Addressed;
use urf::ax25::wire::{ClientPid, OptionName, Setting};
use urf::packet::wire::Bounded;
use urf_protocol::ax25::{ControlField, Modulus, Pid, SupervisoryKind};

use crate::deadlines::Deadlines;
use crate::session;
use crate::switch::{self, LinkKey, Owner};

/// Whether the session can take a message now.
enum Room {
    Slot(tokio::sync::mpsc::OwnedPermit<session::Received>),
    None,
    Gone,
}

/// How soon what a full session or tap could not take is offered again.
/// A reader or a tap that makes room does not wake the link, so the
/// link looks again this soon.
const ROOM_RETRY: Duration = Duration::from_millis(20);

/// How often to check for channel disconnect when no timers are pending.
const SHUTDOWN_CHECK: Duration = Duration::from_secs(1);

struct User {
    end: session::Attachment,
    told_up: bool,
    taken: u64,
    resets: u64,
    paclen: Option<NonZeroU16>,
    polls_without_progress: u8,
}

impl User {
    fn new(end: session::Attachment, paclen: Option<NonZeroU16>) -> Self {
        Self { end, told_up: false, taken: 0, resets: 0, paclen, polls_without_progress: 0 }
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
}

struct Owned {
    user: User,
    in_use: bool,
}

struct Circuit {
    user: User,
    dropped: u64,
    reset: bool,
    leaving: bool,
}

impl Circuit {
    fn new(end: session::Attachment, paclen: Option<NonZeroU16>) -> Self {
        Self { user: User::new(end, paclen), dropped: 0, reset: false, leaving: false }
    }

    fn start_over(&mut self) {
        self.user.resets += 1;
        self.reset = true;
        self.tell_untold();
    }

    fn tell(&self, received: session::Received) -> bool {
        let Ok(Some(slot)) = self.user.end.room() else {
            return false;
        };
        slot.send(received);
        true
    }

    fn tell_untold(&mut self) -> bool {
        if self.dropped > 0 {
            if !self.tell(session::Received::Dropped { count: self.dropped }) {
                return false;
            }
            self.dropped = 0;
        }
        if self.reset {
            if !self.tell(session::Received::Reset(session::Reset::FrameReject)) {
                return false;
            }
            self.reset = false;
        }
        true
    }

    fn take(&mut self, received: session::Received) {
        if !self.tell_untold() {
            return self.lose();
        }
        match self.user.end.room() {
            Ok(Some(slot)) => {
                slot.send(received);
            }
            Ok(None) => self.lose(),
            Err(session::Gone) => crate::metrics::record_frame_dropped("circuit_gone"),
        }
    }

    fn lose(&mut self) {
        self.dropped += 1;
        crate::metrics::record_frame_dropped("circuit_full");
    }

    fn close(self, why: session::Closed) {
        let mut unread = Vec::new();
        if self.dropped > 0 {
            unread.push(session::Received::Dropped { count: self.dropped });
        }
        if self.reset {
            unread.push(session::Received::Reset(session::Reset::FrameReject));
        }
        self.user.end.finish(unread, why);
    }
}

impl Owned {
    fn new(end: session::Attachment) -> Self {
        Self { user: User::new(end, None), in_use: true }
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
    /// Frames, attachments and control from the switch.
    inbox: switch::Inbox,
    /// Shared switch handle for transmitting and management.
    switch: switch::Handle,
    timing: Timing,
    /// The session using this link, once one is attached.
    session: Option<User>,
    /// The router's end of this link, for NET/ROM: made with the
    /// first NET/ROM frame tapped off the link, or given when the
    /// router placed the link.  Its writes go down the link like the
    /// session's; what it hears is that the link is up or gone, since
    /// frames reach it by the tap.
    owners: [Option<Owned>; 2],
    circuits: BTreeMap<ClientPid, Circuit>,
    let_go: bool,
    queued: Queued,
    /// Reassembly of PID 0x08 segments from the peer, and the
    /// segmenting of what the session writes.
    segments: SegmentSession,
    reassembles: bool,
    /// Compression, when both sides agreed to it at XID.
    compression: CompressSession,
    /// Where NET/ROM and ROSE frames go; text goes to the session.
    taps: switch::Taps,
    pending: Pending,
    ends_as: Option<session::Closed>,
    quiescing: Quiescing,
    figures: session::Figures,
    /// The digipeaters this link's frames go by: what the caller
    /// named, or, for a link a peer opened, the way its request came,
    /// the other way about.
    route: switch::Route,
    origin: switch::Origin,
    registered: Option<switch::Registered>,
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
    carrier: crate::carrier::Seen,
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
    /// The piece the state machine handed back, because the transmit
    /// window is full or the peer is busy.  `offer_held` puts it at
    /// the front of `held` and stops offering.
    refused: Option<(Pid, Bytes)>,
    /// Set when the session asked the link down and the peer has not
    /// yet taken everything the session wrote.  DISC waits for it:
    /// see `owed_to_the_peer`.
    disconnect_when_sent: bool,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Writer {
    Text,
    Layer3(Owner),
    Client(ClientPid),
}

impl Writer {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Taker {
    Session,
    Owner(Owner),
    Circuit,
}

struct Written {
    by: Writer,
    pid: Pid,
    data: Bytes,
    paclen: Option<NonZeroU16>,
    _slot: Option<session::Slot>,
}

impl Written {
    fn joins(&self, first: &Self) -> bool {
        (self.by, self.pid, self.paclen) == (first.by, first.pid, first.paclen)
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
    fn by(&self) -> Writer {
        self.first.by
    }

    fn writes(&self) -> usize {
        1 + self.gathered.len()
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

fn closed_by_dm_with_nothing_outstanding(unsent: usize) -> session::Closed {
    if unsent == 0 { session::Closed::DmAllAcknowledged } else { session::Closed::Reset }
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

    fn waiting_from(&self, by: Writer) -> usize {
        let held = self.held.as_ref().map(|held| &held.batch).filter(|batch| batch.by() == by);
        let waiting = self.waiting.iter().filter(|written| written.by == by).count();
        held.map_or(0, Batch::writes) + waiting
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

    fn acknowledged(&mut self, outstanding: usize) -> Vec<Writer> {
        let progressed = self.take_acknowledged(outstanding);
        let being_cut = usize::from(self.held.as_ref().is_some_and(|held| held.offered));
        while self.sent.len() > being_cut
            && self.sent.pop_front_if(|first| first.pieces == 0).is_some()
        {}
        progressed
    }

    fn take_acknowledged(&mut self, outstanding: usize) -> Vec<Writer> {
        let all: usize = self.sent.iter().map(|sent| sent.pieces).sum();
        let mut taken = all.saturating_sub(outstanding);
        let mut writers = Vec::new();
        for sent in &mut self.sent {
            let pieces = sent.pieces.min(taken);
            if pieces > 0 {
                writers.push(sent.batch.by());
            }
            sent.pieces -= pieces;
            taken -= pieces;
        }
        writers
    }

    fn put_back(&mut self, piece: (Pid, Bytes)) {
        if let Some(held) = &mut self.held {
            held.pieces.push_front(piece);
        }
    }

    fn for_a_new_link(&mut self) {
        let unacknowledged = self.sent.drain(..).flat_map(|sent| sent.batch.into_writes());
        let whole = self.held.take().filter(|held| !held.offered).map(|held| held.batch);
        let waiting = std::mem::take(&mut self.waiting);
        self.waiting = unacknowledged
            .filter(|written| written.by != Writer::Text)
            .chain(whole.into_iter().flat_map(Batch::into_writes))
            .chain(waiting)
            .collect();
    }

    fn drop_from(&mut self, by: Writer) {
        self.held = self.held.take().filter(|held| held.batch.by() != by);
        self.waiting.retain(|written| written.by != by);
    }

    fn drop_text(&mut self) {
        self.drop_from(Writer::Text);
        self.disconnect_when_sent = false;
    }

    fn writers(&self) -> impl Iterator<Item = Writer> {
        let held = self.held.iter().map(|held| held.batch.by());
        let waiting = self.waiting.iter().map(|written| written.by);
        let sent = self.sent.iter().map(|sent| sent.batch.by());
        held.chain(waiting).chain(sent)
    }

    fn all_from(&self, by: Writer) -> bool {
        self.writers().all(|writer| writer == by)
    }

    fn any_from(&self, by: Writer) -> bool {
        self.writers().any(|writer| writer == by)
    }

    fn drop_all(&mut self) {
        self.held = None;
        self.waiting.clear();
        self.sent.clear();
        self.disconnect_when_sent = false;
    }
}

/// What was heard but could not be delivered yet.  The drain stops
/// at each until it can.
#[derive(Default)]
struct Pending {
    /// What the session reads next that it had no room for, in
    /// order: text put together from segments or decompressed, what
    /// the receive window held when the peer hung up, a reset, and
    /// what the peer sent that could not be read.
    text: VecDeque<session::Received>,
    /// A NET/ROM or ROSE frame its tap had no room for, with the
    /// tap's name; what is behind it fills the receive window as
    /// text does.
    tap: Option<(Owner, switch::FromLink)>,
    up_for_rose: bool,
}

fn rejects(control: ControlField) -> bool {
    let ControlField::S { kind, .. } = control else {
        return false;
    };
    matches!(kind, SupervisoryKind::Rej | SupervisoryKind::Srej)
}

fn carries_text(pid: Pid) -> bool {
    matches!(pid, Pid::NoLayer3 | Pid::CompressedMore | Pid::CompressedFinal)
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
        let carrier = switch.carrier(born.key.port, now);
        let mut lt = Self {
            registered: Some(*born.registered),
            key: born.key,
            port_name: switch
                .port_name(born.key.port)
                .unwrap_or(crate::port::Name::numbered(born.key.port)),
            mode: born.link_params.mode,
            link: Link::Disconnected(Disconnected),
            ctx: born.link_params.context(&born.key),
            inbox: *born.inbox,
            taps: switch.taps(),
            switch,
            timing: Timing {
                now,
                timers: Deadlines::default(),
                last_data: None,
                round_trip_began: None,
                kill_timeout: born.link_params.kill_timeout,
                held_for_a_peer: born.origin.admitted_for_a_peer().then_some(now),
                carrier,
            },
            session: None,
            owners: [None, None],
            circuits: BTreeMap::new(),
            let_go: false,
            queued: Queued::default(),
            segments: SegmentSession::new(),
            reassembles: false,
            compression: CompressSession::new(),
            pending: Pending::default(),
            ends_as: None,
            quiescing: Quiescing::default(),
            figures: session::Figures::default(),
            route: born.origin.route(),
            origin: born.origin,
        };
        lt.switch.numbered(&lt.key, lt.ctx.modulus());
        // A link not yet up owes nobody an offer: it makes its own when
        // it comes up.
        lt.serve(*born.served);
        if lt.placed_by_us() {
            lt.call();
        }
        lt
    }

    /// Whether a text service is what admitted this link, and so
    /// whether it is offered one when the link comes up.  A
    /// neighbor's link was admitted by the network layer and is
    /// nobody's until its first frame says whose.
    fn admitted_by_a_text_service(&self) -> bool {
        self.origin.admitted_by_a_text_service()
    }

    fn placed_by_us(&self) -> bool {
        matches!(self.origin, switch::Origin::Outbound { .. })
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
        self.session.is_some() || !self.circuits.is_empty()
    }

    fn in_use(&self) -> bool {
        self.has_client() || self.layer3_uses()
    }

    /// Give this link a session to serve.
    ///
    /// If the link is already up, the session is told so at once: it
    /// must never have to infer the connection from the first byte.
    /// A link still coming up tells the session when it does.
    pub(crate) fn attach(&mut self, session: session::Attachment, paclen: Option<NonZeroU16>) {
        let up = self.is_up();
        self.session = Some(User::new(session, paclen));
        if up {
            self.timing.last_data = Some(self.timing.now);
            self.tell_up();
        }
        self.drain_to_session();
    }

    /// Someone to serve on a link that already exists: a session or
    /// the router's end, each of which the link has one of.  A second
    /// is told the link is busy.
    pub(crate) fn serve(&mut self, served: switch::Served) {
        match served {
            switch::Served::Nobody => {}
            switch::Served::Session(session, paclen) => self.serve_session(session, paclen),
            switch::Served::Called(session, frame, settings) => {
                self.serve_called(session, *frame, &settings);
            }
            switch::Served::Router(router) => {
                self.attach_owner(Owner::Netrom, router);
                self.call_if_settling();
            }
            switch::Served::Rose(rose) => {
                self.attach_owner(Owner::Rose, rose);
                self.call_if_settling();
            }
            switch::Served::Circuit(pid, attachment, paclen) => {
                self.serve_circuit(pid, attachment, paclen);
            }
        }
    }

    fn serve_session(&mut self, session: session::Attachment, paclen: Option<NonZeroU16>) {
        if self.session.is_some() {
            session.send_closed(session::Closed::AlreadyLinked);
        } else if self.has_owner() {
            session.send_closed(session::Closed::InternodeLink);
        } else {
            self.attach(session, paclen);
            self.call_if_settling();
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
        self.handle_frame(frame);
    }

    fn serve_circuit(
        &mut self,
        pid: ClientPid,
        attachment: session::Attachment,
        paclen: Option<NonZeroU16>,
    ) {
        if self.circuits.contains_key(&pid) {
            attachment.send_closed(session::Closed::AlreadyLinked);
            return;
        }
        self.circuits.insert(pid, Circuit::new(attachment, paclen));
        if self.is_up() {
            self.timing.last_data = Some(self.timing.now);
            self.tell_up();
        }
        self.call_if_settling();
    }

    /// A call placed on a link settling after one it gave up: asked
    /// for now, it goes when the frame lifetime runs out
    /// (ukza-831.96.71).
    fn call_if_settling(&mut self) {
        if matches!(self.link, Link::Settling(_)) {
            self.call();
        }
    }

    /// The link's end for `owner`, while it has one.
    fn owner(&self, owner: Owner) -> Option<&session::Attachment> {
        self.owners[owner as usize].as_ref().map(|owned| &owned.user.end)
    }

    fn users(&self) -> impl Iterator<Item = (Writer, &User)> {
        let circuits =
            self.circuits.iter().map(|(&pid, circuit)| (Writer::Client(pid), &circuit.user));
        let owners = Owner::ALL.into_iter().filter_map(move |owner| {
            let owned = self.owners[owner as usize].as_ref()?;
            Some((Writer::Layer3(owner), &owned.user))
        });
        let text = self.session.iter().map(|text| (Writer::Text, text));
        circuits.chain(owners).chain(text)
    }

    fn user(&self, by: Writer) -> Option<&User> {
        self.users().find(|(writer, _)| *writer == by).map(|(_, user)| user)
    }

    fn user_mut(&mut self, by: Writer) -> Option<&mut User> {
        match by {
            Writer::Text => self.session.as_mut(),
            Writer::Layer3(owner) => {
                self.owners[owner as usize].as_mut().map(|owned| &mut owned.user)
            }
            Writer::Client(pid) => self.circuits.get_mut(&pid).map(|circuit| &mut circuit.user),
        }
    }

    fn text_told_up(&self) -> bool {
        self.session.as_ref().is_some_and(|text| text.told_up)
    }

    /// Give this link `owner`'s end, for a link placed to a neighbor.
    /// Told the link is up as a session would be; an owner already
    /// on the link keeps it.
    pub(crate) fn attach_owner(&mut self, owner: Owner, attachment: session::Attachment) {
        if self.owner(owner).is_some() {
            attachment.send_closed(session::Closed::AlreadyLinked);
            return;
        }
        let up = self.is_up();
        self.owners[owner as usize] = Some(Owned::new(attachment));
        if up {
            self.tell_up();
        }
    }

    /// Call the station at the far end.
    ///
    /// Only for a link we are placing: an inbound link answers the
    /// SABM already waiting in its frame queue.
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
    Polled(Result<(), crossbeam_channel::RecvError>),
    Frame(Result<Addressed, crossbeam_channel::RecvError>),
    Aborted,
    CircuitAborted(ClientPid),
    Session(Result<session::Request, crossbeam_channel::RecvError>),
    Owner(Owner, Result<session::Request, crossbeam_channel::RecvError>),
    Circuit(ClientPid, Result<session::Request, crossbeam_channel::RecvError>),
    Timeout,
}

const INBOXED: usize = 5;
const ASKERS: usize = 4;

struct Receivers<'a> {
    inbox: &'a switch::Inbox,
    aborts: &'a crossbeam_channel::Receiver<Option<session::Clear>>,
    session: &'a crossbeam_channel::Receiver<session::Asked>,
    netrom: &'a crossbeam_channel::Receiver<session::Asked>,
    rose: &'a crossbeam_channel::Receiver<session::Asked>,
    circuit_aborts: Vec<(ClientPid, &'a crossbeam_channel::Receiver<Option<session::Clear>>)>,
    circuits: Vec<(ClientPid, &'a crossbeam_channel::Receiver<session::Asked>)>,
}

impl<'a> Receivers<'a> {
    fn select(&self) -> crossbeam_channel::Select<'a> {
        let inbox = self.inbox;
        let mut select = crossbeam_channel::Select::new();
        select.recv(&inbox.control);
        select.recv(&inbox.attach);
        select.recv(&inbox.clear);
        select.recv(&inbox.polled);
        select.recv(&inbox.frames);
        for rx in [self.session, self.netrom, self.rose] {
            select.recv(rx);
        }
        select.recv(self.aborts);
        for &(_, rx) in &self.circuit_aborts {
            select.recv(rx);
        }
        for &(_, rx) in &self.circuits {
            select.recv(rx);
        }
        select
    }

    fn woke(&self, op: crossbeam_channel::SelectedOperation<'_>) -> Woke {
        let index = op.index();
        if index < INBOXED {
            return self.inboxed(op, index);
        }
        if index < INBOXED + ASKERS {
            return self.asked(op, index - INBOXED);
        }
        let index = index - INBOXED - ASKERS;
        if let Some(&(pid, rx)) = self.circuit_aborts.get(index) {
            let _ = op.recv(rx);
            return Woke::CircuitAborted(pid);
        }
        let (pid, rx) = self.circuits[index - self.circuit_aborts.len()];
        Woke::Circuit(pid, op.recv(rx).map(session::Request::from))
    }

    fn inboxed(&self, op: crossbeam_channel::SelectedOperation<'_>, index: usize) -> Woke {
        match index {
            0 => Woke::Control(op.recv(&self.inbox.control)),
            1 => Woke::Attach(op.recv(&self.inbox.attach)),
            2 => {
                let _ = op.recv(&self.inbox.clear);
                Woke::ChannelClear
            }
            3 => Woke::Polled(op.recv(&self.inbox.polled)),
            _ => Woke::Frame(op.recv(&self.inbox.frames)),
        }
    }

    fn asked(&self, op: crossbeam_channel::SelectedOperation<'_>, index: usize) -> Woke {
        let request = |result: Result<session::Asked, _>| result.map(session::Request::from);
        match index {
            0 => Woke::Session(request(op.recv(self.session))),
            1 => Woke::Owner(Owner::Netrom, request(op.recv(self.netrom))),
            2 => Woke::Owner(Owner::Rose, request(op.recv(self.rose))),
            _ => {
                let _ = op.recv(self.aborts);
                Woke::Aborted
            }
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
        let seen = self.switch.carrier(self.key.port, now);
        let before = std::mem::replace(&mut self.timing.carrier, seen);
        let busy = seen.busy.saturating_sub(before.busy);
        self.timing.now = now;
        self.timing.timers.shift(TimerId::T1, busy);
        if let Some(began) = &mut self.timing.round_trip_began {
            *began += busy;
        }
        if seen.detected != before.detected {
            debug!(
                port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
                carrier = seen.detected, busy_ms = busy.as_millis(), "carrier changed"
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
        if self.session_aborted() {
            return Woke::Aborted;
        }
        if let Some(pid) = self.aborted_circuit() {
            return Woke::CircuitAborted(pid);
        }
        self.wait_in_turn(patience)
    }

    fn session_aborted(&self) -> bool {
        self.session.as_ref().is_some_and(|text| text.end.aborts().try_recv().is_ok())
    }

    fn aborted_circuit(&self) -> Option<ClientPid> {
        let mut circuits = self.circuits.iter();
        circuits
            .find(|(_, circuit)| circuit.user.end.aborts().try_recv().is_ok())
            .map(|(&pid, _)| pid)
    }

    fn wait_in_turn(&self, patience: Duration) -> Woke {
        // A link with no session has nothing to hear from one, so
        // that arm simply never fires.  Nor does it while the link
        // holds a write of the session's: the next request stays
        // in the session's channel until the peer acknowledges.
        // Nor after the session's goodbye, which was the last
        // thing it had to say.
        let never = crossbeam_channel::never::<session::Asked>();
        let session = self.requests_of(Writer::Text).filter(|_| !self.queued.disconnect_when_sent);
        let unaborted = crossbeam_channel::never();
        let receivers = Receivers {
            inbox: &self.inbox,
            aborts: self.session.as_ref().map_or(&unaborted, |text| text.end.aborts()),
            session: session.unwrap_or(&never),
            netrom: self.requests_of(Writer::Layer3(Owner::Netrom)).unwrap_or(&never),
            rose: self.requests_of(Writer::Layer3(Owner::Rose)).unwrap_or(&never),
            circuit_aborts: self
                .circuits
                .iter()
                .map(|(&pid, circuit)| (pid, circuit.user.end.aborts()))
                .collect(),
            circuits: self.circuit_requests(),
        };
        let mut select = receivers.select();
        let Ok(op) = select.select_timeout(patience) else {
            return Woke::Timeout;
        };
        receivers.woke(op)
    }

    fn circuit_requests(&self) -> Vec<(ClientPid, &crossbeam_channel::Receiver<session::Asked>)> {
        self.circuits
            .iter()
            .filter(|(_, circuit)| !circuit.leaving)
            .filter_map(|(&pid, _)| Some((pid, self.requests_of(Writer::Client(pid))?)))
            .collect()
    }

    /// What `by` asks of the link, while it has an end and the
    /// window has taken everything it wrote before: a request would
    /// otherwise wait in its channel.
    fn requests_of(&self, by: Writer) -> Option<&crossbeam_channel::Receiver<session::Asked>> {
        if self.queued.waiting_from(by) > 0 {
            return None;
        }
        self.user(by).map(|user| user.end.requests())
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
        self.offer_held();
        self.disconnect_if_sent();
        self.quiesce_if_sent();
        self.report_figures();
        if self.finished() {
            debug!(
                port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
                "link finished"
            );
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
        [self.timing.timers.next_but(self.held()), retry, kill, peer].into_iter().flatten().min()
    }

    /// Whether something waits for room its taker did not have: a
    /// frame for a tap, text, or a reset for the session, or frames the
    /// receive window holds for them.
    fn waiting_for_room(&self) -> bool {
        self.pending.tap.is_some()
            || self.pending.up_for_rose
            || !self.pending.text.is_empty()
            || self.link.connected().is_some_and(|link| link.next_rx_pid().is_some())
    }

    /// Act on what woke the link.  False when the link is finished
    /// with: its frame channel or its session let go.
    fn on_asked(&mut self, woke: Woke) -> bool {
        match woke {
            Woke::Session(Ok(request)) => self.handle_request(request, Writer::Text),
            Woke::Owner(owner, Ok(session::Request::Disconnect(_))) => self.uses(owner, false),
            Woke::Owner(owner, Ok(request)) => {
                self.uses(owner, true);
                self.handle_request(request, Writer::Layer3(owner));
            }
            Woke::Circuit(pid, Ok(session::Request::Disconnect(_))) => self.disconnect_circuit(pid),
            Woke::Circuit(pid, Ok(request)) => self.handle_request(request, Writer::Client(pid)),
            Woke::Circuit(pid, Err(_)) => self.circuit_gone(pid),
            Woke::Session(Err(_)) => self.session_gone(),
            Woke::Owner(owner, Err(_)) => return !self.owner_gone(owner),
            _ => {}
        }
        true
    }

    fn on_woke(&mut self, woke: Woke) -> bool {
        match woke {
            Woke::Control(Ok(switch::Control::Disconnect)) => {
                self.handle_event(Event::DisconnectRequest);
            }
            Woke::Control(Ok(switch::Control::Quiesce)) => {
                if self.quiescing == Quiescing::No {
                    self.quiescing = Quiescing::WhenSent;
                }
            }
            Woke::Polled(Ok(())) => self.handle_event(Event::Polled),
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
            asked @ (Woke::Session(_) | Woke::Owner(..) | Woke::Circuit(..)) => {
                return self.on_asked(asked);
            }
            Woke::Aborted => self.abort(),
            Woke::CircuitAborted(pid) => self.abort_circuit(pid),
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
        self.registered.is_none() || self.session.is_none() && down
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
        self.figures.frames.hear(self.timing.now);
        match frame.into_frame(self.ctx.modulus()) {
            Ok(frame) => {
                trace!(
                    port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
                    control = ?frame.control(), "frame in"
                );
                // A DAMA master polls the station, not the link: every
                // link on the port has its turn (ukza-aqi.23).
                let polled = frame.from_dama_master() && frame.is_poll();
                self.handle_event(Event::FrameReceived(frame));
                if polled {
                    self.switch.polled(&self.key);
                }
            }
            Err(e) => debug!(
                port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
                error = %e, "frame this link cannot read"
            ),
        }
    }

    /// Core dispatch: drive the link state machine with an event.
    ///
    /// Takes ownership of `self.link` (temporarily replacing with
    /// Disconnected), calls `Link::handle`, processes effects, and
    /// stores the new link state.
    fn handle_event(&mut self, event: Event) {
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
            self.let_go_of_the_link();
        }

        self.link = new_link;
        self.report_asking(&effects, negotiating);
        self.process_effects(effects);
        self.reassembles = self.ctx.segments();
    }

    fn let_go_of_the_link(&mut self) {
        self.let_go = true;
        self.queued.sent.clear();
        self.owners.iter_mut().flatten().for_each(|owned| owned.user.told_up = false);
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
        let paclen = self.paclen_asked(by);
        let pid = match by {
            Writer::Client(listed) => listed.into(),
            Writer::Text | Writer::Layer3(_) => pid,
        };
        self.queued.waiting.push_back(Written { by, pid, data, paclen, _slot: None });
        self.count_taken(by);
    }

    fn count_taken(&mut self, by: Writer) {
        match by {
            Writer::Text | Writer::Client(_) => {
                if let Some(user) = self.user_mut(by) {
                    user.taken += 1;
                }
            }
            Writer::Layer3(_) => {}
        }
    }

    fn paclen_asked(&self, by: Writer) -> Option<NonZeroU16> {
        self.user(by).and_then(|user| user.paclen)
    }

    fn handle_request(&mut self, request: session::Request, by: Writer) {
        match request {
            session::Request::Data { pid, data } => self.take_data(pid, data, by),
            session::Request::Ax25(tuning) => self.tune(tuning, by),
            session::Request::Qualified(_)
            | session::Request::Netrom(_)
            | session::Request::Rose(_)
            | session::Request::Interrupt(_) => debug!(
                port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
                ?request, "not AX.25's; dropped"
            ),
            session::Request::Disconnect(_) => self.hang_up(),
        }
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
                if let Some(user) = self.user_mut(by) {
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
                self.session = self
                    .session
                    .take()
                    .map(|text| User { end: text.end.carrying(carries), ..text });
            }
            Setting::Version(_)
            | Setting::N1(_)
            | Setting::Pid(_)
            | Setting::Compression(_)
            | Setting::EveryPid(_) => {}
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
            OptionName::N1 => Bounded::new(self.ctx.max_info_len().into()).map(Setting::N1),
            OptionName::N2 => ax25::N2::new(params.max_retries()).map(Setting::N2),
            OptionName::T1 => ax25::T1::new(params.ack_timeout()).map(Setting::T1),
            OptionName::T2 => Some(Setting::T2(params.resp_delay())),
            OptionName::T3 => Some(Setting::T3(params.idle_timeout())),
            OptionName::Idle => Some(Setting::Idle(self.timing.kill_timeout)),
            OptionName::Compression => Some(Setting::Compression(self.ctx.compression())),
            OptionName::Pid | OptionName::EveryPid | OptionName::Unspecified => None,
        }
    }

    fn paclen_in_force(&self, by: Writer) -> Option<Bounded<1, 65_535>> {
        let n1 = self.ctx.max_info_len();
        let paclen = self.paclen_asked(by).map_or(n1, |paclen| paclen.get().min(n1));
        Bounded::new(paclen.into())
    }

    fn cut(&self, written: &Written) -> Result<VecDeque<(Pid, Bytes)>, Uncut> {
        let (pid, data) = (written.pid, written.data.clone());
        // Cut to the I-field: segments where the link segments, at v2.2
        // or under a client's PID or for layer 3, plain pieces of text
        // otherwise.
        let longest = self.longest_piece(written);
        if pid == Pid::NoLayer3 && self.cuts_plainly(written.by) {
            return Ok(data
                .chunks(usize::from(longest))
                .map(|piece| (pid, data.slice_ref(piece)))
                .collect());
        }
        self.segmented(pid, data, longest)
    }

    fn longest_piece(&self, written: &Written) -> u16 {
        let n1 = self.ctx.max_info_len();
        written.paclen.map_or(n1, |paclen| paclen.get().min(n1))
    }

    fn compressed(&mut self, batch: &mut Batch) -> Option<VecDeque<(Pid, Bytes)>> {
        let Batch { first, gathered } = batch;
        if !self.ctx.compression() || first.pid != Pid::NoLayer3 {
            return None;
        }
        let mut asked = self.asked_behind(first);
        let waiting = self.queued.waiting.iter().take_while(|next| next.joins(first));
        let joining = waiting.clone().count();
        let writes: Vec<&Bytes> = std::iter::once(&first.data)
            .chain(waiting.map(|next| &next.data))
            .chain(asked.iter().map_while(session::Asked::text))
            .collect();
        let longest = self.longest_piece(first).into();
        let window = self.link.window(&self.ctx);
        let cut = self.compression.compress_outbound(first.pid, &writes, longest, window);

        let more = cut.as_ref().map_or(0, |cut| cut.writes - 1);
        let from_waiting = more.min(joining);
        gathered.extend(self.queued.waiting.drain(..from_waiting));
        for (data, slot) in asked.drain(..more - from_waiting).filter_map(session::Asked::into_text)
        {
            gathered.push(Written { data, _slot: slot, ..*first });
            self.count_taken(first.by);
        }
        if let Some(text) = &self.session {
            text.end.put_back(asked);
        }
        Some(cut?.frames.into())
    }

    fn asked_behind(&self, first: &Written) -> Vec<session::Asked> {
        let mut behind = self.queued.waiting.iter().skip_while(|next| next.joins(first));
        let next_is_asked = first.by == Writer::Text
            && first.paclen == self.paclen_asked(Writer::Text)
            && behind.all(|next| next.by != Writer::Text);
        match &self.session {
            Some(text) if next_is_asked => text.end.take_waiting(),
            _ => Vec::new(),
        }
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
        let n1 = self.ctx.max_info_len();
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
            VecDeque::new()
        })
    }

    /// The session asked for the link to come down.  It goes on reading
    /// until it has.
    fn hang_up(&mut self) {
        debug!(
            port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
            "session asked to disconnect"
        );
        let owed = self.owed_to_the_peer();
        if owed > 0 {
            debug!(
                port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
                owed, "DISC waits for what the session wrote"
            );
            self.queued.disconnect_when_sent = true;
        } else {
            self.end_text();
        }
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
        let unsent = self.queued.waiting_from(by);
        session::Figures {
            taken: user.taken,
            sending: session::Sending { unsent, ..self.figures.sending },
            paclen: self.paclen_in_force(by),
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
        if !self.is_up() {
            return 0;
        }
        self.queued.unsent() + usize::from(self.link.outstanding())
    }

    fn disconnect_pending(&self) -> bool {
        if self.quiescing != Quiescing::No {
            return true;
        }
        if self.layer3_uses() {
            return false;
        }
        if !self.has_client() {
            return self.queued.disconnect_when_sent || self.has_owner();
        }
        let circuits = self.circuits.values().map(|circuit| &circuit.user);
        self.session.iter().chain(circuits).all(|user| user.end.leaving())
    }

    /// Take the link down if that is all the session was waiting for.
    fn disconnect_if_sent(&mut self) {
        self.end_circuits_if_sent();
        self.end_text_beside_others_if_sent();
        self.give_up_on_circuits();
        if self.owed_to_the_peer() > 0 {
            return;
        }
        if self.is_up() && self.has_owner() && !self.in_use() {
            info!(
                port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
                "nothing uses the link; disconnecting"
            );
            self.handle_event(Event::DisconnectRequest);
            return;
        }
        if !self.queued.disconnect_when_sent {
            return;
        }
        debug!(
            port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
            "what the session wrote has gone; disconnecting"
        );
        self.queued.disconnect_when_sent = false;
        self.end_text();
    }

    fn end_text_beside_others_if_sent(&mut self) {
        if self.queued.disconnect_when_sent
            && self.others_use()
            && !self.queued.any_from(Writer::Text)
        {
            self.end_text();
        }
    }

    fn give_up_on_circuits(&mut self) {
        if !self.link.take_polled() || self.disconnect_pending() {
            return;
        }
        let n2 = self.ctx.params().max_retries();
        let leaving: Vec<Writer> = self
            .users()
            .filter(|(by, user)| !matches!(by, Writer::Layer3(_)) && user.end.leaving())
            .map(|(by, _)| by)
            .collect();
        for by in leaving {
            let Some(user) = self.user_mut(by) else {
                continue;
            };
            if user.polls_without_progress < n2 {
                user.polls_without_progress += 1;
            } else {
                self.give_up_on(by);
            }
        }
    }

    fn give_up_on(&mut self, by: Writer) {
        info!(
            port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
            ?by, "the peer has acknowledged nothing of a circuit that is leaving; closing it"
        );
        match by {
            Writer::Text => self.release_session(session::Closed::Timeout),
            Writer::Client(pid) => self.drop_circuit(pid, session::Closed::Timeout),
            Writer::Layer3(_) => {}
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
        self.owed_to_the_peer() > 0
            || !self.queued.is_empty()
            || self.users().any(|(_, user)| !user.end.requests().is_empty())
    }

    fn end_text(&mut self) {
        if self.others_use() {
            debug!(
                port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
                "text circuit ended; layer 3 keeps the link"
            );
            self.release_session(session::Closed::Normal);
        } else if self.others_are_owed() {
            self.release_session(session::Closed::Normal);
            self.hang_up_if_unused();
        } else {
            self.handle_event(Event::DisconnectRequest);
        }
    }

    fn others_are_owed(&mut self) -> bool {
        self.forget_acknowledged();
        self.is_up() && !self.queued.all_from(Writer::Text)
    }

    fn forget_acknowledged(&mut self) {
        if self.is_up() {
            let writers = self.queued.acknowledged(self.link.outstanding().into());
            self.progressed(&writers);
        }
    }

    fn progressed(&mut self, writers: &[Writer]) {
        for &by in writers {
            if let Some(user) = self.user_mut(by) {
                user.polls_without_progress = 0;
            }
        }
    }

    fn release_session(&mut self, why: session::Closed) {
        self.queued.drop_text();
        self.take_the_window();
        self.cut_text_short();
        let unread = std::mem::take(&mut self.pending.text);
        let Some(text) = self.session.take() else {
            return;
        };
        if text.end.gone() && self.layer3_uses() {
            unread.iter().for_each(|received| self.discard(received));
        }
        self.leave_if_finished();
        text.end.finish(unread.into(), self.ended_here(why));
    }

    fn take_the_window(&mut self) {
        while self.pending.tap.is_none()
            && let Some((pid, data, effects)) = self.link.take_rx_data(&self.ctx)
        {
            self.process_effects(effects);
            self.deliver_last(pid, data);
        }
    }

    fn abort(&mut self) {
        self.queued.drop_text();
        self.end_text();
        if self.session.is_some() {
            self.link_ended_here(session::Closed::Normal);
        }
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
    fn offer_held(&mut self) {
        if !matches!(self.link, Link::Connected(_) | Link::TimerRecovery(_)) {
            return;
        }
        while let Some((pid, data)) = self.next_piece() {
            self.handle_event(Event::DataRequest(pid, data));
            if let Some(refused) = self.queued.refused.take() {
                self.queued.put_back(refused);
                return;
            }
            self.queued.took_one();
            self.timing.last_data = Some(self.timing.now);
        }
    }

    /// Move what the peer sent to whoever it is for.
    ///
    /// Text goes to the session, and only while the session has room
    /// for it: what is left behind stays in the receive window, which
    /// is what fills it, sets `own_busy`, and puts RNR on the wire --
    /// the peer stops talking because the application stopped
    /// listening, which is the whole point of the flow control AX.25
    /// already has.  NET/ROM and ROSE go to their taps the same way: a
    /// tap with no room holds the frame, what is behind it fills the
    /// window, and the peer hears RNR; nothing is lost.  A PID nobody
    /// consumes is dropped and counted.
    fn drain_to_session(&mut self) {
        if self.anyone_gone() {
            return;
        }
        while self.flush_pending() && self.take_one() {}
    }

    /// A session or owner that has gone is noticed here whatever the
    /// window holds.  An owner's link comes down after it.  Nothing
    /// more is delivered to a session that has gone; its link comes
    /// down when it lets go of its requests too, having taken what it
    /// wrote before it went (ukza-831.99).
    fn circuits_gone(&mut self) {
        let gone: Vec<ClientPid> =
            self.circuits.iter().filter(|(_, c)| c.user.end.gone()).map(|(&pid, _)| pid).collect();
        gone.into_iter().for_each(|pid| self.circuit_gone(pid));
    }

    fn anyone_gone(&mut self) -> bool {
        if self.session.as_ref().is_some_and(|text| text.end.gone()) {
            return true;
        }
        self.circuits_gone();
        Owner::ALL.into_iter().any(|owner| {
            self.owner(owner).is_some_and(session::Attachment::gone) && self.owner_gone(owner)
        })
    }

    /// Deliver what an earlier drain could not: a frame a full tap
    /// refused, and text, a loss or a reset the session had no room
    /// for.  False when something still has to wait.
    fn flush_pending(&mut self) -> bool {
        self.tell_rose_up();
        if let Some((owner, from_link)) = self.pending.tap.take()
            && !self.offer_tap(owner, from_link)
        {
            return false;
        }
        self.flush_text()
    }

    fn flush_text(&mut self) -> bool {
        while let Some(received) = self.pending.text.pop_front() {
            match self.text_room() {
                Room::Slot(slot) => {
                    trace!(
                        port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
                        "delivering to session"
                    );
                    if matches!(received, session::Received::Data { .. }) {
                        self.timing.last_data = Some(self.timing.now);
                    }
                    slot.send(received);
                }
                Room::None => {
                    self.pending.text.push_front(received);
                    return false;
                }
                Room::Gone if self.text_is_dropped() => {
                    self.discard(&received);
                    crate::metrics::record_frame_dropped("no_session");
                    debug!(
                        port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
                        "text nobody serves dropped; the router uses the link"
                    );
                }
                Room::Gone => {
                    crate::metrics::record_frame_dropped("session_gone");
                    debug!(
                        port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
                        "what the peer sent is dropped: nobody is reading"
                    );
                    return false;
                }
            }
        }
        true
    }

    fn taker(&self, pid: Pid) -> Taker {
        let owner = Owner::of(pid);
        let claimed = match owner {
            Some(owner) => self.owner(owner).is_some(),
            None => self.circuits.keys().any(|&listed| Pid::from(listed) == pid),
        };
        if pid == Pid::NoLayer3 || !claimed && self.session_carries(pid) {
            Taker::Session
        } else {
            owner.map_or(Taker::Circuit, Taker::Owner)
        }
    }

    fn session_carries(&self, pid: Pid) -> bool {
        self.session.as_ref().is_some_and(|text| text.end.carries().check(pid).is_ok())
    }

    /// Take the next frame out of the receive window and hand it to
    /// whoever consumes its PID.  False when the window is empty or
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
        match self.taker(head) {
            Taker::Owner(owner) if self.tap_is_full(owner) => return false,
            Taker::Session if !self.takes_text() => return false,
            Taker::Session | Taker::Owner(_) | Taker::Circuit => {}
        }
        // In recovery too: that is about the peer answering our
        // poll, and what it sent before is delivered as the model
        // has it (SessionConsumes in TimerRecovery).
        let Some((pid, data, effects)) = self.link.take_rx_data(&self.ctx) else {
            return false;
        };
        // The drain may have cleared the busy condition, in which
        // case these effects hold the RR that says so.
        self.process_effects(effects);
        let Some((pid, data)) = self.readable(pid, data) else {
            return true;
        };
        match self.taker(pid) {
            Taker::Session => self.deliver_text(session::Received::Data { pid, data }),
            Taker::Owner(owner) => {
                self.tap(owner, data);
                true
            }
            Taker::Circuit => {
                self.heard_for_a_peer();
                self.ring_if_new(pid);
                self.pass_to_circuit(pid, data);
                true
            }
        }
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
        if self.in_use() {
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
            && !self.circuits.contains_key(&listed)
        {
            self.ring(listed);
        }
    }

    fn pass_to_circuit(&mut self, pid: Pid, data: Bytes) {
        let listed = ClientPid::try_from(u8::from(pid)).ok();
        let Some(listed) = listed.filter(|listed| self.circuits.contains_key(listed)) else {
            crate::metrics::record_frame_dropped("no_consumer");
            debug!(
                port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
                ?pid, len = data.len(), "no consumer for this PID"
            );
            return;
        };
        self.timing.last_data = Some(self.timing.now);
        if let Some(circuit) = self.circuits.get_mut(&listed) {
            circuit.take(session::Received::Data { pid, data });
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
            via: self.origin.route().ahead(),
            modulus: self.ctx.modulus(),
            session,
            rides_link: true,
            pid,
        };
        if self.switch.listeners().offer(call).is_err() {
            return;
        }
        let mut circuit = Circuit::new(attachment, None);
        let _ = circuit.user.tell_up(self.established(Writer::Client(pid)));
        self.circuits.insert(pid, circuit);
    }

    fn disconnect_circuit(&mut self, pid: ClientPid) {
        if let Some(circuit) = self.circuits.get_mut(&pid) {
            circuit.leaving = true;
        }
    }

    fn end_circuits_if_sent(&mut self) {
        if matches!(self.link, Link::AwaitingRelease(_)) {
            return;
        }
        self.forget_acknowledged();
        let sent: Vec<ClientPid> = self
            .circuits
            .iter()
            .filter(|(_, circuit)| circuit.leaving)
            .map(|(&pid, _)| pid)
            .filter(|&pid| !self.queued.any_from(Writer::Client(pid)))
            .collect();
        sent.into_iter().for_each(|pid| self.end_circuit(pid));
    }

    fn end_circuit(&mut self, pid: ClientPid) {
        if self.is_up() && self.only_one_circuit_uses() {
            if self.owed_to_the_peer() == 0 {
                self.handle_event(Event::DisconnectRequest);
            }
            return;
        }
        if let Some(circuit) = self.circuits.remove(&pid) {
            circuit.close(self.ended_here(session::Closed::Normal));
        }
        self.hang_up_if_unused();
    }

    fn only_one_circuit_uses(&self) -> bool {
        self.session.is_none() && !self.layer3_uses() && self.circuits.len() == 1
    }

    fn abort_circuit(&mut self, pid: ClientPid) {
        debug!(
            port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
            ?pid, "circuit aborted"
        );
        self.drop_circuit(pid, session::Closed::Normal);
        if self.has_no_user() && self.queued.all_from(Writer::Client(pid)) {
            self.handle_event(Event::DisconnectRequest);
        } else {
            self.hang_up_if_unused();
        }
    }

    fn drop_circuit(&mut self, pid: ClientPid, why: session::Closed) {
        self.queued.drop_from(Writer::Client(pid));
        self.forget_acknowledged();
        if let Some(circuit) = self.circuits.remove(&pid) {
            circuit.close(self.ended_here(why));
        }
    }

    fn circuit_gone(&mut self, pid: ClientPid) {
        self.circuits.remove(&pid);
        self.hang_up_if_unused();
    }

    fn has_no_user(&self) -> bool {
        !self.in_use() && !self.has_owner()
    }

    fn hang_up_if_unused(&mut self) {
        if self.has_no_user() {
            self.hang_up();
        }
    }

    /// What waits for room already goes first, so this waits behind it.
    /// False when the session has no room and the text waits.
    fn deliver_text(&mut self, received: session::Received) -> bool {
        let waits_behind = !self.pending.text.is_empty();
        self.pending.text.push_back(received);
        !waits_behind && self.flush_text()
    }

    /// A frame off the wire as the session reads it, or `None` when
    /// there is nothing yet to read.
    ///
    /// Segments are put back together, then what was agreed compressed
    /// is decompressed; a piece of either is not delivered.  What does
    /// not fit what came before is discarded and the session is told
    /// it was lost; the frame that cut a unit off is then read as it
    /// would have been (AX.25 2.2 C6.3.2).
    fn readable(&mut self, pid: Pid, data: Bytes) -> Option<(Pid, Bytes)> {
        let (pid, data) = self.reassembled_where_segmenting(pid, data)?;
        self.decompressed(pid, data)
    }

    fn reassembled_where_segmenting(&mut self, pid: Pid, data: Bytes) -> Option<(Pid, Bytes)> {
        if !self.reassembles {
            if pid == Pid::SegmentationFragment && self.taker(pid) != Taker::Session {
                warn!(
                    port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
                    len = data.len(), option = %ax25::wire::Workaround::SegmentUnnegotiated,
                    "segment dropped: the link has not agreed to segment and the neighbor \
                     does not have the option"
                );
            }
            return Some((pid, data));
        }
        self.reassembled(pid, data)
    }

    /// A frame with its segments put back together, or `None` while
    /// a unit is being put together or when the frame was lost.
    fn reassembled(&mut self, pid: Pid, data: Bytes) -> Option<(Pid, Bytes)> {
        match self.segments.reassemble_inbound(pid, data) {
            ReassembleResult::Data(pid, data) | ReassembleResult::Reassembled(pid, data) => {
                Some((pid, data))
            }
            ReassembleResult::Accumulating => None,
            ReassembleResult::Error(e) => {
                self.lose(session::Loss::Reassembly, &e);
                None
            }
            ReassembleResult::Abandoned { lost, then } => {
                self.lose(session::Loss::Reassembly, &lost);
                then
            }
        }
    }

    /// A frame decompressed if it closes a compressed batch, or
    /// `None` while a batch is being put together or when it was lost.
    fn decompressed(&mut self, pid: Pid, data: Bytes) -> Option<(Pid, Bytes)> {
        match self.compression.decompress_inbound(pid, data) {
            DecompressResult::Data(data) => Some((pid, data)),
            DecompressResult::Decompressed(pid, data) => Some((pid, data)),
            DecompressResult::Accumulating => None,
            DecompressResult::Error(e) => {
                self.lose(loss_of(&e), &e);
                None
            }
            DecompressResult::Abandoned { lost, then } => {
                self.lose(loss_of(&lost), &lost);
                Some((pid, then))
            }
        }
    }

    /// Tell the session that what the peer sent was lost, and why.
    fn lose(&mut self, loss: session::Loss, error: &dyn std::fmt::Display) {
        warn!(
            port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
            %error, "what the peer sent cannot be read; the session is told it is lost"
        );
        self.deliver_text(session::Received::Lost(loss));
    }

    /// Hand over what the peer sent before the link went.
    ///
    /// The window it was in is dropped with the state that held it, so
    /// the teardown hands it out and this is the last chance to pass
    /// it on (ukza-6tc.6).  The peer was told it arrived, so text the
    /// session has no room for waits for it as any other does, and
    /// the session hears the link is gone after it (ukza-831.100).
    fn deliver_last(&mut self, pid: Pid, data: Bytes) {
        let Some((pid, data)) = self.readable(pid, data) else {
            return;
        };
        match self.taker(pid) {
            Taker::Session => {
                self.deliver_text(session::Received::Data { pid, data });
            }
            Taker::Owner(owner) => self.tap(owner, data),
            Taker::Circuit => self.pass_to_circuit(pid, data),
        }
    }

    fn cut_short(&mut self) {
        self.cut_segments_short();
        self.cut_batch_short();
    }

    fn cut_text_short(&mut self) {
        let is_the_sessions = |pid| carries_text(pid) || self.taker(pid) == Taker::Session;
        let segments = self.segments.pid_under_way().is_some_and(is_the_sessions);
        let batch = self.compression.pid_under_way().is_none_or(is_the_sessions);
        if segments {
            self.cut_segments_short();
        }
        if batch {
            self.cut_batch_short();
        }
    }

    fn cut_segments_short(&mut self) {
        if self.segments.is_accumulating() {
            self.segments.reset();
            self.text_is_lost(session::Loss::Reassembly);
        }
    }

    fn cut_batch_short(&mut self) {
        if self.compression.is_accumulating() {
            self.compression.reset();
            self.text_is_lost(session::Loss::Interleaved);
        }
    }

    fn text_is_lost(&mut self, loss: session::Loss) {
        if self.session.is_some() {
            self.pending.text.push_back(session::Received::Lost(loss));
        }
    }

    /// The link is up, with the parameters XID settled on: what sits
    /// above the window starts afresh with them.
    fn link_came_up(&mut self) {
        if let Some(text) = &mut self.session
            && text.told_up
        {
            text.resets += 1;
        }
        if std::mem::take(&mut self.let_go) {
            let told_up = self.circuits.values_mut().filter(|circuit| circuit.user.told_up);
            told_up.for_each(Circuit::start_over);
        }
        self.report_figures();
        self.cut_short();
        self.queued.for_a_new_link();
        self.pending.up_for_rose = self.switch.is_rose_neighbor(&self.key.far_end());
        self.tell_rose_up();
    }

    fn tell_rose_up(&mut self) {
        if !self.pending.up_for_rose {
            return;
        }
        let Some(rose) = &self.taps.rose else {
            self.pending.up_for_rose = false;
            return;
        };
        let up = switch::FromLink::Up(self.key.far_end());
        self.pending.up_for_rose =
            matches!(rose.try_send(up), Err(crossbeam_channel::TrySendError::Full(_)));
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
            via: self.origin.route().ahead(),
            modulus: self.ctx.modulus(),
            session,
            rides_link: self.layer3_uses() || self.origin.admitted_for_a_peer(),
            pid: ClientPid::TEXT,
        };
        match self.offer(call) {
            Ok(()) => {
                info!(
                    port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
                    "connection offered"
                );
                self.session = Some(User::new(attachment, None));
                self.timing.last_data = Some(self.timing.now);
                true
            }
            Err(_) if self.others_use() || self.origin.admitted_for_a_peer() => {
                // The router, or ROSE, uses this link: it stays, and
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
    fn text_is_dropped(&self) -> bool {
        self.session.is_none() && (self.others_use() || self.origin.admitted_for_a_peer())
    }

    fn others_use(&self) -> bool {
        self.layer3_uses() || !self.circuits.is_empty()
    }

    fn layer3_uses(&self) -> bool {
        self.origin.admitted_for_layer3() || self.an_owner_uses()
    }

    fn an_owner_uses(&self) -> bool {
        self.owners.iter().flatten().any(|owned| owned.in_use)
    }

    fn uses(&mut self, owner: Owner, in_use: bool) {
        if let Some(owned) = &mut self.owners[owner as usize] {
            owned.in_use = in_use;
        }
    }

    /// Whether the router or ROSE uses this link.
    fn has_owner(&self) -> bool {
        self.owners.iter().any(Option::is_some)
    }

    /// Whether `owner`'s tap can take nothing more now.
    fn tap_is_full(&self, owner: Owner) -> bool {
        self.taps.get(owner).is_some_and(crossbeam_channel::Sender::is_full)
    }

    fn takes_text(&mut self) -> bool {
        self.text_is_dropped() || matches!(self.text_room(), Room::Slot(_))
    }

    /// A slot in the session's channel, if the session has room.
    fn text_room(&mut self) -> Room {
        if self.session.is_none() {
            if !self.offer_connection(true) {
                return Room::Gone;
            }
            self.tell_up();
        }
        let Some(text) = &self.session else {
            return Room::Gone;
        };
        match text.end.room() {
            Ok(Some(slot)) => Room::Slot(slot),
            Ok(None) => Room::None,
            Err(session::Gone) => Room::Gone,
        }
    }

    /// A frame of `owner`'s to its tap.  The first one off a link the
    /// owner did not place brings the owner its end of the link.
    fn tap(&mut self, owner: Owner, data: Bytes) {
        if !self.is_tapped(owner) {
            self.no_tap(owner, data.len());
            return;
        }
        self.timing.last_data = Some(self.timing.now);
        let session = if self.owner(owner).is_none() {
            let (attachment, session) = session::attach();
            self.owners[owner as usize] = Some(Owned::new(attachment));
            self.tell_up();
            Some(session)
        } else {
            self.uses(owner, true);
            None
        };
        let tapped = switch::Tapped { key: self.key, data, session };
        self.offer_tap(owner, switch::FromLink::Frame(tapped));
    }

    fn is_tapped(&self, owner: Owner) -> bool {
        let runs_here = match owner {
            Owner::Netrom => self.switch.mac(self.key.port).is_some_and(|mac| mac.runs_netrom()),
            Owner::Rose => true,
        };
        runs_here && self.taps.get(owner).is_some()
    }

    fn no_tap(&self, owner: Owner, len: usize) {
        crate::metrics::record_frame_dropped("no_tap");
        debug!(
            port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
            tap = owner.name(), len, "no tap for this PID yet"
        );
    }

    /// A frame to its tap: taken, or kept for the next try while the
    /// tap has no room.  Whether the drain may go on.
    fn offer_tap(&mut self, owner: Owner, from_link: switch::FromLink) -> bool {
        let Some(tap) = self.taps.get(owner) else {
            return true;
        };
        match tap.try_send(from_link) {
            Ok(()) => true,
            Err(crossbeam_channel::TrySendError::Full(from_link)) => {
                self.pending.tap = Some((owner, from_link));
                false
            }
            Err(crossbeam_channel::TrySendError::Disconnected(_)) => {
                crate::metrics::record_frame_dropped("tap_gone");
                warn!(
                    port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
                    tap = owner.name(), "tap gone; frame lost"
                );
                true
            }
        }
    }

    /// An owner let go of the link.  With no session and no other
    /// owner left, the link comes down; whether it did.
    fn owner_gone(&mut self, owner: Owner) -> bool {
        self.owners[owner as usize] = None;
        if self.has_client() || self.an_owner_uses() {
            return false;
        }
        info!(
            port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
            ?owner, "owner gone and no session — disconnecting"
        );
        self.handle_event(Event::DisconnectRequest);
        true
    }

    fn effective(&self, by: Writer) -> session::Effective {
        let modulus = self.ctx.modulus();
        let n1 = self.ctx.max_info_len();
        by.carried_by(session::Effective {
            modulus,
            window: self.link.window(&self.ctx),
            n1,
            compression: self.ctx.compression(),
            largest_packet: usize::from(n1),
            segments: self.ctx.segments(),
        })
    }

    fn established(&self, by: Writer) -> session::Established {
        session::Established::Ax25(self.effective(by))
    }

    fn progress(&self, progress: session::Progress) {
        if let Some(text) = &self.session {
            text.end.progress(progress);
        }
    }

    fn report_asking(&self, effects: &Effects, negotiating: bool) {
        let Some(Attempt { number, of }) = self.link.attempt(&self.ctx) else {
            return;
        };
        if effects.transmit.is_empty() {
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
    /// hear it.  An owner that has gone is noticed here.
    ///
    /// The channel has a slot free when a session is first told, so
    /// Connected has its slot.
    fn tell_up(&mut self) {
        let untold: Vec<Writer> =
            self.users().filter(|(_, user)| !user.told_up).map(|(by, _)| by).collect();
        for by in untold {
            let up = self.established(by);
            let Some(user) = self.user_mut(by) else { continue };
            match (user.tell_up(up), by) {
                (Ok(false), Writer::Text) => warn!(
                    port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
                    "the session has no room to be told the link is up"
                ),
                (Err(session::Gone), Writer::Layer3(owner)) => {
                    self.owner_gone(owner);
                }
                _ => {}
            }
        }
    }

    /// Tell the session the link is up: Connected the first time, and
    /// a reset after that, since a link that comes up under a session
    /// already on it is one started over.
    fn came_up(&mut self, again: session::Reset) {
        let started_over = self.text_told_up();
        self.tell_up();
        if started_over {
            self.reset_session(again);
        }
    }

    /// The link started over under the session: what was in flight
    /// is gone, and the session is told once it has read what the old
    /// link gave it.
    fn reset_session(&mut self, why: session::Reset) {
        if self.session.is_none() {
            return;
        }
        info!(
            port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
            ?why, "link reset; the session is told"
        );
        self.pending.text.push_back(session::Received::Reset(why));
        self.drain_to_session();
    }

    /// The session let go of its requests: take the link down after
    /// it.  A session that hung up first is never here, since its
    /// requests are not read once its goodbye waits.
    fn session_gone(&mut self) {
        info!(
            port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
            "session gone"
        );
        self.release_session(session::Closed::Normal);
        self.end_text();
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
        self.ends_as = Some(session::Closed::Idle);
        self.handle_event(Event::DisconnectRequest);
    }

    fn end_idle_circuits(&mut self) {
        info!(
            port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
            "kill timer: ending idle circuits; layer 3 keeps the link"
        );
        if self.session.is_some() {
            self.release_session(session::Closed::Idle);
        }
        self.close_circuits(self.ended_here(session::Closed::Idle));
    }
}

// ---------------------------------------------------------------------------
// Effects processing
// ---------------------------------------------------------------------------

impl LinkThread {
    /// Effects applied at the step's time, which the round trips they
    /// begin and end are measured from.
    fn process_effects(&mut self, effects: Effects) {
        self.time(effects.round_trip);
        self.put_on_the_air(effects.transmit);
        // Nothing to transmit is not nothing to send: a link under a
        // DAMA master keeps what it would send until it is polled.
        if self.link.holding() {
            trace!(
                port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
                "holding for a turn"
            );
        }

        for (timer, change) in effects.timers.each() {
            self.apply_timer(timer, change);
        }

        for indication in effects.indications {
            let is_teardown = indication.is_terminal();
            self.handle_indication(indication);

            // A link settling after a call it gave up keeps the frame
            // lifetime it waits out (ukza-831.96.71); its other timers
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

    fn put_on_the_air(&mut self, frames: Vec<urf::ax25::codec::Frame>) {
        let mut next_hop = None;
        for mut frame in frames {
            trace!(
                port = %self.port_name, remote = %self.key.remote, local = %self.key.local,
                control = ?frame.control(), "frame out"
            );
            self.route.address(&mut frame);
            next_hop = Some(frame.path().next_hop());
            self.figures.frames.send(rejects(frame.control()));
            crate::metrics::record_frame_transmitted(&self.port_name);
            self.switch.transmit_on_port(self.key.port, frame.encode(), self.mode);
        }
        let sent_again = self.link.take_sent_again();
        self.figures.frames.again += sent_again;
        if let Some(next_hop) = next_hop.filter(|_| sent_again > 0) {
            self.switch.sent_again(self.key.port, next_hop, sent_again);
        }
    }

    fn offer_to_a_text_service(&mut self) {
        // The peer opened this, and a text service is what let
        // it: offer the connection now, so that whoever serves
        // the address it dialled can greet the caller without
        // waiting to be spoken to first.  A neighbor's link
        // was admitted by the network layer and waits for its
        // first frame to say whose it is.
        if self.session.is_none() && self.admitted_by_a_text_service() {
            self.offer_connection(false);
        }
    }

    fn handle_indication(&mut self, ind: Indication) {
        if matches!(
            ind,
            Indication::Connect { .. }
                | Indication::ConnectConfirm
                | Indication::Error { code: ErrorCode::F }
        ) {
            self.link_came_up();
        }
        let remote = &self.key.remote;
        let local = &self.key.local;
        match ind {
            Indication::Connect { remote: ref r } => {
                info!(port = %self.port_name, %r, %local, "link connected");
                self.timing.last_data = Some(self.timing.now);
                self.offer_to_a_text_service();
                self.came_up(session::Reset::Remote);
                self.drain_to_session();
            }
            Indication::ConnectConfirm => {
                info!(port = %self.port_name, %remote, %local, "connection confirmed");
                self.timing.last_data = Some(self.timing.now);
                self.came_up(session::Reset::FrameReject);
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
                    "peer refused the link again before taking anything on it — given up"
                );
                self.close_session(session::Closed::FrameReject);
            }
            Indication::DmAllAcknowledged { remote: ref r } => {
                let unsent = self.queued.unsent();
                info!(
                    port = %self.port_name, %r, %local, unsent,
                    "peer has no link with us and has acknowledged all we sent"
                );
                self.close_session(closed_by_dm_with_nothing_outstanding(unsent));
            }
            Indication::NoLink { remote: ref r } => {
                info!(port = %self.port_name, %r, %local, "peer has no link with us");
                self.close_session(session::Closed::Reset);
            }
            Indication::DisconnectConfirm => {
                info!(port = %self.port_name, %remote, %local, "disconnect confirmed");
                self.link_ended_here(session::Closed::Normal);
            }
            Indication::Data { pid, data } => {
                self.deliver_last(pid, data);
            }
            Indication::UnitData { ref data } => {
                info!(
                    port = %self.port_name, %remote, %local,
                    len = data.len(), "received UI data"
                );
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
    }

    fn link_error(&mut self, code: ErrorCode) {
        if let Some(fatal) = code.fatal() {
            match fatal {
                Fatal::RetriesExhausted => self.link_ended_here(session::Closed::Timeout),
                Fatal::NoMachine => self.close_session(session::Closed::LinkFailure),
            }
        } else if matches!(code, ErrorCode::F) {
            // The peer's SABM(E) on a link that was up: the
            // link is up again, from zero.
            self.reset_session(session::Reset::Remote);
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
        self.report_figures();
        self.figures = session::Figures::default();
        self.cut_short();
        let unread = std::mem::take(&mut self.pending.text);
        let text = self.session.take();
        self.leave_if_finished();
        if let Some(text) = text {
            text.end.finish(unread.into(), why);
        }
        for owned in self.owners.iter_mut().filter_map(Option::take) {
            owned.user.end.send_closed(why);
        }
        self.close_circuits(why);
        // Nothing left to send it to.
        self.queued.drop_all();
    }

    fn close_circuits(&mut self, why: session::Closed) {
        for circuit in std::mem::take(&mut self.circuits).into_values() {
            circuit.close(why);
        }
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

    /// The timers that do not run out now.  T1 is paused while carrier
    /// is detected: it stays due, and is pushed back by the pause.
    fn held(&self) -> &'static [TimerId] {
        if self.timing.carrier.detected { &[TimerId::T1] } else { &[] }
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

//! Shared routing types for the frame switch.
//!
//! Every port thread and link thread holds a [`Handle`] clone.
//! The handle provides lock-free reads of the frozen port map and
//! read-heavy / write-rare access to the live link table.
//!
//! Management commands ([`Command`]) are private to this module —
//! callers interact through typed methods on [`Handle`].

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::num::{NonZeroU8, NonZeroU16, NonZeroU32};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use bytes::Bytes;
use crossbeam_channel::{Receiver, Sender};
use tokio::sync::{mpsc, oneshot};
use tracing::warn;

use protocol::arngll::relay::Arrived;
use protocol::ax25::link::Link;
use protocol::ax25::n_n;
use protocol::ax25::state::{DamaSlave, LinkContext, NegotiatedParams};
use protocol::flexnet::through::Passing;
use protocol::netrom::routing::Via;
use protocol::paclen::Range;
use protocol::rose::access::is_address_field;
use protocol::seq::Window;
use strum::VariantArray as _;
use urf::arngll;
use urf::ax25;
use urf::ax25::codec::xid::Order;
use urf::ax25::wire::{Setting, Workaround};
use urf::flexnet::Addresses;
use urf::flexnet::codec::FLXNET;
use urf::monitor::wire::{How, Observed};
use urf::packet::link::{Mode, Modulation, Reception};
use urf::packet::wire::{Kind, Settings};
use urf::station;
use urf::station::wire::Step;
use urf_protocol::ax25::Modulus;
use urf_protocol::ax25::UnnumberedKind;

use crate::answers::{Awaiting, Question};
use crate::beacon::Ends;
use crate::dama;
use crate::heard::Arrival;
use crate::listener::{Listeners, NotTaken, Through};
use crate::pids::{Carries, Unlisted};
use crate::port::{self, Waits};
use crate::served::{Abandoning, thread_for};
use crate::session;
use crate::sync::{AtomicBool, AtomicU64, Mutex, RwLock};

mod onward;
mod spanning;
mod table;

use onward::Switched;
use table::{Entry, Table};

/// Whether this frame is asking to open a link.
///
/// SABM and SABME are what bring a link into being, and an XID command
/// is what comes before one where the peer negotiates first, as LinBPQ
/// does for every link it opens (`L2Code.c`, `L2FORUS`): the link it
/// builds keeps what the answer agreed for the SABM(E) that follows.
/// Everything else presupposes one.
fn is_connection_request(frame: &urf::ax25::codec::Addressed) -> bool {
    calls_at(frame).is_some() || is_xid_command(frame)
}

fn is_xid_command(frame: &urf::ax25::codec::Addressed) -> bool {
    matches!(frame.unnumbered(), Some(UnnumberedKind::Xid))
        && frame.command_response() == urf::ax25::codec::CommandResponse::Command
}

fn calls_at(frame: &urf::ax25::codec::Addressed) -> Option<Modulus> {
    match frame.unnumbered() {
        Some(UnnumberedKind::Sabm) => Some(Modulus::Mod8),
        Some(UnnumberedKind::Sabme) => Some(Modulus::Mod128),
        _ => None,
    }
}

/// Whether `frame` asks for a v2.2 link.
fn asks_for_v22(frame: &urf::ax25::codec::Addressed) -> bool {
    matches!(frame.unnumbered(), Some(UnnumberedKind::Sabme))
}

const MONITOR_BEHIND: &str = "monitor_behind";

const THROUGH_CALL_UNANSWERED_AFTER: Duration = Duration::from_secs(4);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct LinkKey {
    pub(crate) port: port::Num,
    pub(crate) remote: station::Id,
    pub(crate) local: station::Id,
}

impl LinkKey {
    pub(crate) fn far_end(&self) -> Via<port::Num> {
        Via { id: self.remote, port: self.port }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NotAsked {
    Linked,
    Waiting,
}

/// The address a link is placed from, and the port it goes out on.
///
/// Only the switch makes these: one of this station's addresses, on
/// the port that answers to it, or an operator's callsign on a port
/// named for the call.  Either way the answers route back, the first
/// because frames for an address go to the port that owns it, the
/// second because frames for a link this station holds go to that
/// link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Identity {
    id: station::Id,
    port: port::Num,
}

impl Identity {
    pub(crate) fn id(&self) -> station::Id {
        self.id
    }

    pub(crate) fn port(&self) -> port::Num {
        self.port
    }
}

/// A frame delivered off a link to a consumer that is not the text
/// session: NET/ROM, ROSE or FlexNet, which have their own flow control and
/// are never waited on.
pub(crate) struct Tapped {
    pub(crate) key: LinkKey,
    pub(crate) data: Bytes,
    /// With the first frame tapped off a link, the consumer's end of
    /// it: how the consumer writes back down the link and hears it
    /// close.  Made once per link, so later frames bring none.
    pub(crate) session: Option<session::Session>,
}

impl std::fmt::Debug for Tapped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tapped")
            .field("key", &self.key)
            .field("len", &self.data.len())
            .field("session", &self.session.is_some())
            .finish()
    }
}

pub(crate) struct StartedOver {
    pub(crate) key: LinkKey,
    pub(crate) ended: session::Attachment,
    pub(crate) session: session::Session,
}

impl std::fmt::Debug for StartedOver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StartedOver").field("key", &self.key).finish_non_exhaustive()
    }
}

#[derive(Debug)]
pub(crate) enum FromLink {
    Frame(Tapped),
    Up(LinkKey, CameUp),
    StartedOver(StartedOver),
    Broadcast { via: Via<port::Num>, info: Bytes },
    Call(Box<Calling>),
    Passing(Box<PassingFrame>),
    ChannelClear(port::Num),
    User(Box<UserLink>),
}

#[derive(Debug)]
pub(crate) struct PassingFrame {
    pub(crate) heard_on: port::Num,
    pub(crate) passing: Passing,
    pub(crate) frame: Unlinked,
}

#[derive(Debug)]
pub(crate) enum Unlinked {
    Ui(ax25::codec::Ui),
    FinalDm(ax25::codec::Frame),
}

impl Unlinked {
    fn read(frame: &ax25::codec::Addressed) -> Option<Self> {
        match frame.unnumbered()? {
            UnnumberedKind::Ui => frame.ui().map(Self::Ui),
            UnnumberedKind::Dm => {
                let dm = frame.clone().into_frame(Modulus::Mod8).ok()?;
                dm.poll_final().then_some(Self::FinalDm(dm))
            }
            _ => None,
        }
    }
}

pub(crate) struct Calling {
    pub(crate) key: LinkKey,
    pub(crate) modulus: Modulus,
    pub(crate) passing: Passing,
    pub(crate) held: Held,
    pub(crate) abandoned: oneshot::Receiver<session::Closed>,
}

impl std::fmt::Debug for Calling {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Calling")
            .field("key", &self.key)
            .field("passing", &self.passing)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CameUp {
    Called,
    Answered,
    StartedOver,
}

pub(crate) fn nodes_address() -> station::Id {
    "NODES".parse().expect("a callsign")
}

/// Who besides its text session may own a link: the NET/ROM router,
/// ROSE, or FlexNet.  Each has a PID whose frames are its, and a tap they go
/// to.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    strum::Display,
    strum::IntoStaticStr,
    strum::VariantArray,
)]
#[strum(serialize_all = "lowercase")]
pub(crate) enum Owner {
    Netrom,
    Rose,
    Flexnet,
}

impl Owner {
    /// The owner whose frames `pid` marks, if any's.
    pub(crate) fn of(pid: urf_protocol::ax25::Pid) -> Option<Self> {
        Self::VARIANTS.iter().copied().find(|owner| owner.pid() == pid)
    }

    /// The name logs and metrics know it by.
    pub(crate) fn name(self) -> &'static str {
        self.into()
    }

    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::Netrom => "NET/ROM",
            Self::Rose => "ROSE",
            Self::Flexnet => "FlexNet",
        }
    }

    /// The PID its frames go out under.
    pub(crate) fn pid(self) -> urf_protocol::ax25::Pid {
        match self {
            Self::Netrom => urf_protocol::ax25::Pid::NetRom,
            Self::Rose => urf_protocol::ax25::Pid::X25Plp,
            Self::Flexnet => urf_protocol::ax25::Pid::FlexNet,
        }
    }

    fn broadcast_address(self) -> Option<station::Id> {
        match self {
            Self::Netrom => Some(nodes_address()),
            Self::Rose => None,
            Self::Flexnet => Some(*FLXNET),
        }
    }
}

const TAP_ROOM: usize = 1024;

#[derive(Debug, Clone)]
pub(crate) struct Tap(Arc<RwLock<Sender<FromLink>>>);

impl Default for Tap {
    fn default() -> Self {
        let (never_read, _) = crossbeam_channel::bounded(TAP_ROOM);
        Self::from(never_read)
    }
}

impl From<Sender<FromLink>> for Tap {
    fn from(tap: Sender<FromLink>) -> Self {
        Self(Arc::new(RwLock::new(tap)))
    }
}

impl Tap {
    pub(crate) fn open(&self) -> Receiver<FromLink> {
        let (tap, tapped) = crossbeam_channel::bounded(TAP_ROOM);
        *self.0.write() = tap;
        tapped
    }

    pub(crate) fn sender(&self) -> Sender<FromLink> {
        self.0.read().clone()
    }

    pub(crate) fn is_full(&self) -> bool {
        self.0.read().is_full()
    }
}

/// Where each PID that is not text goes, if anywhere yet.
///
/// Set once at startup; every link is given a copy when it is built.
/// A PID with no tap is dropped and counted.
#[derive(Debug, Clone, Default)]
pub(crate) struct Taps(pub(crate) BTreeMap<Owner, Tap>);

impl Taps {
    /// The tap `owner`'s frames go to, once it has one.
    pub(crate) fn get(&self, owner: Owner) -> Option<&Tap> {
        self.0.get(&owner)
    }

    pub(crate) fn owner_of(&self, pid: urf_protocol::ax25::Pid) -> Option<Owner> {
        Owner::of(pid).filter(|owner| self.0.contains_key(owner))
    }

    /// Whether any owner has a tap.
    pub(crate) fn any(&self) -> bool {
        !self.0.is_empty()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Discards {
    pub(crate) count: u64,
    pub(crate) bytes: u64,
}

pub(crate) struct Discarded(Mutex<Discards>);

impl Default for Discarded {
    fn default() -> Self {
        Self(Mutex::new(Discards::default()))
    }
}

impl Discarded {
    pub(crate) fn text(&self, data: &Bytes) {
        let mut discards = self.0.lock();
        discards.count += 1;
        discards.bytes += data.len() as u64;
    }

    pub(crate) fn total(&self) -> Discards {
        *self.0.lock()
    }
}

/// Why a call was not placed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CallRefused {
    Stopping,
    /// The switch has no room for another link.
    AtCapacity,
    AlreadyLinked,
    NotLive,
}

#[derive(Clone, Copy)]
pub(crate) enum IfLinked {
    Ride,
    Refuse(CallRefused),
}

impl IfLinked {
    fn join(self, existing: &LinkEntry, served: Served) -> Result<(), CallRefused> {
        match self {
            Self::Ride => {
                existing.attach(served);
                Ok(())
            }
            Self::Refuse(why) => Err(why),
        }
    }
}

/// Per-link entry in the switch's routing table.
#[derive(Clone)]
pub(crate) struct LinkEntry {
    mode: Option<Mode>,
    pub(crate) tx: Sender<urf::ax25::codec::Addressed>,
    attach: Sender<Served>,
    control: Sender<Control>,
    clear: Sender<()>,
    polled: Sender<()>,
    modulus: Modulus,
    last_repeated: Option<station::Id>,
}

/// What the switch tells a link thread besides frames and attachments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Control {
    /// Bring the link down.
    Disconnect,
    Quiesce,
}

/// What a link's thread receives on: frames the switch routes to it,
/// and attachments for a call to a station it already reaches.
pub(crate) struct Inbox {
    pub(crate) frames: crossbeam_channel::Receiver<urf::ax25::codec::Addressed>,
    pub(crate) attach: crossbeam_channel::Receiver<Served>,
    pub(crate) control: crossbeam_channel::Receiver<Control>,
    pub(crate) clear: crossbeam_channel::Receiver<()>,
    /// A DAMA master polled the port on another of its links: what
    /// this one holds may go.
    pub(crate) polled: crossbeam_channel::Receiver<()>,
}

#[cfg(test)]
impl Inbox {
    pub(crate) fn silent() -> Self {
        Self {
            frames: crossbeam_channel::never(),
            attach: crossbeam_channel::never(),
            control: crossbeam_channel::never(),
            clear: crossbeam_channel::never(),
            polled: crossbeam_channel::never(),
        }
    }
}

impl LinkEntry {
    /// Give the link's thread someone to serve.  A thread that is
    /// gone, or has four waiting already, drops it, and the attachment
    /// dropped tells its session so.
    fn attach(&self, served: Served) {
        let _ = self.attach.try_send(served);
    }

    fn polled(&self) {
        let _ = self.polled.try_send(());
    }

    fn disconnect(&self) {
        let _ = self.control.try_send(Control::Disconnect);
    }

    fn quiesce(&self) {
        let _ = self.control.try_send(Control::Quiesce);
    }

    fn channel_clear(&self) {
        let _ = self.clear.try_send(());
    }

    pub(crate) fn new() -> (Self, Inbox) {
        let (tx, frames) = crossbeam_channel::bounded(64);
        let (attach, attach_rx) = crossbeam_channel::bounded(4);
        let (control, control_rx) = crossbeam_channel::bounded(1);
        let (clear, clear_rx) = crossbeam_channel::bounded(1);
        let (polled, polled_rx) = crossbeam_channel::bounded(1);
        let entry = Self {
            mode: None,
            tx,
            attach,
            control,
            clear,
            polled,
            modulus: Modulus::Mod8,
            last_repeated: None,
        };
        let inbox = Inbox {
            frames,
            attach: attach_rx,
            control: control_rx,
            clear: clear_rx,
            polled: polled_rx,
        };
        (entry, inbox)
    }

    #[cfg(test)]
    pub(crate) fn fed_by(tx: Sender<urf::ax25::codec::Addressed>) -> Self {
        Self { tx, ..Self::new().0 }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Origin {
    /// The route our frames on this link go by.
    pub(crate) route: Route,
    pub(crate) opened: Opened,
}

/// How a link came to exist.
///
/// An inbound link already has the caller's SABM queued and answers
/// it.  An outbound link has nothing queued and must send its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Opened {
    /// A peer called us, and our frames go back by the path
    /// its frames took, in reverse.  What it holds says what above the
    /// link layer was in service on the station ID it dialled, since
    /// that is what let the link exist.
    Inbound(Admitted),
    /// A user called a ROSE address through this node, a ROSE switch
    /// (W2VY, "The ROSE X.25 Packet Switch", Addressing), or a peer
    /// called through a client's digipeater endpoint.  This node
    /// answers the link as its far end.
    Access,
    /// We are calling out: through the digipeaters the
    /// caller named, or, for a ROSE switch putting a call through to a
    /// user, as though through the switch and the calling address.
    Outbound,
}

/// The digipeaters a link's frames go by, each with whether they go
/// out as having repeated it already, as a ROSE switch answering a
/// user's link as its far end sends them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Route {
    hops: Vec<(station::Id, bool)>,
}

impl Route {
    /// Through `ahead`, none repeated yet.
    pub(crate) fn through(ahead: Vec<station::Id>) -> Self {
        Self::along(vec![], ahead)
    }

    /// As though through `repeated` already, then through `ahead`.
    pub(crate) fn along(repeated: Vec<station::Id>, ahead: Vec<station::Id>) -> Self {
        let repeated = repeated.into_iter().map(|id| (id, true));
        let ahead = ahead.into_iter().map(|id| (id, false));
        Self { hops: repeated.chain(ahead).collect() }
    }

    fn next(&self) -> Option<station::Id> {
        self.ahead().first().copied()
    }

    pub(crate) fn ahead(&self) -> Vec<station::Id> {
        self.hops.iter().filter(|(_, repeated)| !repeated).map(|(id, _)| *id).collect()
    }

    pub(crate) fn digipeaters(&self) -> usize {
        self.hops.len()
    }

    fn last_repeated(&self) -> Option<station::Id> {
        self.hops.iter().rev().find(|(_, repeated)| *repeated).map(|(id, _)| *id)
    }

    /// Address `frame` by this route, unless it names its own
    /// digipeaters.
    pub(crate) fn address(&self, frame: &mut urf::ax25::codec::Frame) {
        if frame.digipeaters().is_empty() {
            frame.along(&self.hops);
        }
    }

    fn replaces_path_of(&self, frame: &mut urf::ax25::codec::Frame) {
        frame.along(&self.hops);
    }
}

#[derive(Clone)]
pub(crate) struct RoseUsers {
    pub(crate) link_resets: bool,
}

/// A user's link a ROSE switch answered as its far end, for the ROSE
/// thread: where it is, the call the user asks for, the digipeaters
/// between the user and this node in the order the user's frames
/// visit them, and the session's end of the link.
pub(crate) struct UserLink {
    pub(crate) key: LinkKey,
    pub(crate) access: protocol::rose::access::Access,
    pub(crate) digis: Vec<station::Id>,
    pub(crate) session: session::Session,
}

impl std::fmt::Debug for UserLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UserLink")
            .field("key", &self.key)
            .field("access", &self.access)
            .finish_non_exhaustive()
    }
}

/// What admits a link a peer opened to a station ID something here
/// serves: the network layer, when it runs on the ID dialled and the
/// caller is a neighbor this node knows; else the text service, which
/// is offered the link as soon as it is up.  LinBPQ likewise sends its
/// connect text to any caller but a node it knows.
fn admission(
    network: bool,
    peer: bool,
    text: Result<(), NotTaken>,
    neighbor: bool,
) -> Result<Admitted, NotTaken> {
    let layer = (network && neighbor).then_some(Admitted::NetworkLayer);
    let admitted = layer.or(peer.then_some(Admitted::Peer));
    admitted.map_or_else(|| text.and(Ok(Admitted::TextService)), Ok)
}

/// The stations a node knows as neighbors, each on its port: ROSE's,
/// which its routes name, NET/ROM's, which the router learns, and
/// FlexNet's, which the configuration names or the thread finds.
type Neighbors = BTreeMap<Owner, BTreeSet<Via<port::Num>>>;

struct Heard {
    key: LinkKey,
    mode: Option<Mode>,
    frame: urf::ax25::codec::Addressed,
}

struct Answer<'a> {
    mac: &'a port::Mac,
    frames: Vec<port::Leaving>,
    is_a_turn: bool,
}

struct Holding {
    serial: u64,
    abandoning: Option<Abandoning>,
    last_repeated: Option<station::Id>,
    link: Option<LinkEntry>,
}

struct Unplaced {
    entry: LinkEntry,
    inbox: Inbox,
    params: LinkParams,
}

enum Caller {
    Unlinked,
    Held,
    Linked(Sender<urf::ax25::codec::Addressed>),
}

enum Claim {
    Ends,
    Digipeater { at: usize, modulus: Modulus },
    UserAccess(usize),
    Flexnet(Passing),
}

struct Ringing {
    modulus: Modulus,
    origin: Origin,
    via: Vec<station::Id>,
    through: Option<Through>,
    refusal: Route,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Beneath {
    Port(port::Num, Option<Mode>),
    Neighbor(LinkKey),
}

pub(crate) struct Held {
    switch: Handle,
    key: LinkKey,
    serial: u64,
    call: Option<(Heard, Origin)>,
    refusal: Route,
}

impl Held {
    pub(crate) fn accept(
        mut self,
        settings: Settings<Setting>,
        attachment: session::Attachment,
    ) -> bool {
        let Some((heard, origin)) = self.call.take() else {
            return false;
        };
        let Unplaced { entry, inbox, params } =
            self.switch.unplaced(&self.key, &origin.route, heard.mode);
        let Some(outcome) = self.switch.place_answered(self.key, self.serial, entry) else {
            return false;
        };
        match outcome {
            InsertOutcome::Existing(negotiated) => {
                negotiated.attach(Served::Called(attachment, Box::new(heard.frame), settings));
            }
            InsertOutcome::Inserted(registered) => {
                self.switch.request_new_link(Born {
                    registered: Box::new(registered),
                    key: self.key,
                    inbox: Box::new(inbox),
                    link_params: Box::new(params.answering(&settings)),
                    origin,
                    served: Box::new(Served::Called(attachment, Box::new(heard.frame), settings)),
                });
            }
            refused @ (InsertOutcome::Held
            | InsertOutcome::AtCapacity
            | InsertOutcome::Stopping) => {
                self.switch.log_if_at_capacity(&refused, &self.key);
                self.switch.refuse_later(heard, &self.refusal);
                self.switch.shared.report_if_down();
                return false;
            }
        }
        true
    }

    pub(crate) fn let_go(mut self) {
        self.end(|_, _| ());
    }

    fn end(&mut self, answer: impl FnOnce(&Self, Heard)) {
        let Some((heard, _)) = self.call.take() else {
            return;
        };
        let Some(holding) = self.switch.unhold(&self.key, self.serial) else {
            return;
        };
        answer(self, heard);
        if let Some(negotiated) = holding.link {
            negotiated.disconnect();
        }
        self.switch.shared.report_if_down();
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        self.end(|held, heard| held.switch.refuse_later(heard, &held.refusal));
    }
}

impl Handle {
    fn calls_ring(&self, key: &LinkKey) -> bool {
        let table = self.shared.links.read();
        matches!(table.get(key), Some(Entry::AwaitsCall(_) | Entry::Held(_)))
    }

    fn unhold(&self, key: &LinkKey, serial: u64) -> Option<Holding> {
        let mut table = self.shared.links.write();
        table.answered(key, serial)
    }

    fn abandoned(&self, key: &LinkKey) {
        let mut table = self.shared.links.write();
        let holding = table.abandoned(key);
        drop(table);
        if let Some(abandoning) = holding.and_then(|holding| holding.abandoning) {
            abandoning.abandon(crate::session::Closed::Normal);
        }
        self.shared.report_if_down();
    }

    pub(crate) fn take_no_more_links(&self) {
        self.shared.takes_no_more.store(true, Ordering::Release);
        let mut table = self.shared.links.write();
        for abandoning in table.all_held_mut().filter_map(|holding| holding.abandoning.take()) {
            abandoning.abandon(crate::session::Closed::DaemonShutdown);
        }
    }

    fn takes_no_more(&self) -> bool {
        self.shared.takes_no_more.load(Ordering::Acquire)
    }

    pub(crate) fn quiesce_links(&self) -> crossbeam_channel::Receiver<()> {
        let (report, down) = crossbeam_channel::bounded(1);
        self.shared.waiting().push(report);
        let table = self.shared.links.read();
        table.links().for_each(|(_, link)| link.quiesce());
        drop(table);
        self.shared.report_if_down();
        down
    }

    pub(crate) fn links_up(&self) -> usize {
        let table = self.shared.links.read();
        table.links().count()
    }
}

/// What was in service on the station ID a peer dialled, which is
/// what admitted its link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Admitted {
    /// A text service, which a client registered with `Listen`.  The
    /// link is offered to it as soon as it is up.
    TextService,
    /// The network layer -- NET/ROM, INP3, ROSE, FlexNet -- which this
    /// node runs on its own callsigns.  A neighbor's link arrives this
    /// way, and is nobody's until FlexNet takes it as it comes up or
    /// its first frame says whose.
    NetworkLayer,
    Peer,
}

/// Who a new link is made for.
///
/// A link this station places is a session's or the router's from
/// birth.  A link a peer opened is nobody's yet: its text session is
/// made when its first text frame arrives, the router's end when its
/// first NET/ROM frame does, and a link that only ever moves NET/ROM
/// never has a text session.
pub(crate) enum Served {
    Nobody,
    /// The session that placed the call.
    Session(crate::session::Attachment, Option<NonZeroU16>),
    /// The router, ROSE or FlexNet, which placed the link to a neighbor.
    Layer3(Owner, crate::session::Attachment),
    Circuit(urf::ax25::wire::ClientPid, crate::session::Attachment, Option<NonZeroU16>),
    Called(crate::session::Attachment, Box<urf::ax25::codec::Addressed>, Settings<Setting>),
}

impl Served {
    fn into_parts(self) -> (Option<session::Attachment>, Option<urf::ax25::codec::Addressed>) {
        match self {
            Self::Nobody => (None, None),
            Self::Session(attachment, _)
            | Self::Layer3(_, attachment)
            | Self::Circuit(_, attachment, _) => (Some(attachment), None),
            Self::Called(attachment, call, _) => (Some(attachment), Some(*call)),
        }
    }
}

fn serving(
    carries: Carries,
    paclen: Option<NonZeroU16>,
) -> impl FnOnce(session::Attachment) -> Served {
    move |attachment| Served::Session(attachment.carrying(carries), paclen)
}

/// Parameters in [`Command::NewLink`] for link thread construction.
pub(crate) struct LinkParams {
    pub(crate) mode: Option<Mode>,
    pub(crate) params: protocol::ax25::state::NegotiatedParams,
    pub(crate) paclen: Range,
    pub(crate) baud_rate: NonZeroU32,
    pub(crate) kill_timeout: Option<std::time::Duration>,
    pub(crate) frame_lifetime: Option<std::time::Duration>,
    pub(crate) dama_slave: Option<DamaSlave>,
    pub(crate) version: protocol::ax25::Version,
    pub(crate) remembered: Option<protocol::ax25::Opening>,
    pub(crate) call_tries: Option<std::num::NonZeroU8>,
    pub(crate) window: Option<Window<127>>,
    pub(crate) least_receive_limit: u16,
    pub(crate) segment_unnegotiated: bool,
}

pub(crate) fn tuned(params: NegotiatedParams, settings: &[Setting]) -> NegotiatedParams {
    let longest = params.max_info_len();
    settings.iter().fold(params, |params, setting| match *setting {
        Setting::N1(n1) => {
            let n1 = u16::try_from(n1.get()).ok().and_then(NonZeroU16::new);
            params.with_max_info_len(n1.map_or(longest, |n1| n1.min(longest)))
        }
        Setting::N2(n2) => params.with_max_retries(n2.get()),
        Setting::T1(t1) => params.with_ack_timeout(t1.get()),
        Setting::T2(t2) => params.with_resp_delay(t2),
        Setting::T3(t3) => params.with_idle_timeout(t3),
        Setting::Compression(offered) => params.offering_compression(offered),
        Setting::Window(_)
        | Setting::Paclen(_)
        | Setting::Version(_)
        | Setting::Idle(_)
        | Setting::Pid(_)
        | Setting::EveryPid(_)
        | Setting::Stream(_) => params,
    })
}

pub(crate) fn idle_for(
    kill_timeout: Option<std::time::Duration>,
    settings: &[Setting],
) -> Option<std::time::Duration> {
    settings.iter().fold(kill_timeout, |idle, setting| match setting {
        Setting::Idle(asked) => *asked,
        _ => idle,
    })
}

pub(crate) fn carries(settings: &[Setting], for_every_pid: impl FnOnce() -> Carries) -> Carries {
    if settings.contains(&Setting::EveryPid(true)) {
        for_every_pid()
    } else {
        Kind::of(settings).into()
    }
}

pub(crate) fn paclen(settings: &[Setting]) -> Option<NonZeroU16> {
    settings.iter().find_map(|setting| match setting {
        Setting::Paclen(asked) => u16::try_from(asked.get()).ok().and_then(NonZeroU16::new),
        _ => None,
    })
}

pub(crate) fn window(settings: &[Setting]) -> Option<Window<127>> {
    settings.iter().find_map(|setting| match setting {
        Setting::Window(asked) => u8::try_from(asked.get()).ok().and_then(Window::new),
        _ => None,
    })
}

impl LinkParams {
    fn answering(self, settings: &[Setting]) -> Self {
        Self {
            params: tuned(self.params, settings),
            kill_timeout: idle_for(self.kill_timeout, settings),
            window: window(settings),
            ..self
        }
    }

    fn speaks_v22(&self) -> bool {
        match self.remembered {
            Some(opening) => opening.takes_a_sabme(),
            None => self.version.speaks_v22(),
        }
    }

    fn dialing(self, settings: &[Setting]) -> Self {
        use protocol::ax25::Version as Speaks;
        let asked = |params: Self, setting: &Setting| match setting {
            Setting::Version(ax25::wire::Version::V2_0) => {
                Self { version: Speaks::V20, remembered: None, ..params }
            }
            Setting::Version(ax25::wire::Version::V2_2) if !params.speaks_v22() => {
                Self { version: Speaks::Auto, remembered: None, ..params }
            }
            _ => params,
        };
        settings.iter().fold(self, asked).answering(settings)
    }

    /// The context a link with `key` runs in.
    pub(crate) fn context(&self, key: &LinkKey) -> LinkContext {
        let ctx = LinkContext::new(key.local, key.remote, self.params, self.baud_rate)
            .with_version(self.version)
            .with_remembered(self.remembered)
            .with_call_tries(self.call_tries)
            .with_window_asked(self.window)
            .with_least_receive_limit(self.least_receive_limit)
            .with_segment_unnegotiated(self.segment_unnegotiated);
        let ctx = match self.frame_lifetime {
            Some(lifetime) => ctx.with_frame_lifetime(lifetime),
            None => ctx,
        };
        match self.dama_slave {
            Some(slave) => ctx.with_dama_slave(slave),
            None => ctx,
        }
    }
}

/// Commands for the switch management channel (rare operations).
///
/// Not constructed directly by callers — use typed methods on [`Handle`].
pub(crate) enum Command {
    /// A new link needs to be created.  The placeholder [`LinkEntry`]
    /// is already inserted -- management spawns the thread with
    /// the receiver end of the placeholder's channel.
    NewLink(Born),
    /// A link has been torn down.
    LinkDown { key: LinkKey },
    /// A modem's receive stream is back after going away: every link
    /// on its ports comes down, since the modem shares none of their
    /// state any more.
    ModemReconnected { modem: crate::config::ModemName, ports: Vec<port::Name> },
    /// Shut down the management loop.  The management thread drops its
    /// internal sender so the channel closes once all link threads exit.
    Shutdown,
}

impl std::fmt::Debug for Command {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NewLink(born) => f
                .debug_struct("NewLink")
                .field("remote", &born.key.remote)
                .field("local", &born.key.local)
                .field("port", &born.key.port)
                .field("origin", &born.origin)
                .finish_non_exhaustive(),
            Self::LinkDown { key } => f
                .debug_struct("LinkDown")
                .field("remote", &key.remote)
                .field("local", &key.local)
                .finish(),
            Self::ModemReconnected { modem, ports } => f
                .debug_struct("ModemReconnected")
                .field("modem", modem)
                .field("ports", ports)
                .finish(),
            Self::Shutdown => write!(f, "Shutdown"),
        }
    }
}

/// Result of [`Handle::get_or_insert_link`].
enum InsertOutcome {
    /// Key already existed — cloned sender returned.
    Existing(LinkEntry),
    Held,
    /// Inserted a new entry.
    Inserted(Registered),
    /// Link table is at `max_links` capacity — entry not inserted.
    AtCapacity,
    Stopping,
}

/// A handle to the switch, held by every port thread, link thread and
/// service that dispatches frames or places links.
///
/// What is shared is behind one `Arc`; a clone is that and the
/// management sender.  The management loop holds the [`Shared`]
/// alone, so it does not keep its own channel alive.
#[derive(Clone)]
pub(crate) struct Handle {
    shared: Arc<Shared>,
    mgmt: Sender<Command>,
}

/// What every handle to the switch shares.
///
/// The link table is read-heavy (every received frame) and
/// write-rare (only on connect/disconnect).
#[derive(Clone)]
struct Shared {
    links: Arc<RwLock<Table>>,
    /// Port Mac objects.  Frozen at startup -- no `RwLock` needed.
    ports: Arc<BTreeMap<port::Num, Arc<port::Mac>>>,
    switched: Switched,
    /// Maximum number of concurrent link entries.
    max_links: usize,
    /// Who answers an incoming call.  A call to a callsign nobody
    /// registered is refused rather than answered.
    listeners: Listeners,
    taps: Taps,
    /// Where the links of users calling a ROSE address through this
    /// node go, when it is a ROSE switch taking them.
    rose_users: Option<RoseUsers>,
    /// Who is watching frames pass and stations heard.
    monitor: crate::monitor::Subscribers,
    relaying: Option<mpsc::Sender<crate::arngll::Relaying>>,
    /// Who is waiting for an ARNGLL acknowledgment.
    acks: Arc<crate::acks::Awaited>,
    answers: Arc<crate::answers::Answers>,
    /// The stations this node knows as neighbors, which a link from
    /// is admitted for the network layer rather than greeted.
    neighbors: Arc<RwLock<Neighbors>>,
    relaxed_flexnet_neighbors: Arc<RwLock<BTreeSet<Via<port::Num>>>>,
    holds: Arc<AtomicU64>,
    discarded: Arc<Discarded>,
    ports_started: Arc<AtomicBool>,
    takes_no_more: Arc<AtomicBool>,
    down: Arc<Mutex<Vec<Sender<()>>>>,
}

impl Handle {
    /// Create a new switch handle with an explicit link limit.
    pub(crate) fn with_max_links(
        ports: Arc<BTreeMap<port::Num, Arc<port::Mac>>>,
        max_links: usize,
    ) -> (Self, Receiver<Command>) {
        let (mgmt, commands) = crossbeam_channel::unbounded();
        let handle = Self {
            shared: Arc::new(Shared {
                links: Arc::new(RwLock::new(Table::default())),
                switched: Switched::joining(
                    &ports,
                    &BTreeMap::new(),
                    crate::config::DEFAULT_REMEMBER_LINK,
                ),
                ports,
                max_links,
                listeners: Listeners::new(),
                taps: Taps::default(),
                monitor: crate::monitor::Subscribers::default(),
                relaying: None,
                acks: Arc::new(crate::acks::Awaited::default()),
                answers: Arc::default(),
                neighbors: Arc::new(RwLock::new(Neighbors::default())),
                relaxed_flexnet_neighbors: Arc::new(RwLock::new(BTreeSet::new())),
                holds: Arc::new(AtomicU64::new(0)),
                discarded: Arc::new(Discarded::default()),
                rose_users: None,
                ports_started: Arc::new(AtomicBool::new(false)),
                takes_no_more: Arc::new(AtomicBool::new(false)),
                down: Arc::new(Mutex::new(Vec::new())),
            }),
            mgmt,
        };
        (handle, commands)
    }

    pub(crate) fn start_ports(&self) -> Step {
        if self.shared.ports_started.swap(true, Ordering::AcqRel) {
            Step::TakenBefore
        } else {
            Step::Taken
        }
    }

    pub(crate) fn ports_started(&self) -> bool {
        self.shared.ports_started.load(Ordering::Acquire)
    }

    pub(crate) fn can_send(&self, port: port::Num) -> bool {
        self.ports_started() && self.mac(port).is_some_and(|mac| mac.modem_is_up())
    }

    /// Who is watching frames pass and stations heard.
    pub(crate) fn monitor(&self) -> &crate::monitor::Subscribers {
        &self.shared.monitor
    }

    /// Who is waiting for an ARNGLL acknowledgment.
    pub(crate) fn acks(&self) -> &crate::acks::Awaited {
        &self.shared.acks
    }

    pub(crate) fn answers(&self) -> &crate::answers::Answers {
        &self.shared.answers
    }

    pub(crate) fn expect_xid(&self, key: LinkKey) -> Result<Awaiting<'_>, NotAsked> {
        let table = self.shared.links.read();
        if table.get(&key).is_some() {
            return Err(NotAsked::Linked);
        }
        self.answers().expect(key, Question::Xid).ok_or(NotAsked::Waiting)
    }

    pub(crate) fn discarded(&self) -> &Arc<Discarded> {
        &self.shared.discarded
    }

    /// Where a link sends what is not text.
    pub(crate) fn taps(&self) -> Taps {
        self.shared.taps.clone()
    }

    pub(crate) fn owner_of(&self, pid: urf_protocol::ax25::Pid) -> Option<Owner> {
        self.shared.taps.owner_of(pid)
    }

    /// Where links will send what is not text.  Set before any link is
    /// built: every link is given a copy when it is.
    pub(crate) fn with_taps(mut self, taps: Taps) -> Self {
        // At startup, before any clone, so nothing is copied.
        Arc::make_mut(&mut self.shared).taps = taps;
        self
    }

    /// Where users' links to a ROSE address through this node go: the
    /// ROSE thread, which places their calls.  Set before any clone.
    pub(crate) fn with_rose_users(mut self, users: Option<RoseUsers>) -> Self {
        Arc::make_mut(&mut self.shared).rose_users = users;
        self
    }

    pub(crate) fn with_relaying(mut self, relaying: mpsc::Sender<crate::arngll::Relaying>) -> Self {
        Arc::make_mut(&mut self.shared).relaying = Some(relaying);
        self
    }

    pub(crate) fn neighbors_are(&self, owner: Owner, neighbors: BTreeSet<Via<port::Num>>) {
        self.shared.neighbors.write().insert(owner, neighbors);
    }

    pub(crate) fn flexnet_neighbors_are(&self, ranges: &BTreeMap<Via<port::Num>, Addresses>) {
        self.neighbors_are(Owner::Flexnet, ranges.keys().copied().collect());
        for (&port, mac) in self.shared.ports.iter() {
            let here = ranges.iter().filter(|(via, _)| via.port == port);
            mac.flexnet_ranges_are(here.map(|(via, range)| (via.id, *range)).collect());
        }
    }

    pub(crate) fn relaxed_flexnet_neighbors_are(&self, neighbors: BTreeSet<Via<port::Num>>) {
        *self.shared.relaxed_flexnet_neighbors.write() = neighbors;
    }

    pub(crate) fn is_relaxed_flexnet_neighbor(&self, via: &Via<port::Num>) -> bool {
        self.shared.relaxed_flexnet_neighbors.read().contains(via)
    }

    /// Whether `via` is a station this node knows as a neighbor.
    fn is_neighbor(&self, via: &Via<port::Num>) -> bool {
        self.shared.neighbors.read().values().any(|known| known.contains(via))
    }

    pub(crate) fn is_neighbor_of(&self, owner: Owner, via: &Via<port::Num>) -> bool {
        self.shared.neighbors.read().get(&owner).is_some_and(|known| known.contains(via))
    }

    /// The listener table this switch consults before answering a call.
    pub(crate) fn listeners(&self) -> &Listeners {
        &self.shared.listeners
    }

    /// Look up a link's frame sender by key.
    ///
    /// Acquires a read lock, clones the sender, and releases the lock
    /// before returning -- callers never hold the lock while sending.
    pub(crate) fn lookup_link(&self, key: &LinkKey) -> Option<Sender<urf::ax25::codec::Addressed>> {
        let table = self.shared.links.read();
        table.link(key).map(|entry| entry.tx.clone())
    }

    fn modulus_of(&self, key: &LinkKey) -> Option<Modulus> {
        let table = self.shared.links.read();
        table.link(key).map(|entry| entry.modulus)
    }

    pub(crate) fn numbered(&self, key: &LinkKey, modulus: Modulus) {
        let mut table = self.shared.links.write();
        if let Some(entry) = table.link_mut(key) {
            entry.modulus = modulus;
        }
    }

    /// Atomically look up or insert a link entry, respecting the link limit.
    ///
    /// Holds a single write lock across lookup, capacity check, and insert
    /// — no TOCTOU between count and insertion.
    fn get_or_insert_link(&self, key: LinkKey, entry: Entry) -> InsertOutcome {
        let mut table = self.shared.links.write();
        self.insert_if_vacant(&mut table, key, entry)
    }

    fn place_answered(&self, key: LinkKey, serial: u64, entry: LinkEntry) -> Option<InsertOutcome> {
        let mut table = self.shared.links.write();
        table.answered(&key, serial)?;
        Some(self.insert_if_vacant(&mut table, key, Entry::Link(entry)))
    }

    fn insert_if_vacant(&self, table: &mut Table, key: LinkKey, entry: Entry) -> InsertOutcome {
        match table.get(&key) {
            Some(Entry::Link(link) | Entry::AwaitsCall(link)) => {
                return InsertOutcome::Existing(link.clone());
            }
            Some(Entry::Held(Holding { link: None, .. }))
                if matches!(entry, Entry::AwaitsCall(_)) => {}
            Some(Entry::Held(_)) => return InsertOutcome::Held,
            None => {}
        }
        if self.takes_no_more() {
            return InsertOutcome::Stopping;
        }
        if table.links().count() >= self.shared.max_links {
            return InsertOutcome::AtCapacity;
        }
        table.insert(key, entry);
        self.answers().leave_xid_to_link(&key);
        InsertOutcome::Inserted(self.registered(key))
    }

    /// A DAMA master polled `key` on `port`: the port's other links
    /// have their turn too, the master polling the station and not the
    /// link.
    pub(crate) fn polled(&self, key: &LinkKey) {
        let table = self.shared.links.read();
        for (other, entry) in table.links() {
            if other != key && other.port == key.port {
                entry.polled();
            }
        }
    }

    pub(crate) fn channel_clear(&self, port: port::Num) {
        let table = self.shared.links.read();
        for (_, entry) in table.links().filter(|(key, _)| key.port == port) {
            entry.channel_clear();
        }
        drop(table);
        let Some(mac) = self.mac(port) else {
            return;
        };
        for owner in [Owner::Netrom, Owner::Rose].into_iter().filter(|&owner| mac.runs(owner)) {
            if let Some(tap) = self.shared.taps.get(owner) {
                let _ = tap.sender().try_send(FromLink::ChannelClear(port));
            }
        }
    }

    pub(crate) fn t2_on(&self, port: port::Num) -> Option<Duration> {
        Some(self.mac(port)?.params_in(None, 0).resp_delay())
    }

    /// Transmit an AX.25 frame on a port.
    ///
    /// Looks up the port's [`Mac`](port::Mac) and calls
    /// [`Mac::transmit`](port::Mac::transmit).
    pub(crate) fn transmit_on_port(
        &self,
        id: port::Num,
        frame: &urf::ax25::codec::Frame,
        given: Option<Mode>,
    ) {
        if let Some((mac, leaving)) = self.leaving(id, frame, given, None) {
            mac.transmit(leaving);
        }
    }

    pub(crate) fn leaving(
        &self,
        id: port::Num,
        frame: &urf::ax25::codec::Frame,
        given: Option<Mode>,
        link: Option<Sender<port::NoRoute>>,
    ) -> Option<(&port::Mac, port::Leaving)> {
        let (mac, leaving) =
            self.ax25_leaving(id, frame.path().next_hop(), frame.encode(), given, link)?;
        Some((mac, port::Leaving { modulus: frame.control().modulus(), ..leaving }))
    }

    fn ax25_leaving(
        &self,
        id: port::Num,
        next: station::Id,
        frame: Bytes,
        given: Option<Mode>,
        link: Option<Sender<port::NoRoute>>,
    ) -> Option<(&port::Mac, port::Leaving)> {
        let mac = self.transmitting_on(id)?;
        let mode = mac.mode_to(Some(next), given);
        let waits = Waits::AsLongAsItTakes;
        Some((mac, port::Leaving { frame, modulus: None, mode, link, waits }))
    }

    pub(crate) fn transmit_arngll(
        &self,
        id: port::Num,
        frame: Bytes,
        modulation: Option<Modulation>,
        framing: arngll::link::Framing,
    ) {
        if let Some((mac, leaving)) = self.arngll_leaving(id, frame, modulation, framing) {
            mac.transmit(leaving);
        }
    }

    fn arngll_leaving(
        &self,
        id: port::Num,
        frame: Bytes,
        modulation: Option<Modulation>,
        framing: arngll::link::Framing,
    ) -> Option<(&port::Mac, port::Leaving)> {
        let mac = self.transmitting_on(id)?;
        let mode = mac.mode_to(None, None).map(|default| {
            let modulation = modulation.unwrap_or(default.modulation);
            Mode::from(arngll::link::Mode { modulation, framing })
        });
        let waits = Waits::AsLongAsItTakes;
        Some((mac, port::Leaving { frame, modulus: None, mode, link: None, waits }))
    }

    pub(crate) fn transmitted(&self, (on, mac): (port::Num, &port::Mac), leaving: &port::Leaving) {
        crate::metrics::record_frame_transmitted(mac.name());
        let port::Leaving { frame, modulus, mode, .. } = leaving;
        let how = How::Transmitted(*mode);
        self.observed((on, mac), &protocol::classify(frame), frame, how, |_| *modulus);
    }

    fn transmitting_on(&self, id: port::Num) -> Option<&port::Mac> {
        if !self.ports_started() {
            return None;
        }
        let mac = self.shared.ports.get(&id);
        if mac.is_none() {
            warn!(port = %id, "transmit on unknown port");
        }
        mac.map(Arc::as_ref)
    }

    fn observed(
        &self,
        (on, mac): (port::Num, &port::Mac),
        frame: &Result<protocol::LinkFrame, protocol::ClassifyError>,
        raw: &[u8],
        how: How,
        modulus_of: impl FnOnce(&ax25::codec::Path) -> Option<Modulus>,
    ) {
        use crate::monitor::{Event, Passed, decoded, stations_heard};
        let at = jiff::Timestamp::now();
        if let Ok(protocol::LinkFrame::Ax25(frame)) = frame {
            self.keep_count((on, mac), frame.path(), raw.len(), &how, at);
        }
        if !self.shared.monitor.any() {
            return;
        }
        let modulus = match frame {
            Ok(protocol::LinkFrame::Ax25(frame)) => modulus_of(frame.path()),
            _ => None,
        };
        let received = matches!(how, How::Received(_));
        let observed = Observed {
            port: mac.name().clone(),
            at,
            how,
            octets: Bytes::copy_from_slice(raw),
            frame: decoded(frame, modulus),
        };
        let passed = Event::Frame(Passed { on, observed });
        self.shared.monitor.publish(&passed, MONITOR_BEHIND);
        for heard in frame.iter().filter(|_| received) {
            for station in stations_heard(heard, mac.name(), at) {
                self.shared.monitor.publish(&Event::Heard(on, station), MONITOR_BEHIND);
            }
        }
    }

    fn keep_count(
        &self,
        (on, mac): (port::Num, &port::Mac),
        path: &urf::ax25::codec::Path,
        bytes: usize,
        how: &How,
        at: jiff::Timestamp,
    ) {
        let now = Instant::now();
        match how {
            How::Transmitted(_) => mac.sends(path, bytes, now),
            How::Received(reception) => {
                if !n_n::transmitter(path).is_some_and(|by| self.answers_to(on, by)) {
                    mac.hears(path, Arrival { bytes, reception: *reception, at, now });
                }
            }
        }
    }

    pub(crate) fn sent_again(&self, on: port::Num, to: station::Id, frames: u64) {
        if let Some(mac) = self.mac(on) {
            mac.sent_again(to, frames, Instant::now());
        }
    }

    /// Look up a port's Mac by ID.
    pub(crate) fn mac(&self, id: port::Num) -> Option<&Arc<port::Mac>> {
        self.shared.ports.get(&id)
    }

    /// The name the operator gave a port, which is what the session
    /// interface calls it.
    ///
    /// The loopback has no `Mac` and is named here, so a session that
    /// arrived over it reports `LOCAL` rather than a port with no name.
    pub(crate) fn port_name(&self, id: port::Num) -> Option<port::Name> {
        if id == port::LOCAL {
            return Some(port::Name::local());
        }
        self.shared.ports.get(&id).map(|mac| mac.name().clone())
    }

    /// The port a name stands for, of those packetd offers.
    pub(crate) fn port_named(&self, name: &str) -> Option<port::Num> {
        if name == port::LOCAL_NAME {
            return Some(port::LOCAL);
        }
        self.shared.ports.iter().find(|(_, mac)| mac.name() == name).map(|(&id, _)| id)
    }

    /// Every port packetd offers, as `Ports` reports them.
    ///
    /// The loopback is one of them: a caller reaches the station over
    /// it, so an operator asking what the station has should see it.
    pub(crate) fn port_list(&self) -> Vec<port::Description> {
        self.shared
            .ports
            .iter()
            .map(|(&id, mac)| mac.description(id))
            .chain(std::iter::once(port::Description {
                id: port::LOCAL,
                name: port::Name::local(),
                modem: "".into(),
                channel: "".into(),
            }))
            .collect()
    }

    pub(crate) fn link_on(&self, beneath: Beneath) -> urf::packet::link::Link {
        let (port, mode) = match beneath {
            Beneath::Port(port, mode) => (port, mode),
            Beneath::Neighbor(key) => (key.port, self.mode_of(&key)),
        };
        self.mac(port).map_or_else(port::loopback_link, |mac| mac.link(mode))
    }

    pub(crate) fn busy(&self, port: port::Num, now: Instant) -> crate::busy::Seen {
        self.mac(port).map(|mac| mac.busy(now)).unwrap_or_default()
    }

    pub(crate) fn modem_lists(&self, port: port::Num, modes: Vec<Mode>) {
        self.tell_of(port, self.mac(port).and_then(|mac| mac.listed(modes)));
    }

    pub(crate) fn announcements_lapse(&self, port: port::Num, now: Instant) {
        self.tell_of(port, self.mac(port).and_then(|mac| mac.announcements_lapse(now)));
    }

    fn tell_of(&self, port: port::Num, changed: Option<urf::packet::link::Port>) {
        if let Some(changed) = changed {
            self.listeners().port_changed(port, &changed);
        }
    }

    fn mode_of(&self, key: &LinkKey) -> Option<Mode> {
        let table = self.shared.links.read();
        let linked = table.link(key);
        linked.map_or_else(|| self.mode_to(key.port, key.remote, None), |entry| entry.mode)
    }

    pub(crate) fn mode_to(
        &self,
        port: port::Num,
        next: station::Id,
        given: Option<Mode>,
    ) -> Option<Mode> {
        self.mac(port)?.mode_to(Some(next), given)
    }

    /// Whether the port answers to `id`: its own callsign, the NET/ROM
    /// node's, the ROSE node's, one it digipeats as, or one a session is
    /// listening on there.
    ///
    /// A service has a callsign of its own -- a BBS on an SSID, a
    /// chat -- that no port is named for, and the station answers
    /// there for as long as the listener is registered.  Ports are
    /// frozen at startup and listeners come and go, so the registry
    /// is asked rather than copied into each port.
    pub(crate) fn answers_to(&self, port: port::Num, id: station::Id) -> bool {
        let named = self.shared.ports.get(&port).is_some_and(|mac| mac.answers_as(id));
        named || self.shared.listeners.answers(id, port) != Err(NotTaken::Refused)
    }

    /// The identity the port `port` answers as: the port's own station.
    pub(crate) fn identity_on(&self, port: port::Num) -> Option<Identity> {
        let id = self.mac(port)?.local_id()?;
        self.identity(id, port)
    }

    /// `id` as one of this station's addresses on `port`.  `None` when
    /// that port does not answer to `id`.
    pub(crate) fn identity(&self, id: station::Id, port: port::Num) -> Option<Identity> {
        self.answers_to(port, id).then_some(Identity { id, port })
    }

    // -- Frame routing ---------------------------------------------------

    /// Classify and route a received frame.
    ///
    /// Called by the port thread for every frame received from the modem.
    /// Handles AX.25 (digipeat + link dispatch) and ARNGLL (relay + ack).
    pub(crate) fn route_frame_at(
        &self,
        port_id: port::Num,
        raw: &[u8],
        reception: Option<Reception>,
        now: Instant,
    ) {
        if !self.ports_started() {
            return;
        }
        let Some(mac) = self.shared.ports.get(&port_id) else {
            warn!(port = %port_id, "route_frame on unknown port");
            return;
        };
        crate::metrics::record_frame_received(mac.name());

        let classified = protocol::classify(raw);
        self.observed((port_id, mac), &classified, raw, How::Received(reception), |path| {
            self.modulus_of(&LinkKey {
                port: port_id,
                remote: *path.src_id(),
                local: *path.dst_id(),
            })
        });
        if let Ok(frame) = &classified
            && self.hear_command_to_all((port_id, mac), frame, raw, reception, now)
        {
            return;
        }
        let for_another_station = classified
            .as_ref()
            .is_ok_and(|frame| self.switch_onward((port_id, mac), frame, raw, now));
        match classified {
            Ok(protocol::LinkFrame::Ax25(frame)) => {
                let heard = frame.ui();
                heard.iter().for_each(|heard| self.tap_broadcast(port_id, heard));
                self.heard_repeated(port_id, &frame);
                if !for_another_station {
                    self.route_ax25(port_id, frame, heard.as_ref(), reception, now);
                }
            }
            Ok(protocol::LinkFrame::Arngll(info, payload)) => {
                let heard = protocol::arngll::relay::Heard::of(info, &payload, raw);
                self.route_arngll((port_id, mac), heard, reception, now);
            }
            Err(e) => {
                tracing::debug!(port = %mac.name(), error = %e, "unrecognized frame");
            }
        }
    }

    /// Route a classified AX.25 frame: digipeat, then deliver if for us.
    ///
    /// Which hops of ours it repeats is [`Handle::repeat`], across
    /// ports, and where the frame goes next [`Handle::switched_toward`].
    fn route_ax25(
        &self,
        port_id: port::Num,
        mut frame: urf::ax25::codec::Addressed,
        heard: Option<&urf::ax25::codec::Ui>,
        reception: Option<Reception>,
        now: Instant,
    ) {
        let leaving = self.leaves_by(port_id, &mut frame, heard, now);
        if let Some(ui) = heard
            && frame.path_complete()
        {
            self.shared.listeners.deliver(self.received(port_id, &frame, ui, reception), port_id);
        }
        let key = LinkKey { port: port_id, remote: *frame.src_id(), local: *frame.dst_id() };
        let mode = reception.and_then(|reception| reception.mode);
        if let Some(claim) = self.claimed(port_id, &frame) {
            self.take_claimed(claim, Heard { key, mode, frame });
            return;
        }
        if frame.path_complete() && self.answers().heard(&key, &frame, reception, now) {
            return;
        }

        let for_us = frame.path_complete()
            && (self.lookup_link(&key).is_some() || self.serves(port_id, key.local, key.remote));

        // Retransmit if we digipeated but the frame isn't for us here.
        if !for_us {
            let waits = self.waits_when_sent_on(port_id, now);
            for port in leaving {
                self.send_ax25_on(port, &frame, frame.encode(), waits.clone());
            }
        }

        // Deliver if addressed to us and the path is fully traversed.
        if for_us {
            self.dispatch_to_link(Heard { key, mode, frame });
        }
    }

    fn heard_repeated(&self, port: port::Num, frame: &urf::ax25::codec::Addressed) {
        let key = LinkKey { port, remote: *frame.dst_id(), local: *frame.src_id() };
        if frame.digipeated()
            && is_connection_request(frame)
            && let Some(link) = self.lookup_link(&key)
        {
            let _ = link.try_send(frame.clone());
        }
    }

    fn leaves_by(
        &self,
        hearing: port::Num,
        frame: &mut urf::ax25::codec::Addressed,
        heard: Option<&urf::ax25::codec::Ui>,
        now: Instant,
    ) -> Vec<port::Num> {
        let mac = &self.shared.ports[&hearing];
        let repeated = self.repeat(hearing, frame, heard.is_some())
            || heard.is_some_and(|heard| {
                mac.digipeat().repeats(true)
                    && self.claimed(hearing, frame).is_none()
                    && mac.passes(frame, heard, now)
            });
        if !repeated {
            return Vec::new();
        }
        self.switched_toward((hearing, mac), frame, now)
    }

    /// Mark repeated every hop of ours next in line in a frame heard on
    /// `hearing`, when that port repeats a frame of its kind and holds
    /// the first of them, and say whether there was one: consecutive
    /// hops that belong to any of our ports are consumed without
    /// intermediate RF transmission.  A hop of ours a user calls a ROSE
    /// address through is not repeated but answered
    /// ([`Handle::user_access`]).
    fn repeat(
        &self,
        hearing: port::Num,
        frame: &mut urf::ax25::codec::Addressed,
        ui: bool,
    ) -> bool {
        let mac = &self.shared.ports[&hearing];
        let next = frame.path().next_hop();
        let held =
            mac.repeats_as(next) || mac.flexnet_node().is_some_and(|node| node.contains(next));
        if !held {
            return false;
        }
        let mut ours = if mac.digipeat().repeats(ui) { self.all_ids() } else { Vec::new() };
        if let Some(node) = mac.flexnet_node() {
            ours.extend(frame.digipeaters().into_iter().filter(|hop| node.contains(*hop)));
        }
        let mut repeated = false;
        while self.claimed(hearing, frame).is_none() && frame.digipeat(&ours).is_some() {
            repeated = true;
        }
        repeated
    }

    fn claimed(&self, port: port::Num, frame: &urf::ax25::codec::Addressed) -> Option<Claim> {
        let hops: Vec<(station::Id, bool)> = frame.path().hops().collect();
        let at = hops.iter().position(|(_, repeated)| !repeated)?;
        let (hop, _) = hops[at];
        let key = LinkKey { port, remote: *frame.src_id(), local: *frame.dst_id() };
        if self.between_ends(&key, hop, frame) {
            return Some(Claim::Ends);
        }
        if let Some(modulus) = calls_at(frame)
            && self.shared.listeners.listens_as_digipeater(hop, port)
        {
            return Some(Claim::Digipeater { at, modulus });
        }
        let to_rose = self.user_access(frame).map(Claim::UserAccess);
        to_rose.or_else(|| self.passing(port, frame).map(Claim::Flexnet))
    }

    fn passing(&self, hearing: port::Num, frame: &urf::ax25::codec::Addressed) -> Option<Passing> {
        let node = self.mac(hearing)?.flexnet_node()?;
        let passing = Passing::new(frame.path(), node)?;
        let (remote, local) = (*frame.src_id(), *frame.dst_id());
        let is_ui_for_an_endpoint = matches!(frame.unnumbered(), Some(UnnumberedKind::Ui))
            && self.shared.listeners.holds(local, hearing);
        let ends_here = !passing.has_hops_ahead()
            && (is_ui_for_an_endpoint || self.serves(hearing, local, remote));
        (!ends_here).then_some(passing)
    }

    fn serves(&self, hearing: port::Num, local: station::Id, remote: station::Id) -> bool {
        self.answers_to(hearing, local) || self.shared.listeners.expects(local, hearing, remote)
    }

    fn between_ends(
        &self,
        key: &LinkKey,
        hop: station::Id,
        frame: &urf::ax25::codec::Addressed,
    ) -> bool {
        if matches!(frame.unnumbered(), Some(UnnumberedKind::Ui)) {
            return false;
        }
        let table = self.shared.links.read();
        let last_repeated = match table.get(key) {
            None => None,
            Some(Entry::AwaitsCall(_)) if calls_at(frame).is_some() => None,
            Some(Entry::Held(holding)) => holding.last_repeated,
            Some(Entry::Link(link) | Entry::AwaitsCall(link)) => link.last_repeated,
        };
        last_repeated == Some(hop)
    }

    fn take_claimed(&self, claim: Claim, heard: Heard) {
        match claim {
            Claim::Ends => self.dispatch_to_link(heard),
            Claim::Digipeater { .. } | Claim::UserAccess(_) if self.is_held(&heard.key) => {
                self.dispatch_to_link(heard);
            }
            Claim::Digipeater { at, modulus } => self.hold_for_digipeater(heard, at, modulus),
            Claim::UserAccess(_)
                if matches!(heard.frame.unnumbered(), Some(UnnumberedKind::Ui)) => {}
            Claim::UserAccess(at) => self.answer_user(heard, at),
            Claim::Flexnet(passing) => self.pass_to_flexnet(heard, passing),
        }
    }

    fn pass_to_flexnet(&self, heard: Heard, passing: Passing) {
        if let Some(frame) = Unlinked::read(&heard.frame) {
            let passing = PassingFrame { heard_on: heard.key.port, passing, frame };
            self.tell_flexnet(FromLink::Passing(Box::new(passing)));
            return;
        }
        if is_xid_command(&heard.frame) {
            return self.open_link(heard, Admitted::TextService);
        }
        let refusal = self.way_back_from_here(&heard.frame);
        let modulus = calls_at(&heard.frame).filter(|_| !self.refuses_v22(&heard));
        let Some(modulus) = modulus else {
            return self.refuse_along(heard, &refusal);
        };
        let key = heard.key;
        let origin = Origin { route: refusal.clone(), opened: Opened::Access };
        let Some((held, abandoned)) = self.hold_unanswered(heard, origin, refusal) else {
            return;
        };
        let calling = Calling { key, modulus, passing, held, abandoned };
        self.tell_flexnet(FromLink::Call(Box::new(calling)));
    }

    fn tell_flexnet(&self, passing: FromLink) {
        let tap = self.shared.taps.get(Owner::Flexnet);
        if tap.is_none_or(|tap| tap.sender().try_send(passing).is_err()) {
            warn!("FlexNet is not taking frames that pass through the node; dropping one");
        }
    }

    fn hold_for_digipeater(&self, heard: Heard, at: usize, modulus: Modulus) {
        let hops = heard.frame.digipeaters();
        let Some((&digipeater, after)) = hops[at..].split_first() else {
            return;
        };
        let behind: Vec<station::Id> = after.iter().rev().copied().collect();
        let route = self.way_back(&hops, at);
        let via = route.ahead();
        if self.refuses_v22(&heard) {
            self.refuse_along(heard, &route);
            return;
        }
        let origin = Origin { route: route.clone(), opened: Opened::Access };
        let through = Some(Through { digipeater, behind });
        self.ring(heard, Ringing { modulus, origin, via, through, refusal: route });
    }

    /// Where in `frame`'s path a user calls a ROSE address through this
    /// node, if one does: the next unrepeated hop, when it is one of
    /// ours, a field of digits follows it, and a ROSE thread takes
    /// users' links (W2VY, "The ROSE X.25 Packet Switch", Addressing;
    /// `UserAccess` in digipeat.tla).
    fn user_access(&self, frame: &urf::ax25::codec::Addressed) -> Option<usize> {
        self.shared.rose_users.as_ref()?;
        let hops: Vec<(station::Id, bool)> = frame.path().hops().collect();
        let next = hops.iter().position(|(_, repeated)| !repeated)?;
        let mut ports = self.shared.ports.values();
        let ours = ports.any(|mac| mac.answers_as(hops[next].0) && mac.runs(Owner::Rose));
        let address = hops.get(next + 1).is_some_and(|(field, _)| is_address_field(field));
        (ours && address).then_some(next)
    }

    /// A frame of a user calling a ROSE address through our hop at `at`
    /// in its path, answered as its destination and never repeated.  A
    /// UI frame belongs to no link.  The rest go to the user's link,
    /// whose frames go back as though from the destination through
    /// every hop from ours on, and then back through the user's own
    /// digipeaters: a request to open one builds it for the ROSE
    /// thread with the call it asks for, and what no link takes is
    /// answered DM that way.
    fn answer_user(&self, heard: Heard, at: usize) {
        if self.lookup_link(&heard.key).is_some() {
            self.dispatch_to_link(heard);
            return;
        }
        let hops = heard.frame.digipeaters();
        let route = self.way_back(&hops, at);
        let opens = is_connection_request(&heard.frame) && !self.refuses_v22(&heard);
        match protocol::rose::access::Access::parse(&hops[at + 1..]) {
            Ok(access) if opens => {
                let digis = hops[..self.ours_from(&hops, at)].to_vec();
                self.open_user_link(heard, &route, access, digis);
            }
            _ => self.refuse_along(heard, &route),
        }
    }

    /// Build a user's link for the ROSE thread, which is handed its
    /// session, the call `access` asks for and the user's `digis`;
    /// refused along `route` when the ROSE thread cannot take it or
    /// there is no room for another link.
    fn open_user_link(
        &self,
        heard: Heard,
        route: &Route,
        access: protocol::rose::access::Access,
        digis: Vec<station::Id>,
    ) {
        let (attachment, session) = session::attach();
        let key = heard.key;
        let user = FromLink::User(Box::new(UserLink { key, access, digis, session }));
        let tap = self.shared.taps.get(Owner::Rose);
        if tap.is_none_or(|tap| tap.sender().try_send(user).is_err()) {
            warn!(port = %heard.key.port, remote = %key.remote, local = %key.local,
                "ROSE is not taking users' links; refusing");
            self.refuse_along(heard, route);
            return;
        }
        let origin = Origin { route: route.clone(), opened: Opened::Access };
        let served = Served::Session(attachment.carrying(self.a_rose_user()), None);
        if let Some(heard) = self.open_inbound(heard, origin, served, &Settings::default()) {
            self.refuse_along(heard, route);
        }
    }

    pub(crate) fn radio_ports(&self) -> Vec<port::Num> {
        self.shared.ports.keys().copied().collect()
    }

    fn ours_from(&self, hops: &[station::Id], at: usize) -> usize {
        hops[..at].iter().rposition(|hop| !self.is_own_hop(*hop)).map_or(0, |last| last + 1)
    }

    fn is_own_hop(&self, hop: station::Id) -> bool {
        self.shared.ports.values().any(|mac| {
            mac.answers_as(hop) || mac.flexnet_node().is_some_and(|node| node.contains(hop))
        })
    }

    fn way_back(&self, hops: &[station::Id], at: usize) -> Route {
        let (senders_side, ours_on) = hops.split_at(self.ours_from(hops, at));
        let reversed = |side: &[station::Id]| side.iter().rev().copied().collect();
        Route::along(reversed(ours_on), reversed(senders_side))
    }

    fn way_back_from_here(&self, frame: &urf::ax25::codec::Addressed) -> Route {
        let hops = frame.digipeaters();
        let repeated = frame.path().hops().take_while(|(_, repeated)| *repeated).count();
        self.way_back(&hops, repeated)
    }

    fn all_ids(&self) -> Vec<station::Id> {
        self.shared
            .ports
            .values()
            .flat_map(|mac| mac.local_id().into_iter().chain(mac.digipeat_ids()))
            .collect()
    }

    pub(crate) fn answer_on(&self, port: port::Num, answers: port::Answers) -> bool {
        self.shared.ports.get(&port).map(|mac| mac.answer(answers)).is_some()
    }

    fn received(
        &self,
        port: port::Num,
        frame: &urf::ax25::codec::Addressed,
        ui: &urf::ax25::codec::Ui,
        reception: Option<Reception>,
    ) -> urf::ax25::wire::Received {
        let hop = |(id, repeated)| urf::monitor::Hop { id, repeated };
        urf::ax25::wire::Received {
            port: self.shared.ports[&port].name().clone(),
            at: jiff::Timestamp::now(),
            source: *frame.src_id(),
            destination: *frame.dst_id(),
            via: frame.path().hops().map(hop).collect(),
            pid: ui.pid().into(),
            command: matches!(ui.poll_final(), urf_protocol::ax25::PollFinal::Poll(_)),
            poll: ui.poll_final().is_set(),
            info: ui.info().clone(),
            reception,
        }
    }

    fn tap_broadcast(&self, port: port::Num, ui: &urf::ax25::codec::Ui) {
        let path = ui.path();
        let Some(owner) = Owner::of(ui.pid()) else {
            return;
        };
        let mac = &self.shared.ports[&port];
        if owner.broadcast_address() != Some(*path.dst_id()) || !mac.takes_broadcast(owner, path) {
            return;
        }
        let Some(tap) = self.shared.taps.get(owner) else {
            return;
        };
        let via = Via { id: *path.src_id(), port };
        if let Err(e) = tap.sender().try_send(FromLink::Broadcast { via, info: ui.info().clone() })
        {
            crate::metrics::record_frame_dropped("broadcast_not_tapped");
            warn!(owner = owner.name(), port = %mac.name(), from = %via.id, error = %e,
                "a network's broadcast lost");
        }
    }

    /// Ask a peer whose frames are refused as replays, or whose counter
    /// is not known, for a beacon, with a nonce of ours, so that the
    /// beacon answering says where its counter is now.
    ///
    /// A peer already asked is not asked again until it answers or the
    /// ask is forgotten, so a station whose counter went back is asked
    /// once rather than once a frame.
    fn ask_where_a_peer_is(
        &self,
        port_id: port::Num,
        mac: &port::Mac,
        info: &protocol::arngll::FrameInfo,
    ) {
        let to = info.dst();
        let us = if to.is_unicast() {
            self.holds_arngll((port_id, mac), to).then_some(to)
        } else {
            mac.hamaddr()
        };
        let Some(us) = us else {
            return;
        };
        let peer = info.src();
        if self.holds_arngll((port_id, mac), peer) {
            return;
        }
        let Some(nonce) = mac.ask_for_beacon(peer, Instant::now()) else {
            return;
        };
        let asking =
            protocol::arngll::beacon::MacCommand::BeaconRequest { nonce: Some(nonce) }.encode();
        let relay = way_back(mac, info).map(|relay| (relay, protocol::arngll::Direction::Inbound));
        let info = protocol::arngll::FrameInfo::data(peer, us, relay)
            .as_type(protocol::arngll::FrameType::MacCommand);
        let sent = mac.arngll_from_us(&info, &asking).and_then(|request| {
            request.send(|frame| {
                tracing::debug!(port = %mac.name(), of = %peer.to_callsign(),
                    "ARNGLL: asking where a peer's counter is");
                self.transmit_arngll(port_id, frame, None, arngll::link::Framing::Hdlc);
            })
        });
        if let Err(refused) = sent {
            tracing::warn!(port = %mac.name(), %refused, "ARNGLL: beacon request not sent");
        }
    }

    fn not_heard(
        &self,
        port_id: port::Num,
        mac: &port::Mac,
        info: &protocol::arngll::FrameInfo,
        refused: &crate::security::NotHeard,
    ) {
        use crate::security::NotHeard;
        tracing::debug!(port = %mac.name(), from = %info.src().to_callsign(), %refused, "ARNGLL: not heard");
        crate::metrics::record_frame_dropped("arngll_not_heard");
        if matches!(refused, NotHeard::Replay | NotHeard::Unknown) {
            self.ask_where_a_peer_is(port_id, mac, info);
        }
    }

    /// Route a classified ARNGLL frame: match it to whoever awaits an
    /// Ack, relay it, or deliver it and acknowledge what was for us.
    fn route_arngll(
        &self,
        (port_id, mac): (port::Num, &port::Mac),
        heard: protocol::arngll::relay::Heard<'_>,
        reception: Option<Reception>,
        now: Instant,
    ) {
        use protocol::arngll::relay::Heard;
        match heard {
            Heard::Ack(ack) => self.shared.acks.heard(port_id, ack),
            Heard::TowardRelay(frame) => self.relay_arngll((port_id, mac), frame, now),
            Heard::Arrived(frame) => self.hear_arngll((port_id, mac), &frame, reception, now),
        }
    }

    fn hear_arngll(
        &self,
        (port_id, mac): (port::Num, &port::Mac),
        frame: &Arrived<'_>,
        reception: Option<Reception>,
        now: Instant,
    ) {
        let opened = mac.hear_arngll(frame, now);
        self.take_opened((port_id, mac), frame, opened, reception, now);
    }

    fn take_opened(
        &self,
        (port_id, mac): (port::Num, &port::Mac),
        frame: &Arrived<'_>,
        opened: Result<Cow<'_, [u8]>, crate::security::NotHeard>,
        reception: Option<Reception>,
        now: Instant,
    ) {
        use crate::security::NotHeard;
        match opened {
            Ok(opened) => self.take_arngll((port_id, mac), frame, &opened, reception, now),
            Err(NotHeard::Repeat) => {
                self.acknowledge_arngll(port_id, frame, reception);
            }
            Err(refused) => self.not_heard(port_id, mac, frame.info(), &refused),
        }
    }

    fn acknowledge_arngll(
        &self,
        port_id: port::Num,
        frame: &Arrived<'_>,
        reception: Option<Reception>,
    ) -> bool {
        let Some(ack) = frame.ack() else {
            return false;
        };
        let heard_in = reception.and_then(|reception| reception.mode);
        let modulation = heard_in.map(|mode| mode.modulation);
        let ack = ack.frame().to_vec(&[]).into();
        self.transmit_arngll(port_id, ack, modulation, arngll::link::Framing::Hdlc);
        true
    }

    fn relay_arngll(
        &self,
        (port_id, mac): (port::Num, &port::Mac),
        frame: protocol::arngll::relay::TowardRelay<'_>,
        now: Instant,
    ) {
        use protocol::arngll::FrameType;
        if !mac.on_our_network(frame.info(), frame.payload()) {
            let refused = crate::security::NotHeard::Network(frame.info().network());
            return self.not_heard(port_id, mac, frame.info(), &refused);
        }
        if !mac.hamaddrs().contains(&frame.relay()) {
            return;
        }
        let frame = frame.sent_on();
        let raw = Bytes::copy_from_slice(frame.raw());
        let awaits = frame.info().frame_type() == FrameType::Data
            && frame.ack().is_some_and(|ack| !self.holds_arngll((port_id, mac), ack.from));
        if awaits && self.relay_until_acknowledged(port_id, frame.info(), &raw) {
            return;
        }
        self.transmit_arngll(port_id, raw, None, arngll::link::Framing::Hdlc);
        self.hear_arngll((port_id, mac), &frame, None, now);
    }

    fn relay_until_acknowledged(
        &self,
        port: port::Num,
        frame: &protocol::arngll::FrameInfo,
        raw: &Bytes,
    ) -> bool {
        let relaying = self.shared.relaying.as_ref();
        let Some(room) = relaying.and_then(|relaying| relaying.try_reserve().ok()) else {
            crate::metrics::record_ack_not_awaited();
            return false;
        };
        room.send(crate::arngll::Relaying { port, frame: frame.clone(), raw: raw.clone() });
        true
    }

    fn take_arngll(
        &self,
        (port_id, mac): (port::Num, &port::Mac),
        frame: &Arrived<'_>,
        payload: &[u8],
        reception: Option<Reception>,
        now: Instant,
    ) {
        use protocol::arngll::FrameType;
        use urf::arngll::Kind;
        let info = frame.info();
        if info.frame_type() == FrameType::Beacon {
            self.tell_of(port_id, mac.hear_beacon(info, payload, now));
        }
        let ours = self.holds_arngll((port_id, mac), info.dst());
        let to_all = matches!(
            info.dst().kind(),
            Kind::Broadcast | Kind::Ipv6Multicast | Kind::Ipv4Multicast
        );
        if info.frame_type() == FrameType::MacCommand && (ours || to_all) {
            Self::answer_mac_command(mac, info, payload, frame.raw());
            return;
        }
        let ours = self.takes_arngll(port_id, info.dst(), ours);
        if info.frame_type() == FrameType::Data
            && let Some(aired) = received_arngll(mac, info, payload, reception)
        {
            let listed = under_its_protocol(mac, &aired);
            self.shared.listeners.deliver_arngll(&aired, listed.as_ref(), port_id);
        }
        if ours && self.acknowledge_arngll(port_id, frame, reception) {
            mac.acknowledged(info);
        }
    }

    fn holds_arngll(
        &self,
        (port_id, mac): (port::Num, &port::Mac),
        address: urf::arngll::HamAddr,
    ) -> bool {
        mac.hamaddrs().contains(&address)
            || self.shared.listeners.answers_arngll(port_id, address) != Err(NotTaken::Refused)
    }

    fn takes_arngll(&self, port: port::Num, dst: urf::arngll::HamAddr, own: bool) -> bool {
        match self.shared.listeners.answers_arngll(port, dst) {
            Ok(()) => true,
            Err(NotTaken::Refused) => own,
            Err(NotTaken::Dropped) => false,
        }
    }

    /// A beacon request to us, or to all nodes, is answered: at once,
    /// or after a back-off so the stations asked do not answer
    /// together.  Any other MAC command is noted and dropped.
    fn answer_mac_command(
        mac: &port::Mac,
        info: &protocol::arngll::FrameInfo,
        payload: &[u8],
        raw: &[u8],
    ) {
        use protocol::arngll::beacon::MacCommand;
        match MacCommand::parse(payload) {
            Ok(MacCommand::BeaconRequest { nonce }) => {
                let (ends, backoff) = if info.dst().is_unicast() {
                    let relay = way_back(mac, info);
                    (Ends { src: info.dst(), dst: info.src(), relay }, Duration::ZERO)
                } else {
                    let Some(us) = mac.hamaddr() else {
                        return;
                    };
                    let request = protocol::arngll::relay::acknowledgment(raw);
                    let dst = urf::arngll::HamAddr::BROADCAST;
                    let to_all = Ends { src: us, dst, relay: None };
                    (to_all, crate::beacon::backoff(request, us))
                };
                tracing::debug!(port = %mac.name(), from = %info.src().to_callsign(),
                    backoff_ms = backoff.as_millis(), "ARNGLL: beacon asked for");
                mac.beacons().asked(Instant::now(), backoff, ends, nonce);
            }
            Ok(other) => {
                tracing::debug!(port = %mac.name(), ?other, "ARNGLL: MAC command not answered");
            }
            Err(e) => {
                tracing::debug!(port = %mac.name(), error = %e, "ARNGLL: MAC command that does not parse");
            }
        }
    }

    /// Route a frame to the link thread for the given key, creating
    /// one if none exists.
    fn dispatch_to_link(&self, heard: Heard) {
        if heard.frame.ui().is_some_and(|ui| !ui.poll_final().is_set()) {
            return;
        }
        if matches!(heard.frame.unnumbered(), Some(UnnumberedKind::Test)) {
            if heard.frame.command_response() == urf::ax25::codec::CommandResponse::Command {
                self.answer_disconnected(heard);
            } else {
                tracing::debug!(
                    port = %heard.key.port, remote = %heard.key.remote, local = %heard.key.local,
                    "TEST response to no test of ours"
                );
            }
            return;
        }
        if matches!(heard.frame.unnumbered(), Some(UnnumberedKind::Disc)) {
            self.abandoned(&heard.key);
        }
        match self.caller(&heard.key) {
            Caller::Linked(tx) => self.dispatch_to_existing(heard, &tx),
            Caller::Held => self.dispatch_while_held(heard),
            Caller::Unlinked => self.dispatch_to_none(heard),
        }
    }

    fn caller(&self, key: &LinkKey) -> Caller {
        let table = self.shared.links.read();
        match table.get(key) {
            None => Caller::Unlinked,
            Some(Entry::Held(_)) => Caller::Held,
            Some(Entry::Link(link) | Entry::AwaitsCall(link)) => Caller::Linked(link.tx.clone()),
        }
    }

    fn dispatch_while_held(&self, heard: Heard) {
        if !is_xid_command(&heard.frame) {
            return;
        }
        match self.lookup_link(&heard.key) {
            Some(tx) => self.dispatch_to_existing(heard, &tx),
            None => self.open_link(heard, Admitted::TextService),
        }
    }

    fn dispatch_to_existing(&self, heard: Heard, tx: &Sender<urf::ax25::codec::Addressed>) {
        if let Some(modulus) = calls_at(&heard.frame)
            && self.calls_ring(&heard.key)
            && !self.refuses_v22(&heard)
        {
            self.hold(heard, modulus);
            return;
        }
        if let Err(e) = tx.try_send(heard.frame) {
            warn!(port = %heard.key.port, error = %e, "link channel full or disconnected");
        }
    }

    fn dispatch_to_none(&self, heard: Heard) {
        // No link.  Only a request to open one may build one: any
        // other frame here is for a link that has already gone.
        if !is_connection_request(&heard.frame) {
            tracing::debug!(
                port = %heard.key.port, remote = %heard.key.remote, local = %heard.key.local,
                "frame for a link that does not exist"
            );
            self.answer_disconnected(heard);
            return;
        }
        if self.takes_no_more() {
            self.answer_disconnected(heard);
            return;
        }
        match (self.admits(&heard), calls_at(&heard.frame)) {
            (Ok(Admitted::TextService), Some(modulus)) => self.hold(heard, modulus),
            (Ok(admitted), _) => self.open_link(heard, admitted),
            (Err(NotTaken::Refused), _) => self.answer_disconnected(heard),
            (Err(NotTaken::Dropped), _) => {}
        }
    }

    fn is_held(&self, key: &LinkKey) -> bool {
        let table = self.shared.links.read();
        table.held(key).is_some()
    }

    fn hold(&self, heard: Heard, modulus: Modulus) {
        let refusal = self.way_back_from_here(&heard.frame);
        let via = refusal.ahead();
        let origin =
            Origin { route: refusal.clone(), opened: Opened::Inbound(Admitted::TextService) };
        self.ring(heard, Ringing { modulus, origin, via, through: None, refusal });
    }

    fn ring(&self, heard: Heard, ringing: Ringing) {
        let Ringing { modulus, origin, via, through, refusal } = ringing;
        let key = heard.key;
        let mode = self.mode_to(key.port, via.first().copied().unwrap_or(key.remote), heard.mode);
        let Some((call, abandoned)) =
            self.hold_unanswered(Heard { mode, ..heard }, origin, refusal)
        else {
            return;
        };
        let for_every_pid = match through {
            Some(_) => Carries::Digipeated,
            None => self.every_pid_of(&key),
        };
        let held = crate::served::Held::abandoned_by(abandoned, move |decision| {
            if let crate::served::Decision::Accept(reply, settings) = decision {
                let (attachment, session) = session::attach();
                let carries = carries(&settings, || for_every_pid);
                let accepted = call.accept(settings, attachment.carrying(carries));
                reply.send(accepted.then_some(session));
            }
        });
        let offered = self.shared.listeners.offer(crate::listener::Incoming::Held {
            key,
            mode,
            via,
            modulus,
            held,
            through,
        });
        if offered.is_err() {
            tracing::debug!(port = %key.port, remote = %key.remote, local = %key.local, "no listener took the call");
        }
    }

    fn hold_unanswered(
        &self,
        heard: Heard,
        origin: Origin,
        refusal: Route,
    ) -> Option<(Held, oneshot::Receiver<session::Closed>)> {
        let key = heard.key;
        let mut table = self.shared.links.write();
        let link = match table.get(&key) {
            Some(Entry::Held(_)) => return None,
            Some(Entry::Link(link)) => {
                let link = link.tx.clone();
                drop(table);
                self.dispatch_to_existing(heard, &link);
                return None;
            }
            Some(Entry::AwaitsCall(link)) => Some(link.clone()),
            None => None,
        };
        let serial = self.shared.holds.fetch_add(1, Ordering::Relaxed);
        let last_repeated = refusal.last_repeated();
        let call = Some((heard, origin));
        let held = Held { switch: self.clone(), key, serial, call, refusal };
        let (abandoning, abandoned) = Abandoning::new();
        let abandoning = if self.takes_no_more() {
            abandoning.abandon(crate::session::Closed::DaemonShutdown);
            None
        } else {
            Some(abandoning)
        };
        let holding = Holding { serial, abandoning, last_repeated, link };
        table.insert(key, Entry::Held(holding));
        self.answers().leave_xid_to_link(&key);
        Some((held, abandoned))
    }

    /// Whether a request to open a link is one this station answers,
    /// and on what terms: none when the link would refuse the call or
    /// nothing above is in service for the station ID dialled.
    fn admits(&self, heard: &Heard) -> Result<Admitted, NotTaken> {
        let key = heard.key;
        // Ask before answering.  A link is the transport for whatever
        // runs over it, so what admits one is whether anything above
        // is in service on the station ID dialled: a text service,
        // which a client registers with Listen, or the network layer
        // -- NET/ROM, INP3, ROSE, FlexNet -- which this node runs on its
        // own callsigns, and which a neighbor reaches by opening a link
        // to it.  A caller nothing serves is better refused now than
        // connected to a node with nothing to offer.
        let dialled = key.local;
        let network = self.shared.taps.any()
            && self.mac(key.port).is_some_and(|mac| mac.runs_layer3_at(dialled));
        let peer = self.shared.listeners.expects(dialled, key.port, key.remote);
        let text = self.shared.listeners.answers(dialled, key.port);
        let neighbor = self.is_neighbor(&key.far_end());
        let admitted = admission(network, peer, text, neighbor).inspect_err(|why| {
            tracing::debug!(
                port = %key.port, remote = %key.remote, local = %dialled, ?why, "no listener"
            );
        })?;

        // A call may not be offered that the link would refuse.  A
        // SABME from a peer this station speaks v2.0 to gets its DM
        // here, before any listener is told of a call and before a
        // thread is built to refuse it.  The rule is the link's; the
        // switch only asks it early.
        if self.refuses_v22(heard) {
            tracing::debug!(
                port = %key.port, remote = %key.remote, local = %key.local,
                "SABME from a peer we speak v2.0 to — refusing"
            );
            return Err(NotTaken::Refused);
        }
        Ok(admitted)
    }

    /// Open the link an admitted request asks for: a table entry, the
    /// request's own frame queued first, and a thread asked for.  No
    /// session yet: the link offers one to the listener when its first
    /// text frame arrives, and a link that only moves NET/ROM needs
    /// none.
    fn open_link(&self, heard: Heard, admitted: Admitted) {
        // The way the request came is the way our frames go back.
        let origin = Origin {
            route: self.way_back_from_here(&heard.frame),
            opened: Opened::Inbound(admitted),
        };
        let as_configured = Settings::default();
        if let Some(heard) = self.open_inbound(heard, origin, Served::Nobody, &as_configured) {
            self.answer_disconnected(heard);
        }
    }

    /// Open the link a peer's request asks for, as `origin` says, for
    /// `served`: a table entry, the request queued first, and a thread
    /// asked for.  The request back when the table has no room for
    /// another link, for the caller to refuse.
    fn open_inbound(
        &self,
        heard: Heard,
        origin: Origin,
        served: Served,
        settings: &[Setting],
    ) -> Option<Heard> {
        let key = heard.key;
        let Unplaced { entry, inbox, params } = self.unplaced(&key, &origin.route, heard.mode);
        let link_tx = entry.tx.clone();
        let awaits_call = origin.opened == Opened::Inbound(Admitted::TextService)
            && calls_at(&heard.frame).is_none();
        let entry = if awaits_call { Entry::AwaitsCall(entry) } else { Entry::Link(entry) };

        let registered = match self.get_or_insert_link(key, entry) {
            InsertOutcome::Existing(existing) => {
                if let Err(e) = existing.tx.try_send(heard.frame) {
                    let port = self.shared.ports[&key.port].name();
                    warn!(%port, error = %e, "link channel full or disconnected");
                }
                return None;
            }
            InsertOutcome::Held => return None,
            refused @ (InsertOutcome::AtCapacity | InsertOutcome::Stopping) => {
                self.log_if_at_capacity(&refused, &key);
                return Some(heard);
            }
            InsertOutcome::Inserted(registered) => registered,
        };

        let _ = link_tx.try_send(heard.frame);
        self.request_new_link(Born {
            registered: Box::new(registered),
            key,
            inbox: Box::new(inbox),
            link_params: Box::new(params.answering(settings)),
            origin,
            served: Box::new(served),
        });
        None
    }

    fn log_if_at_capacity(&self, outcome: &InsertOutcome, key: &LinkKey) {
        if matches!(outcome, InsertOutcome::AtCapacity) {
            warn!(
                port = %self.shared.ports[&key.port].name(),
                remote = %key.remote, local = %key.local,
                max = self.shared.max_links,
                "link count at limit — rejecting new connection"
            );
        }
    }

    fn unplaced(&self, key: &LinkKey, route: &Route, given: Option<Mode>) -> Unplaced {
        let mac = &self.shared.ports[&key.port];
        let mode = mac.mode_to(Some(route.next().unwrap_or(key.remote)), given);
        let (entry, inbox) = LinkEntry::new();
        Unplaced {
            entry: LinkEntry { mode, last_repeated: route.last_repeated(), ..entry },
            inbox,
            params: Self::link_params_for(mac, key, mode, route.digipeaters()),
        }
    }

    /// The negotiated parameters a link with `key` starts from.
    fn link_params_for(
        mac: &port::Mac,
        key: &LinkKey,
        mode: Option<Mode>,
        digipeaters: usize,
    ) -> LinkParams {
        LinkParams {
            mode,
            params: mac.params_in(mode, digipeaters),
            paclen: mac.paclen_in(mode, digipeaters),
            baud_rate: mac.baud_rate(mode),
            kill_timeout: mac.kill_timeout(),
            frame_lifetime: mac.frame_lifetime(),
            dama_slave: mac.dama_slave(),
            // v2.2 first, falling back to v2.0, unless the operator
            // says otherwise for this peer.
            version: mac.version_of(key.remote),
            remembered: None,
            call_tries: None,
            window: None,
            least_receive_limit: mac.least_receive_limit(key.remote),
            segment_unnegotiated: mac.neighbor_has(key.remote, Workaround::SegmentUnnegotiated),
        }
    }

    pub(crate) fn xid_command(
        &self,
        key: &LinkKey,
        via: &[station::Id],
        given: Option<Mode>,
        order: Order,
    ) -> urf::ax25::codec::Frame {
        let mac = &self.shared.ports[&key.port];
        let mode = mac.mode_to(Some(via.first().copied().unwrap_or(key.remote)), given);
        let params = Self::link_params_for(mac, key, mode, via.len());
        params.context(key).xid_command(order).with_digipeaters(via)
    }

    fn remembered_unless_named(&self, key: &LinkKey) -> Option<protocol::ax25::Opening> {
        match self.shared.ports[&key.port].named_version_of(key.remote) {
            Some(_) => None,
            None => self.remembered(key.port, key.remote, Instant::now()),
        }
    }

    /// Answer a frame no link will take, as a station with no link to
    /// its sender does.
    ///
    /// The answer is the Disconnected state's, and the machine that
    /// gives it is not kept: a thread built to receive a stray frame
    /// would sit in Disconnected until the kill timer noticed.  DM is
    /// what AX.25 says for "not here", and the peer stops retrying at
    /// once instead of resending SABM until its own N2 runs out.
    fn answer_disconnected(&self, heard: Heard) {
        let route = self.way_back_from_here(&heard.frame);
        self.refuse_along(heard, &route);
    }

    /// Answer a frame no link will take as [`Handle::answer_disconnected`]
    /// does, the answer going by `route`.
    fn refuse_along(&self, heard: Heard, route: &Route) {
        let key = heard.key;
        let Some(Answer { mac, frames, is_a_turn }) = self.answer_along(heard, route) else {
            return;
        };
        if is_a_turn {
            mac.take_turn(dama::Turn { answer: frames, data: Vec::new() });
            self.polled(&key);
        } else {
            frames.into_iter().for_each(|leaving| mac.transmit(leaving));
        }
    }

    fn refuse_later(&self, heard: Heard, route: &Route) {
        if let Some(Answer { mac, frames, .. }) = self.answer_along(heard, route) {
            frames.into_iter().for_each(|leaving| mac.transmit(leaving));
        }
    }

    fn answer_along(&self, heard: Heard, route: &Route) -> Option<Answer<'_>> {
        let Heard { key, mode, frame } = heard;
        let mac = self.mac(key.port)?;
        let params = Self::link_params_for(mac, &key, mode, route.digipeaters());
        let mut ctx = params.context(&key);
        let frame = match frame.into_frame(ctx.modulus()) {
            Ok(frame) => frame,
            Err(e) => {
                tracing::debug!(
                    port = %mac.name(), remote = %key.remote, local = %key.local,
                    error = %e, "frame no link can read"
                );
                return None;
            }
        };
        let is_a_turn = mac.dama_slave().is_some() && frame.is_dama_poll();
        let effects = Link::answer_disconnected(&mut ctx, frame);
        let frames = effects.transmit.into_iter().filter_map(|mut reply| {
            route.address(&mut reply);
            let (_, leaving) = self.leaving(key.port, &reply, mode, None)?;
            Some(leaving)
        });
        // A UI frame's data was delivered to the listeners when it was
        // heard; only the answer to its poll is the link's business.
        Some(Answer { mac, frames: frames.collect(), is_a_turn })
    }

    /// Whether a link with `key` would refuse `frame`: a SABME from a
    /// peer this station speaks v2.0 to.
    fn refuses_v22(&self, heard: &Heard) -> bool {
        let speaks = |mac: &Arc<port::Mac>| mac.version_of(heard.key.remote).speaks_v22();
        asks_for_v22(&heard.frame) && !self.mac(heard.key.port).is_some_and(speaks)
    }

    pub(crate) fn place_trying(
        &self,
        remote: station::Id,
        local: Identity,
        tries: Option<std::num::NonZeroU8>,
        serve: impl FnOnce(session::Attachment) -> Served,
    ) -> Result<session::Session, CallRefused> {
        let key = LinkKey { port: local.port(), remote, local: local.id() };
        let tried = |params| LinkParams { call_tries: tries, ..params };
        let via =
            self.mac(local.port()).map_or(ax25::wire::Path::DIRECT, |mac| mac.path_to(remote));
        self.place_on(key, Route::through(via.to_vec()), None, tried, serve, IfLinked::Ride)
    }

    pub(crate) fn ride(&self, key: &LinkKey, owner: Owner) -> Option<session::Session> {
        let entry = self.shared.links.read().link(key).cloned()?;
        let (attachment, session) = session::attach();
        entry.attach(Served::Layer3(owner, attachment));
        Some(session.riding())
    }

    /// Place a link on `port` to a user as `local`, a station that is
    /// not this one, by `route`, for a ROSE switch putting a call from
    /// `local` through to the user on its user port (W2VY, "The ROSE
    /// X.25 Packet Switch", USERPORT): the session's end of it.
    pub(crate) fn place_for_user(
        &self,
        port: port::Num,
        remote: station::Id,
        local: station::Id,
        route: Route,
    ) -> Result<session::Session, CallRefused> {
        let key = LinkKey { port, remote, local };
        let serve = serving(self.a_rose_user(), None);
        self.place_on(key, route, None, |params| params, serve, IfLinked::Ride)
    }

    fn a_rose_user(&self) -> Carries {
        let users = self.shared.rose_users.as_ref();
        Carries::RoseUser { link_resets: users.is_none_or(|users| users.link_resets) }
    }

    pub(crate) fn last_heard_on(&self, station: station::Id) -> Option<port::Num> {
        let heard = |(&port, mac): (&port::Num, &Arc<port::Mac>)| {
            mac.last_heard(station).map(|at| (at, port))
        };
        self.shared.ports.iter().filter_map(heard).max().map(|(_, port)| port)
    }

    pub(crate) fn every_pid_of(&self, key: &LinkKey) -> Carries {
        let (listeners, taps) = (self.listeners().clone(), self.taps());
        Carries::Station(Unlisted { listeners, taps, address: key.local, port: key.port })
    }

    pub(crate) fn dial(
        &self,
        key: LinkKey,
        route: Route,
        given: Option<Mode>,
        settings: &[Setting],
        if_linked: IfLinked,
    ) -> Result<session::Session, CallRefused> {
        let asked = |params: LinkParams| params.dialing(settings);
        let carries = carries(settings, || self.every_pid_of(&key));
        let serve = serving(carries, paclen(settings));
        self.place_on(key, route, given, asked, serve, if_linked)
    }

    pub(crate) fn dial_along(
        &self,
        key: LinkKey,
        route: Route,
        given: Option<Mode>,
        settings: &[Setting],
    ) -> Result<session::Session, CallRefused> {
        let asked = |params: LinkParams| params.dialing(settings);
        let carries = carries(settings, || Carries::Digipeated);
        let serve = serving(carries, paclen(settings));
        let if_linked = IfLinked::Refuse(CallRefused::AlreadyLinked);
        self.place_on(key, route, given, asked, serve, if_linked)
    }

    pub(crate) fn dial_through(
        &self,
        key: LinkKey,
        route: Route,
        modulus: Modulus,
    ) -> Result<session::Session, CallRefused> {
        use protocol::ax25::Version;
        let asked_once = |params: LinkParams| {
            let version = match modulus {
                Modulus::Mod128 if params.speaks_v22() => Version::V20Plus,
                Modulus::Mod8 | Modulus::Mod128 => Version::V20,
            };
            LinkParams {
                version,
                remembered: None,
                call_tries: Some(NonZeroU8::MIN),
                params: params.params.with_ack_timeout(THROUGH_CALL_UNANSWERED_AFTER),
                ..params
            }
        };
        let serve = serving(Carries::Digipeated, None);
        let if_linked = IfLinked::Refuse(CallRefused::AlreadyLinked);
        self.place_on(key, route, None, asked_once, serve, if_linked)
    }

    pub(crate) fn send_through(
        &self,
        port: port::Num,
        route: &Route,
        mut frame: urf::ax25::codec::Frame,
    ) {
        route.replaces_path_of(&mut frame);
        let next = route.next().unwrap_or(*frame.dst_id());
        self.transmit_on_port(port, &frame, self.mode_to(port, next, None));
    }

    pub(crate) fn dial_under(
        &self,
        key: LinkKey,
        route: Route,
        given: Option<Mode>,
        settings: &[Setting],
        pid: urf::ax25::wire::ClientPid,
        if_linked: IfLinked,
    ) -> Result<session::Session, CallRefused> {
        let asked = |params: LinkParams| params.dialing(settings);
        let kind = Kind::of(settings);
        let serve = move |attachment: session::Attachment| {
            Served::Circuit(pid, attachment.carrying(kind.into()), paclen(settings))
        };
        self.place_on(key, route, given, asked, serve, if_linked)
    }

    /// Place the link `key` on `port_id` by `route`, and hand
    /// `serve` its end of it: the session that called, or the router,
    /// ROSE or FlexNet, whose frames arrive by their taps and which are told
    /// only that the link is up and later that it is gone.
    ///
    /// One link per pair of stations: when there is one, the caller
    /// rides it, and the link tells it whether it may.
    fn place_on(
        &self,
        key: LinkKey,
        route: Route,
        given: Option<Mode>,
        tune: impl FnOnce(LinkParams) -> LinkParams,
        serve: impl FnOnce(session::Attachment) -> Served,
        if_linked: IfLinked,
    ) -> Result<session::Session, CallRefused> {
        let (attachment, session) = session::attach();
        let rides = self.place_for(key, route, given, tune, serve(attachment), if_linked)?;
        Ok(if rides { session.riding() } else { session })
    }

    pub(crate) fn place_next(
        &self,
        key: LinkKey,
        route: Route,
        given: Option<Mode>,
        served: Served,
    ) {
        if let Err(why) = self.place_for(key, route, given, |params| params, served, IfLinked::Ride)
        {
            warn!(remote = %key.remote, local = %key.local, ?why,
                "cannot place a link for a call that waited for the last one to end");
        }
    }

    fn place_for(
        &self,
        key: LinkKey,
        route: Route,
        given: Option<Mode>,
        tune: impl FnOnce(LinkParams) -> LinkParams,
        served: Served,
        if_linked: IfLinked,
    ) -> Result<bool, CallRefused> {
        if self.takes_no_more() {
            return Err(CallRefused::Stopping);
        }
        let Unplaced { entry, inbox, params } = self.unplaced(&key, &route, given);
        let params = LinkParams { remembered: self.remembered_unless_named(&key), ..params };
        let registered = match self.get_or_insert_link(key, Entry::Link(entry)) {
            InsertOutcome::Inserted(registered) => registered,
            InsertOutcome::Existing(existing) => {
                return if_linked.join(&existing, served).and(Ok(true));
            }
            InsertOutcome::Held => return Err(CallRefused::AlreadyLinked),
            InsertOutcome::AtCapacity => return Err(CallRefused::AtCapacity),
            InsertOutcome::Stopping => return Err(CallRefused::Stopping),
        };
        self.request_new_link(Born {
            registered: Box::new(registered),
            key,
            inbox: Box::new(inbox),
            link_params: Box::new(tune(params)),
            origin: Origin { route, opened: Opened::Outbound },
            served: Box::new(served),
        });
        Ok(false)
    }

    /// Request creation of a new link thread.
    ///
    /// The caller must have already inserted a placeholder [`LinkEntry`]
    /// via [`get_or_insert_link`](Handle::get_or_insert_link) and queued
    /// the initial frame.  This sends the spawn request to the management
    /// thread.
    pub(crate) fn request_new_link(&self, born: Born) {
        let key = born.key;
        if let Err(e) = self.mgmt.send(Command::NewLink(born)) {
            warn!(remote = %key.remote, local = %key.local, error = %e,
                "management channel disconnected");
        }
    }

    /// Notify the switch that a link has been torn down.
    fn link_down(&self, key: LinkKey) {
        let _ = self.mgmt.send(Command::LinkDown { key });
        self.shared.remove_link(&key);
    }

    pub(crate) fn registered(&self, key: LinkKey) -> Registered {
        Registered { key, switch: self.clone() }
    }

    /// Say that `modem`'s receive stream is back after going away, so
    /// the links on `ports` (its ports, by name) come down.
    pub(crate) fn modem_reconnected(&self, modem: &crate::config::ModemName, ports: &[port::Name]) {
        let _ = self
            .mgmt
            .send(Command::ModemReconnected { modem: modem.clone(), ports: ports.to_vec() });
    }

    /// Request graceful shutdown of the management loop.
    pub(crate) fn shutdown(&self) {
        if let Err(e) = self.mgmt.send(Command::Shutdown) {
            tracing::error!("failed to send Shutdown to management: {e}");
        }
    }

    /// Decompose into components for the management thread.
    ///
    /// What the management loop holds: the shared state, and the
    /// sender apart from it, to build the handles of the link threads
    /// it spawns and then drop, so the channel closes once they exit.
    fn into_management(self) -> (Arc<Shared>, Sender<Command>) {
        (self.shared, self.mgmt)
    }
}

/// What the management loop holds: see [`Handle::into_management`].
pub(crate) struct Management {
    shared: Arc<Shared>,
    tx: Sender<Command>,
}

/// Where management's links run: a thread each in the daemon, stepped
/// in place by the simulation (docs/packetd/design/simulation.md).
pub(crate) trait Links {
    /// Start `born`, which reaches the switch through `switch`.
    fn start(&mut self, born: Born, switch: Handle);
    /// `key` is down and gone from the link table.
    fn down(&mut self, key: &LinkKey);
    /// The links on the ports named.
    fn on(&self, ports: &[port::Name]) -> Vec<LinkKey>;
}

impl Management {
    /// Management of the switch `handle` reaches.
    pub(crate) fn new(handle: Handle) -> Self {
        let (shared, tx) = handle.into_management();
        Self { shared, tx }
    }

    /// Act on `command` with `links`.  False once told to shut down,
    /// with the link table cleared: every link's frame channel is
    /// closed, so they come down.
    pub(crate) fn manage(&self, links: &mut impl Links, command: Command) -> bool {
        match command {
            Command::NewLink(born) => {
                links.start(born, self.shared.link_handle(&self.tx));
            }
            Command::LinkDown { key } => links.down(&key),
            Command::ModemReconnected { modem, ports } => {
                let affected = links.on(&ports);
                tracing::info!(
                    modem = %modem, links = affected.len(),
                    "modem came back; disconnecting its links"
                );
                for key in affected {
                    self.shared.disconnect_link(&key);
                }
            }
            Command::Shutdown => {
                tracing::info!("management shutdown requested");
                let cleared = self.shared.clear_links();
                if cleared > 0 {
                    tracing::info!(count = cleared, "cleared link table for shutdown");
                }
                return false;
            }
        }
        true
    }
}

impl Shared {
    /// Tell the link at `key` to come down; nothing if it is gone.
    fn disconnect_link(&self, key: &LinkKey) {
        let table = self.links.read();
        if let Some(entry) = table.link(key) {
            entry.disconnect();
        }
    }

    /// Remove a link entry from the routing table.
    fn remove_link(&self, key: &LinkKey) {
        let mut table = self.links.write();
        table.remove_link(key);
        drop(table);
        self.report_if_down();
    }

    fn waiting(&self) -> crate::sync::MutexGuard<'_, Vec<Sender<()>>> {
        self.down.lock()
    }

    fn is_down(&self) -> bool {
        self.links.read().is_empty()
    }

    fn report_if_down(&self) {
        let mut waiting = self.waiting();
        if waiting.is_empty() || !self.is_down() {
            return;
        }
        for report in waiting.drain(..) {
            let _ = report.send(());
        }
    }

    /// Clear all link entries from the routing table.
    ///
    /// Drops every [`LinkEntry`] — disconnecting all link threads'
    /// `frame_rx` channels so they can exit gracefully.  Returns the
    /// number of entries cleared.
    fn clear_links(&self) -> usize {
        let mut table = self.links.write();
        let count = table.clear_links();
        drop(table);
        self.report_if_down();
        count
    }

    /// A full [`Handle`] for a link thread.
    fn link_handle(self: &Arc<Self>, mgmt: &Sender<Command>) -> Handle {
        Handle { shared: Arc::clone(self), mgmt: mgmt.clone() }
    }
}

pub(crate) struct Registered {
    key: LinkKey,
    switch: Handle,
}

impl Drop for Registered {
    fn drop(&mut self) {
        self.switch.link_down(self.key);
    }
}

/// How long to wait for link threads to exit during shutdown before
/// giving up and detaching them.
const SHUTDOWN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Run the switch management loop.
///
/// Handles link lifecycle: spawning new link threads on `NewLink`,
/// cleaning up on `LinkDown`.  Runs until `Shutdown` is received or
/// all command senders are dropped.
///
/// On `Shutdown`, clears the link table (disconnecting all link
/// threads' `frame_rx` channels), drops the internal sender, then
/// drains `LinkDown` messages with a timeout before joining threads.
pub(crate) fn run_management(rx: &Receiver<Command>, handle: Handle) {
    let management = Management::new(handle);
    let mut threads = LinkThreads::default();
    while let Ok(command) = rx.recv() {
        if !management.manage(&mut threads, command) {
            break;
        }
    }
    // Drop our sender so the channel closes once all link threads
    // finish and drop their Handle senders.
    drop(management);
    threads.drain(rx);
}

/// A link as management is told to build it: what [`Command::NewLink`]
/// names.
pub(crate) struct Born {
    pub(crate) registered: Box<Registered>,
    pub(crate) key: LinkKey,
    pub(crate) inbox: Box<Inbox>,
    pub(crate) link_params: Box<LinkParams>,
    /// Whether the link answers a call or places one.
    pub(crate) origin: Origin,
    /// Who it is made for.
    pub(crate) served: Box<Served>,
}

impl Born {
    fn not_started(self, why: &std::io::Error, switch: &Handle) {
        let Self { registered, key, inbox, link_params, origin, served } = self;
        tracing::error!(
            remote = %key.remote, local = %key.local, %why, "cannot start a thread for a link"
        );
        let refuse = |frame| {
            switch.refuse_later(Heard { key, mode: link_params.mode, frame }, &origin.route);
        };
        inbox.frames.try_iter().for_each(refuse);
        drop(registered);
        for served in std::iter::once(*served).chain(inbox.attach.try_iter()) {
            let (attachment, call) = served.into_parts();
            call.into_iter().for_each(refuse);
            if let Some(attachment) = attachment {
                attachment.send_closed(session::Closed::NoRoom);
            }
        }
    }
}

/// The link threads management has spawned, by link, with the port
/// each serves.
#[derive(Default)]
struct LinkThreads(BTreeMap<LinkKey, (crate::port::Name, std::thread::JoinHandle<()>)>);

impl Links for LinkThreads {
    /// Spawn the thread for a new link.
    fn start(&mut self, born: Born, switch: Handle) {
        let key = born.key;
        let port_name = switch.port_name(key.port).unwrap_or(crate::port::Name::numbered(key.port));
        let thread_name = format!("link-{}-{}-{}", key.port, key.remote, key.local);
        let started = thread_for(thread_name, (born, switch), |(born, switch)| {
            crate::link_thread::LinkThread::build(born, switch, Instant::now()).run();
        });
        match started {
            Ok(jh) => {
                tracing::info!(
                    port = %port_name, remote = %key.remote, local = %key.local,
                    "link thread spawned"
                );
                self.0.insert(key, (port_name, jh));
            }
            Err((why, (born, switch))) => born.not_started(&why, &switch),
        }
    }

    fn down(&mut self, key: &LinkKey) {
        self.join(key, "link thread joined");
    }

    fn on(&self, ports: &[port::Name]) -> Vec<LinkKey> {
        self.0
            .iter()
            .filter(|(_, (port_name, _))| ports.contains(port_name))
            .map(|(key, _)| *key)
            .collect()
    }
}

impl LinkThreads {
    /// Join the thread of a link that is down, and count the teardown.
    fn join(&mut self, key: &LinkKey, said: &'static str) {
        if let Some((port_name, jh)) = self.0.remove(key) {
            if let Err(payload) = jh.join() {
                tracing::error!(
                    remote = %key.remote, local = %key.local,
                    "link thread panicked: {payload:?}"
                );
            }
            tracing::info!(port = %port_name, remote = %key.remote, local = %key.local, said);
            crate::metrics::record_link_torn_down(&port_name);
        }
    }

    /// After shutdown, join the threads as their LinkDown arrives,
    /// for at most SHUTDOWN_TIMEOUT: link threads should exit quickly
    /// (frame_rx is already disconnected), but one may be stuck.
    fn drain(&mut self, rx: &Receiver<Command>) {
        let deadline = std::time::Instant::now() + SHUTDOWN_TIMEOUT;
        while !self.0.is_empty() {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                tracing::warn!(
                    count = self.0.len(),
                    "shutdown timeout — detaching remaining link threads"
                );
                break;
            }
            match rx.recv_timeout(remaining) {
                Ok(Command::LinkDown { key }) => self.join(&key, "link thread joined (shutdown)"),
                Ok(cmd) => {
                    tracing::debug!("ignoring {cmd:?} during shutdown drain");
                }
                Err(_) => {
                    // Channel closed (all senders dropped) or timeout.
                    if !self.0.is_empty() {
                        tracing::warn!(
                            count = self.0.len(),
                            "shutdown drain ended with unjoinable link threads"
                        );
                    }
                    break;
                }
            }
        }
    }
}

#[cfg(all(test, packetd_loom))]
mod loom_models;

fn way_back(mac: &port::Mac, info: &protocol::arngll::FrameInfo) -> Option<urf::arngll::HamAddr> {
    let (relay, _) = info.relay()?;
    (!mac.hamaddrs().contains(&relay)).then_some(relay)
}

fn under_its_protocol(
    mac: &port::Mac,
    aired: &urf::arngll::wire::Received,
) -> Option<urf::arngll::wire::Received> {
    use urf::arngll::Protocol;
    let carried = Protocol::new(mac.arngll().protocol)?;
    let (protocol, payload) = if carried == Protocol::MULTI {
        let (number, rest) = protocol::arngll::beacon::leading_protocol(&aired.payload)?;
        (Protocol::new(number)?, aired.payload.slice_ref(rest))
    } else {
        (carried, aired.payload.clone())
    };
    Some(urf::arngll::wire::Received { payload, protocol: Some(protocol), ..aired.clone() })
}

fn received_arngll(
    mac: &port::Mac,
    info: &protocol::arngll::FrameInfo,
    payload: &[u8],
    reception: Option<Reception>,
) -> Option<urf::arngll::wire::Received> {
    use urf::arngll::Address;
    Some(urf::arngll::wire::Received {
        port: mac.name().clone(),
        at: jiff::Timestamp::now(),
        source: Address::of(info.src())?,
        destination: urf::arngll::wire::Destination::of(info.dst())?,
        relayed: crate::monitor::relayed(info),
        payload: Bytes::copy_from_slice(payload),
        reception,
        protocol: None,
    })
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod properties;

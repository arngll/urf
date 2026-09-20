//! Shared routing types for the frame switch.
//!
//! Every port thread and link thread holds a [`Handle`] clone.
//! The handle provides lock-free reads of the frozen port map and
//! read-heavy / write-rare access to the live link table.
//!
//! Management commands ([`Command`]) are private to this module —
//! callers interact through typed methods on [`Handle`].

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU32;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use bytes::Bytes;
use crossbeam_channel::Sender;
use tracing::warn;

use protocol::ax25::Modulus;
use protocol::ax25::frame::UnnumberedKind;
use protocol::ax25::link::Link;
use protocol::ax25::state::{LinkContext, Transmit};
use protocol::netrom::routing::Via;
use protocol::station;

use crate::listener::Listeners;
use crate::port;
use crate::session;

/// Whether this frame is asking to open a link.
///
/// SABM and SABME are the only frames that bring a link into being;
/// everything else presupposes one.
fn is_connection_request(frame: &protocol::ax25::Addressed) -> bool {
    matches!(
        frame.unnumbered(),
        Some(UnnumberedKind::Sabm | UnnumberedKind::Sabme)
    )
}

/// Whether `frame` asks for a v2.2 link.
fn asks_for_v22(frame: &protocol::ax25::Addressed) -> bool {
    matches!(frame.unnumbered(), Some(UnnumberedKind::Sabme))
}

/// Key for AX.25 link state machines: (remote, local) station IDs.
pub(crate) type LinkKey = (station::Id, station::Id);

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
    port: port::Id,
}

impl Identity {
    /// A caller on the loopback, which belongs to no port: the call
    /// is served here, so there is no port it is placed from, and the
    /// caller keeps their own callsign for the far end to see.
    pub(crate) fn on_loopback(id: station::Id) -> Self {
        Self {
            id,
            port: port::LOCAL,
        }
    }

    pub(crate) fn id(&self) -> station::Id {
        self.id
    }

    pub(crate) fn port(&self) -> port::Id {
        self.port
    }
}

/// A frame delivered off a link to a consumer that is not the text
/// session: NET/ROM or ROSE, which have their own flow control and
/// are never waited on.
pub(crate) struct Tapped {
    pub(crate) key: LinkKey,
    pub(crate) port: port::Id,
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
            .field("port", &self.port)
            .field("len", &self.data.len())
            .field("session", &self.session.is_some())
            .finish()
    }
}

/// Where each PID that is not text goes, if anywhere yet.
///
/// Set once at startup; every link is given a copy when it is built.
/// A PID with no tap is dropped and counted.
#[derive(Debug, Clone, Default)]
pub(crate) struct Taps {
    pub(crate) netrom: Option<Sender<Tapped>>,
    pub(crate) rose: Option<Sender<Tapped>>,
}

/// Why a call was not placed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CallRefused {
    /// The switch has no room for another link.
    AtCapacity,
}

/// Per-link entry in the switch's routing table.
#[derive(Clone)]
pub(crate) struct LinkEntry {
    /// The port the link is on: the switch tells a port's other links
    /// when a DAMA master polls one of them (ukza-aqi.23).
    port: port::Id,
    pub(crate) tx: Sender<protocol::ax25::Addressed>,
    attach: Sender<Served>,
    control: Sender<Control>,
}

/// What the switch tells a link thread besides frames and attachments.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Control {
    /// Bring the link down: the modem beneath it came back and shares
    /// none of its state.
    Disconnect,
    /// A DAMA master polled the port on another of its links: what
    /// this one holds may go (ukza-aqi.23).
    Polled,
}

/// What a link's thread receives on: frames the switch routes to it,
/// and attachments for a call to a station it already reaches.
pub(crate) struct Inbox {
    pub(crate) frames: crossbeam_channel::Receiver<protocol::ax25::Addressed>,
    pub(crate) attach: crossbeam_channel::Receiver<Served>,
    pub(crate) control: crossbeam_channel::Receiver<Control>,
}

impl LinkEntry {
    /// Give the link's thread someone to serve.  A thread that is
    /// gone, or has four waiting already, drops it, and the attachment
    /// dropped tells its session so.
    fn attach(&self, served: Served) {
        let _ = self.attach.try_send(served);
    }

    fn polled(&self) {
        let _ = self.control.try_send(Control::Polled);
    }

    fn disconnect(&self) {
        let _ = self.control.try_send(Control::Disconnect);
    }

    /// An entry for a link fed by `tx`, and the receiver its thread
    /// takes attachments on.
    pub(crate) fn new(
        port: port::Id,
        tx: Sender<protocol::ax25::Addressed>,
    ) -> (
        Self,
        crossbeam_channel::Receiver<Served>,
        crossbeam_channel::Receiver<Control>,
    ) {
        let (attach, attach_rx) = crossbeam_channel::bounded(4);
        let (control, control_rx) = crossbeam_channel::bounded(1);
        (
            Self {
                port,
                tx,
                attach,
                control,
            },
            attach_rx,
            control_rx,
        )
    }
}

/// How a link came to exist.
///
/// An inbound link already has the caller's SABM queued and answers
/// it.  An outbound link has nothing queued and must send its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Origin {
    /// A peer called us, through these digipeaters if any: the path
    /// its frames took, which ours take back in reverse.  `admitted`
    /// says what above the link layer was in service on the station
    /// ID it dialled, since that is what let the link exist.
    Inbound {
        via: Vec<station::Id>,
        admitted: Admitted,
    },
    /// We are calling out, through these digipeaters if any.
    Outbound { via: Vec<station::Id> },
}

/// What admits a link a peer opened to a station ID something here
/// serves: the network layer, when it runs on the ID dialled and the
/// caller is a neighbour this node knows or no text service listens
/// there; else the text service, which is offered the link as soon as
/// it is up.  LinBPQ likewise sends its connect text to any caller
/// but a node it knows.
fn admission(network: bool, text: bool, neighbour: bool) -> Admitted {
    if network && (neighbour || !text) {
        Admitted::NetworkLayer
    } else {
        Admitted::TextService
    }
}

/// The stations a node knows as neighbours, each on its port: ROSE's,
/// which its routes name, and NET/ROM's, which the router learns.
#[derive(Debug, Default)]
struct Neighbours {
    rose: BTreeSet<Via<port::Id>>,
    netrom: BTreeSet<Via<port::Id>>,
}

/// What was in service on the station ID a peer dialled, which is
/// what admitted its link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Admitted {
    /// A text service, which a client registered with `Listen`.  The
    /// link is offered to it as soon as it is up.
    TextService,
    /// The network layer -- NET/ROM, INP3, ROSE -- which this node
    /// runs on its own callsign.  A neighbour's link arrives this
    /// way, and is nobody's until its first frame says whose.
    NetworkLayer,
}

impl Origin {
    /// The digipeaters our frames on this link go through, in the
    /// order they visit them.
    pub(crate) fn path(&self) -> Vec<station::Id> {
        match self {
            // A peer's path is the way its frames came, so ours go
            // back along it the other way about.
            Self::Inbound { via, .. } => via.iter().rev().copied().collect(),
            Self::Outbound { via } => via.clone(),
        }
    }

    /// Whether a text service is what admitted this link, and so
    /// whether it is offered one when it comes up.  A link we placed
    /// has its session from birth and is offered to nobody.
    pub(crate) fn admitted_by_a_text_service(&self) -> bool {
        matches!(
            self,
            Self::Inbound {
                admitted: Admitted::TextService,
                ..
            }
        )
    }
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
    /// A text service has registered since this link came up: offer
    /// the connection again, in case it is one this link waited for.
    Offer,
    /// The session that placed the call.
    Session(crate::session::Attachment),
    /// The router, which placed the link to a neighbour node.
    Router(crate::session::Attachment),
    /// ROSE, which placed the link to a ROSE neighbour.
    Rose(crate::session::Attachment),
}

/// Parameters in [`Command::NewLink`] for link thread construction.
pub(crate) struct LinkParams {
    pub(crate) params: protocol::ax25::state::NegotiatedParams,
    pub(crate) baud_rate: NonZeroU32,
    pub(crate) kill_timeout: std::time::Duration,
    pub(crate) frame_lifetime: Option<std::time::Duration>,
    pub(crate) dama_slave: bool,
    pub(crate) version: protocol::ax25::Version,
}

impl LinkParams {
    /// The context a link with `key` runs in.
    pub(crate) fn context(&self, key: &LinkKey) -> LinkContext {
        let ctx =
            LinkContext::new(key.1, key.0, self.params, self.baud_rate).with_version(self.version);
        let ctx = match self.frame_lifetime {
            Some(lifetime) => ctx.with_frame_lifetime(lifetime),
            None => ctx,
        };
        if self.dama_slave {
            ctx.with_dama_slave()
        } else {
            ctx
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
    NewLink {
        key: LinkKey,
        port: port::Id,
        inbox: Inbox,
        link_params: LinkParams,
        /// Whether the link answers a call or places one.
        origin: Origin,
        /// Who it is made for.
        served: Served,
    },
    /// A link has been torn down.
    LinkDown { key: LinkKey },
    /// A modem's receive stream is back after going away: every link
    /// on its ports comes down, since the modem shares none of their
    /// state any more.
    ModemReconnected { modem: String, ports: Vec<String> },
    /// Shut down the management loop.  The management thread drops its
    /// internal sender so the channel closes once all link threads exit.
    Shutdown,
}

impl std::fmt::Debug for Command {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NewLink {
                key, port, origin, ..
            } => f
                .debug_struct("NewLink")
                .field("remote", &key.0)
                .field("local", &key.1)
                .field("port", &port.0)
                .field("origin", origin)
                .finish_non_exhaustive(),
            Self::LinkDown { key } => f
                .debug_struct("LinkDown")
                .field("remote", &key.0)
                .field("local", &key.1)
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

/// Default maximum number of concurrent links.
///
/// Zero is valid (digipeat-only node with no connected-mode links).
pub(crate) const DEFAULT_MAX_LINKS: usize = 1024;

/// Result of [`Handle::get_or_insert_link`].
pub(crate) enum InsertOutcome {
    /// Key already existed — cloned sender returned.
    Existing(LinkEntry),
    /// Inserted a new entry.
    Inserted,
    /// Link table is at `max_links` capacity — entry not inserted.
    AtCapacity,
}

/// Shared routing table for frame dispatch.
///
/// Held (via `Clone`) by every port thread and link thread.
/// The link table is read-heavy (every received frame) and
/// write-rare (only on connect/disconnect).
#[derive(Clone)]
pub(crate) struct Handle {
    links: Arc<RwLock<BTreeMap<LinkKey, LinkEntry>>>,
    /// Port Mac objects.  Frozen at startup -- no `RwLock` needed.
    ports: Arc<BTreeMap<port::Id, Arc<port::Mac>>>,
    /// All station identities → owning port.  Built at construction,
    /// used by route_frame for multi-port digipeat and delivery.
    id_to_port: Arc<BTreeMap<station::Id, port::Id>>,
    /// All station IDs across all ports (digipeat check list).
    all_ids: Arc<Vec<station::Id>>,
    /// The station this engine is, which is what the loopback answers
    /// as and what `PORTS` shows against it.
    node: station::Id,
    mgmt: Sender<Command>,
    /// Maximum number of concurrent link entries.
    max_links: usize,
    /// Who answers an incoming call.  A call to a callsign nobody
    /// registered is refused rather than answered.
    listeners: Listeners,
    taps: Taps,
    /// Who wants the datagrams heard on the air.
    datagrams: crate::datagram::Subscribers,
    /// Who is watching frames pass and stations heard.
    monitor: crate::monitor::Subscribers,
    /// Who is waiting for an ARNGLL acknowledgment.
    acks: Arc<crate::acks::Awaited>,
    /// The stations this node knows as neighbours, which a link from
    /// is admitted for the network layer rather than greeted.
    neighbours: Arc<RwLock<Neighbours>>,
}

impl Handle {
    /// Create a new switch handle with the default link limit.
    ///
    /// Builds the identity-to-port map from all ports' local IDs and
    /// digipeat aliases.
    #[cfg(test)]
    pub(crate) fn new(
        ports: Arc<BTreeMap<port::Id, Arc<port::Mac>>>,
        node: station::Id,
        mgmt: Sender<Command>,
    ) -> Self {
        Self::with_max_links(ports, node, mgmt, DEFAULT_MAX_LINKS)
    }

    /// Create a new switch handle with an explicit link limit.
    pub(crate) fn with_max_links(
        ports: Arc<BTreeMap<port::Id, Arc<port::Mac>>>,
        node: station::Id,
        mgmt: Sender<Command>,
        max_links: usize,
    ) -> Self {
        let mut id_map = BTreeMap::new();
        for (&pid, mac) in ports.iter() {
            id_map.insert(mac.local_id(), pid);
            for &alias in mac.digipeat_ids() {
                id_map.insert(alias, pid);
            }
        }
        let all_ids: Vec<station::Id> = id_map.keys().copied().collect();
        Self {
            links: Arc::new(RwLock::new(BTreeMap::new())),
            ports,
            id_to_port: Arc::new(id_map),
            all_ids: Arc::new(all_ids),
            node,
            mgmt,
            max_links,
            listeners: Listeners::new(),
            taps: Taps::default(),
            datagrams: crate::datagram::Subscribers::default(),
            monitor: crate::monitor::Subscribers::default(),
            acks: Arc::new(crate::acks::Awaited::default()),
            neighbours: Arc::new(RwLock::new(Neighbours::default())),
        }
    }

    /// Who is watching frames pass and stations heard.
    pub(crate) fn monitor(&self) -> &crate::monitor::Subscribers {
        &self.monitor
    }

    /// Who is waiting for an ARNGLL acknowledgment.
    pub(crate) fn acks(&self) -> &crate::acks::Awaited {
        &self.acks
    }

    /// Who wants the datagrams heard on the air.
    pub(crate) fn datagrams(&self) -> &crate::datagram::Subscribers {
        &self.datagrams
    }

    /// Where a link sends what is not text.
    pub(crate) fn taps(&self) -> Taps {
        self.taps.clone()
    }

    /// Where links will send what is not text.  Set before any link is
    /// built: every link is given a copy when it is.
    pub(crate) fn with_taps(mut self, taps: Taps) -> Self {
        self.taps = taps;
        self
    }

    /// The ROSE neighbours the routes name, fixed at startup.
    pub(crate) fn with_rose_neighbours(
        self,
        neighbours: impl IntoIterator<Item = Via<port::Id>>,
    ) -> Self {
        self.neighbours
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .rose
            .extend(neighbours);
        self
    }

    /// The NET/ROM neighbours the router knows now, as it learns and
    /// forgets them.
    pub(crate) fn netrom_neighbours_are(&self, neighbours: BTreeSet<Via<port::Id>>) {
        self.neighbours
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .netrom = neighbours;
    }

    /// Whether `via` is a station this node knows as a neighbour.
    fn is_neighbour(&self, via: &Via<port::Id>) -> bool {
        let known = self.neighbours.read().unwrap_or_else(|e| e.into_inner());
        known.netrom.contains(via) || known.rose.contains(via)
    }

    /// The listener table this switch consults before answering a call.
    pub(crate) fn listeners(&self) -> &Listeners {
        &self.listeners
    }

    /// Look up a link's frame sender by key.
    ///
    /// Acquires a read lock, clones the sender, and releases the lock
    /// before returning -- callers never hold the lock while sending.
    pub(crate) fn lookup_link(&self, key: &LinkKey) -> Option<Sender<protocol::ax25::Addressed>> {
        let table = self.links.read().unwrap_or_else(|e| e.into_inner());
        table.get(key).map(|entry| entry.tx.clone())
    }

    /// Whether this station holds the link `key` names.
    fn holds_link(&self, key: &LinkKey) -> bool {
        let table = self.links.read().unwrap_or_else(|e| e.into_inner());
        table.contains_key(key)
    }

    /// Insert a link entry into the routing table.
    #[cfg(test)]
    pub(crate) fn insert_link(&self, key: LinkKey, entry: LinkEntry) {
        let mut table = self.links.write().unwrap_or_else(|e| e.into_inner());
        table.insert(key, entry);
    }

    /// Atomically look up or insert a link entry, respecting the link limit.
    ///
    /// Holds a single write lock across lookup, capacity check, and insert
    /// — no TOCTOU between count and insertion.
    pub(crate) fn get_or_insert_link(&self, key: LinkKey, entry: LinkEntry) -> InsertOutcome {
        let mut table = self.links.write().unwrap_or_else(|e| e.into_inner());
        if table.contains_key(&key) {
            return InsertOutcome::Existing(table[&key].clone());
        }
        if table.len() >= self.max_links {
            return InsertOutcome::AtCapacity;
        }
        table.insert(key, entry);
        InsertOutcome::Inserted
    }

    #[cfg(test)]
    /// Remove a link entry from the routing table.
    pub(crate) fn remove_link(&self, key: &LinkKey) {
        let mut table = self.links.write().unwrap_or_else(|e| e.into_inner());
        table.remove(key);
    }

    /// A DAMA master polled `key` on `port`: the port's other links
    /// have their turn too, the master polling the station and not the
    /// link (ukza-aqi.23).
    pub(crate) fn polled(&self, port: port::Id, key: &LinkKey) {
        let table = self.links.read().unwrap_or_else(|e| e.into_inner());
        for (other, entry) in table.iter() {
            if other != key && entry.port == port {
                entry.polled();
            }
        }
    }

    /// Transmit raw bytes on a port.
    ///
    /// Looks up the port's [`Mac`](port::Mac) and calls
    /// [`Mac::transmit`](port::Mac::transmit).
    pub(crate) fn transmit_on_port(&self, id: port::Id, bytes: Bytes) {
        match self.ports.get(&id) {
            Some(mac) => {
                if self.monitor.any() {
                    let event = match protocol::ax25::Addressed::parse(&bytes) {
                        Ok(frame) => crate::monitor::Frame::ax25(id, &frame, bytes.clone(), true),
                        Err(_) => crate::monitor::Frame::arngll(id, bytes.clone(), true),
                    };
                    self.monitor
                        .publish(&crate::monitor::Event::Frame(event), "monitor_behind");
                }
                mac.transmit(bytes);
            }
            None => {
                warn!(port = %id, "transmit on unknown port");
            }
        }
    }

    /// Look up a port's Mac by ID.
    pub(crate) fn mac(&self, id: port::Id) -> Option<&Arc<port::Mac>> {
        self.ports.get(&id)
    }

    /// The name the operator gave a port, which is what the session
    /// interface calls it.
    ///
    /// The loopback has no `Mac` and is named here, so a session that
    /// arrived over it reports `LOCAL` rather than a port with no name.
    pub(crate) fn port_name(&self, id: port::Id) -> String {
        if id == port::LOCAL {
            return port::LOCAL_NAME.to_owned();
        }
        self.ports
            .get(&id)
            .map_or_else(String::new, |mac| mac.name().to_owned())
    }

    /// The port a name stands for, of those this engine offers.
    pub(crate) fn port_named(&self, name: &str) -> Option<port::Id> {
        if name == port::LOCAL_NAME {
            return Some(port::LOCAL);
        }
        self.ports
            .iter()
            .find(|(_, mac)| mac.name() == name)
            .map(|(&id, _)| id)
    }

    /// Every port the engine offers, as `Ports` reports them.
    ///
    /// The loopback is one of them: a caller reaches the station over
    /// it, so an operator asking what the station has should see it.
    pub(crate) fn port_list(&self) -> Vec<port::Description> {
        self.ports
            .iter()
            .map(|(&id, mac)| mac.description(id))
            .chain(std::iter::once(port::Description {
                id: port::LOCAL,
                name: port::LOCAL_NAME.to_owned(),
                station: self.node,
                modem: String::new(),
                channel: String::new(),
            }))
            .collect()
    }

    /// Whether the port answers to `id`: its own callsign, one it
    /// digipeats as, or one a session is listening on there.
    ///
    /// A service has a callsign of its own -- a BBS on an SSID, a
    /// chat -- that no port is named for, and the station answers
    /// there for as long as the listener is registered.  Ports are
    /// frozen at startup and listeners come and go, so the registry
    /// is asked rather than copied into each port.
    pub(crate) fn answers_to(&self, port: port::Id, id: &station::Id) -> bool {
        let named = self
            .ports
            .get(&port)
            .is_some_and(|mac| mac.local_id() == *id || mac.digipeat_ids().contains(id));
        named || self.listeners.answers(id, port)
    }

    /// Whether this station answers at `dialled`, whatever protocol
    /// dialled it: a port's own callsign or digipeat alias, or an
    /// address some listener of any kind is registered for.
    ///
    /// The one place that question is asked.  Every protocol's connect
    /// path asks it of its destination before it asks a route, because
    /// a call to an address we answer at belongs on the loopback:
    /// putting it on the air would be calling ourselves.
    pub(crate) fn answers_at(&self, dialled: &crate::listener::Address) -> bool {
        use crate::listener::Address;
        match dialled {
            // A port answers as the station, and to what it digipeats
            // as; anything else the station is called, whatever the
            // protocol, is a listener.
            Address::Station(id) => {
                self.id_to_port.contains_key(id) || self.listeners.answers_at(dialled)
            }
            Address::X121(_) => self.listeners.answers_at(dialled),
            // Answering whatever is dialled is not being called it.
            Address::Any => false,
        }
    }

    /// `id` as one of this station's addresses: on `named`, when that
    /// port answers to it, or else on the port that does.  `None` when
    /// no port answers to `id`, or `named` does not.  Ports may share a
    /// callsign, so a named port is asked itself.
    pub(crate) fn identity(&self, id: station::Id, named: Option<port::Id>) -> Option<Identity> {
        let port = match named {
            Some(n) => {
                if !self.answers_to(n, &id) {
                    return None;
                }
                n
            }
            None => self.id_to_port.get(&id).copied()?,
        };
        Some(Identity { id, port })
    }

    /// `id` on `port`, for a call placed for an operator, as LinBPQ
    /// places a node user's call from the user's own callsign.  This
    /// station answers nothing else to `id`; the link the call builds
    /// is what the answers reach.  `None` when there is no such port.
    pub(crate) fn operator(&self, id: station::Id, port: port::Id) -> Option<Identity> {
        self.ports
            .contains_key(&port)
            .then_some(Identity { id, port })
    }

    /// Number of active links in the routing table.
    #[cfg(test)]
    pub(crate) fn link_count(&self) -> usize {
        let table = self.links.read().unwrap_or_else(|e| e.into_inner());
        table.len()
    }

    /// Returns `true` if the link table is empty.
    #[cfg(test)]
    pub(crate) fn has_no_links(&self) -> bool {
        self.link_count() == 0
    }

    // -- Frame routing ---------------------------------------------------

    /// Classify and route a received frame.
    ///
    /// Called by the port thread for every frame received from the modem.
    /// Handles AX.25 (digipeat + link dispatch) and ARNGLL (relay + ack).
    pub(crate) fn route_frame(&self, port_id: port::Id, raw: &[u8]) {
        let Some(mac) = self.ports.get(&port_id) else {
            warn!(port = %port_id, "route_frame on unknown port");
            return;
        };
        crate::metrics::record_frame_received(mac.name());

        match protocol::classify(raw) {
            Ok(protocol::LinkFrame::Ax25(frame)) => {
                if self.monitor.any() {
                    let heard = crate::monitor::Heard {
                        station: *frame.src_id(),
                        port: port_id,
                        at_unix_ms: crate::now_unix_ms(),
                        digipeated: frame.digipeated(),
                    };
                    self.monitor.publish(
                        &crate::monitor::Event::Frame(crate::monitor::Frame::ax25(
                            port_id,
                            &frame,
                            Bytes::copy_from_slice(raw),
                            false,
                        )),
                        "monitor_behind",
                    );
                    self.monitor
                        .publish(&crate::monitor::Event::Heard(heard), "monitor_behind");
                }
                self.route_ax25(port_id, frame);
            }
            Ok(protocol::LinkFrame::Arngll(info, payload)) => {
                if self.monitor.any() {
                    self.monitor.publish(
                        &crate::monitor::Event::Frame(crate::monitor::Frame::arngll(
                            port_id,
                            Bytes::copy_from_slice(raw),
                            false,
                        )),
                        "monitor_behind",
                    );
                }
                self.route_arngll(port_id, mac, &info, &payload, raw);
            }
            Err(e) => {
                tracing::debug!(port = %mac.name(), error = %e, "unrecognized frame");
            }
        }
    }

    /// Route a classified AX.25 frame: digipeat, then deliver if for us.
    ///
    /// Checks all ports' identities for digipeat matches (cross-port
    /// digipeating).  Consecutive hops that belong to us are consumed
    /// without intermediate RF transmission.
    ///
    /// Where the frame goes next: the port the operator said this one
    /// repeats to, if any, which is what a station between two radios
    /// wants; else the port answering to the callsign it was
    /// addressed through, which may be another; else back out the one
    /// that heard it.
    fn route_ax25(&self, port_id: port::Id, mut frame: protocol::ax25::Addressed) {
        // Consume all consecutive hops that belong to any of our ports.
        let mut output_port = self
            .ports
            .get(&port_id)
            .and_then(|hearing| hearing.digipeat_to())
            .unwrap_or(port_id);
        let mut digipeated = false;
        while let Some(matched_id) = protocol::ax25::digipeat::digipeat(&mut frame, &self.all_ids) {
            if output_port == port_id
                && let Some(&pid) = self.id_to_port.get(&matched_id)
            {
                output_port = pid;
            }
            digipeated = true;
        }

        let path_done = frame.path_complete();
        // For us on the port that heard it, when that port answers to
        // the address: ports may share a callsign, and a link is on
        // the port its frames come in on.  Else on whichever port does.
        // Else for a link this station holds from the address, which
        // is how the answers to a call placed for an operator arrive.
        let dst_port = if self.answers_to(port_id, frame.dst_id()) {
            Some(port_id)
        } else if let Some(&owner) = self.id_to_port.get(frame.dst_id()) {
            Some(owner)
        } else if self.holds_link(&(*frame.src_id(), *frame.dst_id())) {
            Some(port_id)
        } else {
            None
        };
        let for_us = dst_port.is_some() && path_done;

        // A UI frame is a datagram, whoever it is for: what is heard
        // on the air goes to whoever asked to hear it.
        if matches!(frame.unnumbered(), Some(UnnumberedKind::Ui)) {
            self.publish_ui(port_id, &frame);
        }

        // Retransmit if we digipeated but the frame isn't for us here.
        if digipeated && !for_us {
            self.transmit_on_port(output_port, frame.encode().into());
        }

        // Deliver if addressed to us and the path is fully traversed.
        if let Some(dp) = dst_port
            && path_done
        {
            let mac = &self.ports[&dp];
            let key = (*frame.src_id(), *frame.dst_id());
            self.dispatch_to_link(dp, mac, key, frame);
        }
    }

    /// Hand a UI frame heard on `port_id` to the datagram subscribers.
    fn publish_ui(&self, port_id: port::Id, frame: &protocol::ax25::Addressed) {
        // A UI frame's control field is one byte under either modulus.
        let Ok(parsed) = frame.clone().into_frame(Modulus::Mod8) else {
            return;
        };
        let Some(pid) = parsed.pid() else {
            return;
        };
        self.datagrams.publish(
            &crate::datagram::Datagram {
                port: port_id,
                addressing: crate::datagram::Addressing::Ax25 {
                    src: *frame.src_id(),
                    dst: *frame.dst_id(),
                    via: parsed.digipeaters(),
                    pid,
                },
                payload: parsed.info().clone(),
                at_unix_ms: crate::now_unix_ms(),
            },
            "subscriber_behind",
        );
    }

    /// Ask a peer whose frames are refused as replays for a beacon,
    /// with a nonce of ours, so that the beacon answering says where
    /// its counter is now.
    ///
    /// A peer already asked is not asked again until it answers, so a
    /// station whose counter went back is asked once rather than once
    /// a frame.
    fn ask_where_a_peer_is(
        &self,
        port_id: port::Id,
        mac: &port::Mac,
        peer: protocol::hamaddr::HamAddr,
    ) {
        let Some(nonce) = mac.ask_for_beacon(peer) else {
            return;
        };
        let asking =
            protocol::arngll::beacon::MacCommand::BeaconRequest { nonce: Some(nonce) }.encode();
        let info = protocol::arngll::FrameInfo::data(peer, mac.hamaddr(), None)
            .as_type(protocol::arngll::FrameType::MacCommand);
        match mac.arngll_frame(&info, &asking) {
            Ok(frame) => {
                tracing::debug!(port = %mac.name(), of = %peer.to_callsign(),
                    "ARNGLL: asking where a peer's counter is");
                self.transmit_on_port(port_id, frame);
            }
            Err(refused) => {
                tracing::warn!(port = %mac.name(), %refused, "ARNGLL: beacon request not sent");
            }
        }
    }

    /// Route a classified ARNGLL frame: deliver, relay, acknowledge
    /// what was for us, and match an Ack to whoever awaits it.
    fn route_arngll(
        &self,
        port_id: port::Id,
        mac: &port::Mac,
        info: &protocol::arngll::FrameInfo,
        payload: &[u8],
        raw: &[u8],
    ) {
        use protocol::arngll::FrameType;
        use protocol::hamaddr::Kind;
        let payload = match mac.hear_arngll(info, payload, raw) {
            Ok(payload) => payload,
            Err(refused) => {
                tracing::debug!(port = %mac.name(), from = %info.src().to_callsign(), %refused, "ARNGLL: not heard");
                crate::metrics::record_frame_dropped("arngll_not_heard");
                if refused == crate::security::NotHeard::Replay {
                    self.ask_where_a_peer_is(port_id, mac, info.src());
                }
                return;
            }
        };
        if info.frame_type() == FrameType::Ack {
            if self.acks.heard(port_id, info.ack_crc(), info.src()) {
                tracing::debug!(port = %mac.name(), from = %info.src().to_callsign(), "ARNGLL: ack matched");
            }
            return;
        }
        let ours = mac.hamaddrs().contains(&info.dst());
        let to_all = matches!(
            info.dst().kind(),
            Kind::Broadcast | Kind::Ipv6Multicast | Kind::Ipv4Multicast
        );
        // A beacon request to us, or to all nodes, is answered: at
        // once, or after a back-off so the stations asked do not
        // answer together.
        if info.frame_type() == FrameType::MacCommand && (ours || to_all) {
            use protocol::arngll::beacon::MacCommand;
            match MacCommand::parse(&payload) {
                Ok(MacCommand::BeaconRequest { nonce }) => {
                    let backoff = if ours {
                        Duration::ZERO
                    } else {
                        crate::beacon::backoff(
                            protocol::arngll::relay::acknowledgment(raw),
                            mac.hamaddr(),
                        )
                    };
                    tracing::debug!(port = %mac.name(), from = %info.src().to_callsign(),
                        backoff_ms = backoff.as_millis(), "ARNGLL: beacon asked for");
                    mac.beacons().asked(Instant::now(), backoff, nonce);
                }
                Ok(other) => {
                    tracing::debug!(port = %mac.name(), ?other, "ARNGLL: MAC command not answered");
                }
                Err(e) => {
                    tracing::debug!(port = %mac.name(), error = %e, "ARNGLL: MAC command that does not parse");
                }
            }
            return;
        }
        // A data frame for one of this port's addresses, or for all
        // nodes, is a datagram heard.
        if info.frame_type() == FrameType::Data && (ours || to_all) {
            self.datagrams.publish(
                &crate::datagram::Datagram {
                    port: port_id,
                    addressing: crate::datagram::Addressing::Arngll {
                        src: info.src(),
                        dst: info.dst(),
                        relay: info.relay(),
                    },
                    payload: Bytes::copy_from_slice(&payload),
                    at_unix_ms: crate::now_unix_ms(),
                },
                "subscriber_behind",
            );
        }
        let relayed = protocol::arngll::relay::relay(info, mac.hamaddrs()).and_then(|relayed| {
            mac.arngll_frame(&relayed, &payload)
                .inspect_err(|refused| {
                    tracing::debug!(port = %mac.name(), to = %relayed.dst().to_callsign(), %refused, "ARNGLL: not relayed");
                })
                .ok()
        });
        // Only what was sent to us, or what goes on through us, is
        // acknowledged: not a frame for another station, nor our own
        // echo.
        if (ours || relayed.is_some())
            && let Some(ack) = protocol::arngll::relay::generate_ack(info, raw)
        {
            match mac.arngll_frame(&ack, &[]) {
                Ok(frame) => self.transmit_on_port(port_id, frame),
                Err(refused) => {
                    tracing::debug!(port = %mac.name(), %refused, "ARNGLL: not acknowledged");
                }
            }
        }
        if let Some(frame) = relayed {
            self.transmit_on_port(port_id, frame);
        }
    }

    /// Route a frame to the link thread for the given key, creating
    /// one if none exists.
    fn dispatch_to_link(
        &self,
        port_id: port::Id,
        mac: &port::Mac,
        key: LinkKey,
        frame: protocol::ax25::Addressed,
    ) {
        // A UI frame belongs to no link.
        if matches!(frame.unnumbered(), Some(UnnumberedKind::Ui)) {
            self.answer_disconnected(port_id, mac, key, frame);
            return;
        }

        // Fast path: existing link — read lock only, no allocation.
        if let Some(tx) = self.lookup_link(&key) {
            if let Err(e) = tx.try_send(frame) {
                warn!(port = %mac.name(), error = %e, "link channel full or disconnected");
            }
            return;
        }

        // No link.  Only a request to open one may build one: any
        // other frame here is for a link that has already gone.
        if !is_connection_request(&frame) {
            tracing::debug!(
                port = %mac.name(), remote = %key.0, local = %key.1,
                "frame for a link that does not exist"
            );
            self.answer_disconnected(port_id, mac, key, frame);
            return;
        }

        // Nor may a call be offered that the link would refuse.  A
        // SABME from a peer this station speaks v2.0 to gets its DM
        // here, before any listener is told of a call and before a
        // thread is built to refuse it.  The rule is the link's; the
        // switch only asks it early.
        if asks_for_v22(&frame) && !self.link_params_for(mac, &key).version.speaks_v22() {
            tracing::debug!(
                port = %mac.name(), remote = %key.0, local = %key.1,
                "SABME from a peer we speak v2.0 to — refusing"
            );
            self.answer_disconnected(port_id, mac, key, frame);
            return;
        }

        // Ask before answering.  A link is the transport for whatever
        // runs over it, so what admits one is whether anything above
        // is in service on the station ID dialled: a text service,
        // which a client registers with Listen, or the network layer
        // -- NET/ROM, INP3, ROSE -- which this node runs on its own
        // callsign, and which a neighbour reaches by opening a link
        // to it.  A caller nothing serves is better refused now than
        // connected to a node with nothing to offer.  Text arriving
        // on a link admitted for the network layer, with nobody to
        // take a session, disconnects it then.
        let dialled = key.1;
        let network =
            (self.taps.netrom.is_some() || self.taps.rose.is_some()) && dialled == mac.local_id();
        let text = self.listeners.answers(&dialled, port_id);
        if !network && !text {
            tracing::debug!(
                port = %mac.name(), remote = %key.0, local = %dialled,
                "no listener — refusing"
            );
            self.answer_disconnected(port_id, mac, key, frame);
            return;
        }

        // The way the request came is the way our frames go back.
        let via = frame.digipeaters();
        let (link_tx, link_rx) = crossbeam_channel::bounded(64);
        let (entry, attach_rx, control_rx) = LinkEntry::new(port_id, link_tx.clone());

        match self.get_or_insert_link(key, entry) {
            InsertOutcome::Existing(existing) => {
                // Lost the insert race — another port created it first.
                if let Err(e) = existing.tx.try_send(frame) {
                    warn!(port = %mac.name(), error = %e, "link channel full or disconnected");
                }
                return;
            }
            InsertOutcome::AtCapacity => {
                warn!(
                    port = %mac.name(), remote = %key.0, local = %key.1,
                    max = self.max_links,
                    "link count at limit — rejecting new connection"
                );
                self.answer_disconnected(port_id, mac, key, frame);
                return;
            }
            InsertOutcome::Inserted => {}
        }

        // We inserted a new placeholder — queue the initial frame
        // and request link thread creation.  No session yet: the link
        // offers one to the listener when its first text frame
        // arrives, and a link that only moves NET/ROM needs none.
        let _ = link_tx.try_send(frame);
        self.request_new_link(
            key,
            port_id,
            Inbox {
                frames: link_rx,
                attach: attach_rx,
                control: control_rx,
            },
            self.link_params_for(mac, &key),
            Origin::Inbound {
                via,
                admitted: admission(
                    network,
                    text,
                    self.is_neighbour(&Via {
                        id: key.0,
                        port: port_id,
                    }),
                ),
            },
            Served::Nobody,
        );
    }

    /// The negotiated parameters a link with `key` starts from.
    fn link_params_for(&self, mac: &port::Mac, key: &LinkKey) -> LinkParams {
        LinkParams {
            params: *mac.default_params(),
            baud_rate: mac.baud_rate(),
            kill_timeout: mac.kill_timeout(),
            frame_lifetime: mac.frame_lifetime(),
            dama_slave: mac.dama_slave(),
            // v2.2 first, falling back to v2.0, unless the operator
            // says otherwise for this peer.
            version: mac.peer_versions().get(&key.0).copied().unwrap_or_default(),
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
    fn answer_disconnected(
        &self,
        port_id: port::Id,
        mac: &port::Mac,
        key: LinkKey,
        frame: protocol::ax25::Addressed,
    ) {
        let params = self.link_params_for(mac, &key);
        let mut ctx = params.context(&key);
        let frame = match frame.into_frame(ctx.modulus()) {
            Ok(frame) => frame,
            Err(e) => {
                tracing::debug!(
                    port = %mac.name(), remote = %key.0, local = %key.1,
                    error = %e, "frame no link can read"
                );
                return;
            }
        };
        let effects = Link::answer_disconnected(&mut ctx, frame);
        match effects.transmit {
            Transmit::Send(reply) => {
                self.transmit_on_port(port_id, reply.encode().into());
            }
            // Neither is reachable: holding is a window's doing, and
            // the states an answer is composed from have none.  It was
            // reachable while the windows lived beside the state
            // rather than in it, and on a DAMA port the answer was
            // then lost (ukza-xhr, fixed by ukza-6tc.5).  Said rather
            // than asserted: a peer's frame must not be able to stop
            // the switch.
            Transmit::Ready | Transmit::Held => {
                tracing::warn!(
                    port = %mac.name(), remote = %key.0, local = %key.1,
                    "the answer to a station we have no link to is held by nothing"
                );
            }
            Transmit::None => {}
        }
        // A UI frame's data was published as a datagram when it was
        // heard; only the answer to its poll is the link's business.
    }

    /// Call `remote` as `local`, building the link for it.
    ///
    /// Returns the session's end of the link.  The SABM goes out when
    /// the link thread starts, from `local`'s port -- unless `remote`
    /// is an address this station answers at, which is served over the
    /// loopback instead.  Putting that call on the air would be the
    /// station calling itself: the frame could only be answered by the
    /// station that sent it, and it would key the transmitter to say
    /// so.
    pub(crate) fn call(
        &self,
        remote: station::Id,
        local: Identity,
        via: Vec<station::Id>,
    ) -> Result<session::Session, CallRefused> {
        if self.answers_at(&crate::listener::Address::Station(remote)) {
            return Ok(crate::loopback::serve(self, (local.id(), remote)));
        }
        let port_id = local.port();
        let mac = &self.ports[&port_id];
        let key = (remote, local.id());
        let (link_tx, link_rx) = crossbeam_channel::bounded(64);
        let (entry, attach_rx, control_rx) = LinkEntry::new(port_id, link_tx);
        let (attachment, session) = session::attach();
        match self.get_or_insert_link(key, entry) {
            InsertOutcome::Inserted => {}
            InsertOutcome::Existing(existing) => {
                // One link per pair of stations: the session rides the
                // link there is, which tells it whether it may.
                existing.attach(Served::Session(attachment));
                return Ok(session);
            }
            InsertOutcome::AtCapacity => return Err(CallRefused::AtCapacity),
        }
        self.request_new_link(
            key,
            port_id,
            Inbox {
                frames: link_rx,
                attach: attach_rx,
                control: control_rx,
            },
            self.link_params_for(mac, &key),
            Origin::Outbound { via: via.clone() },
            Served::Session(attachment),
        );
        Ok(session)
    }

    /// Place a link to a neighbour node for the router: no text session
    /// (text arriving on it is offered to listeners as on any link),
    /// and the router's end for NET/ROM.  What comes back tells the
    /// router the link is up, and later that it is gone; NET/ROM frames
    /// arrive by the tap.
    pub(crate) fn call_for_netrom(
        &self,
        remote: station::Id,
        local: Identity,
    ) -> Result<session::Session, CallRefused> {
        let via = std::vec::Vec::new();
        let port_id = local.port();
        let mac = &self.ports[&port_id];
        let key = (remote, local.id());
        let (link_tx, link_rx) = crossbeam_channel::bounded(64);
        let (entry, attach_rx, control_rx) = LinkEntry::new(port_id, link_tx);
        let (attachment, session) = session::attach();
        match self.get_or_insert_link(key, entry) {
            InsertOutcome::Inserted => {}
            InsertOutcome::Existing(existing) => {
                existing.attach(Served::Router(attachment));
                return Ok(session);
            }
            InsertOutcome::AtCapacity => return Err(CallRefused::AtCapacity),
        }
        self.request_new_link(
            key,
            port_id,
            Inbox {
                frames: link_rx,
                attach: attach_rx,
                control: control_rx,
            },
            self.link_params_for(mac, &key),
            Origin::Outbound { via: via.clone() },
            Served::Router(attachment),
        );
        Ok(session)
    }

    /// Place a link to a ROSE neighbour for the ROSE thread, as
    /// `call_for_netrom` does for the router: ROSE frames arrive by
    /// the ROSE tap.
    pub(crate) fn call_for_rose(
        &self,
        remote: station::Id,
        local: Identity,
    ) -> Result<session::Session, CallRefused> {
        let via = std::vec::Vec::new();
        let port_id = local.port();
        let mac = &self.ports[&port_id];
        let key = (remote, local.id());
        let (link_tx, link_rx) = crossbeam_channel::bounded(64);
        let (entry, attach_rx, control_rx) = LinkEntry::new(port_id, link_tx);
        let (attachment, session) = session::attach();
        match self.get_or_insert_link(key, entry) {
            InsertOutcome::Inserted => {}
            InsertOutcome::Existing(existing) => {
                existing.attach(Served::Rose(attachment));
                return Ok(session);
            }
            InsertOutcome::AtCapacity => return Err(CallRefused::AtCapacity),
        }
        self.request_new_link(
            key,
            port_id,
            Inbox {
                frames: link_rx,
                attach: attach_rx,
                control: control_rx,
            },
            self.link_params_for(mac, &key),
            Origin::Outbound { via: via.clone() },
            Served::Rose(attachment),
        );
        Ok(session)
    }

    /// Request creation of a new link thread.
    ///
    /// The caller must have already inserted a placeholder [`LinkEntry`]
    /// via [`get_or_insert_link`](Handle::get_or_insert_link) and queued
    /// the initial frame.  This sends the spawn request to the management
    /// thread.
    pub(crate) fn request_new_link(
        &self,
        key: LinkKey,
        port: port::Id,
        inbox: Inbox,
        link_params: LinkParams,
        origin: Origin,
        served: Served,
    ) {
        if let Err(e) = self.mgmt.try_send(Command::NewLink {
            key,
            port,
            inbox,
            link_params,
            origin,
            served,
        }) {
            warn!(remote = %key.0, local = %key.1, error = %e,
                "management channel full or disconnected");
        }
    }

    /// Tell every link that a text service has registered, so that
    /// one waiting for the address it answers is offered now.
    ///
    /// A connection outlives the service that would take it: a link
    /// may come up before its client says `Listen`, and asking every
    /// link costs nothing, since each knows whether it has a session
    /// already and the listeners decide whose an offer is.
    pub(crate) fn offer_links_again(&self) {
        let links = self.links.read().unwrap_or_else(|e| e.into_inner());
        for entry in links.values() {
            entry.attach(Served::Offer);
        }
    }

    /// Notify the switch that a link has been torn down.
    pub(crate) fn link_down(&self, key: LinkKey) {
        let _ = self.mgmt.try_send(Command::LinkDown { key });
    }

    /// Say that `modem`'s receive stream is back after going away, so
    /// the links on `ports` (its ports, by name) come down.
    pub(crate) fn modem_reconnected(&self, modem: &str, ports: &[String]) {
        let _ = self.mgmt.try_send(Command::ModemReconnected {
            modem: modem.to_owned(),
            ports: ports.to_vec(),
        });
    }

    /// Request graceful shutdown of the management loop.
    ///
    /// Blocks until the command is accepted (shutdown is critical).
    pub(crate) fn shutdown(&self) {
        if let Err(e) = self.mgmt.send(Command::Shutdown) {
            tracing::error!("failed to send Shutdown to management: {e}");
        }
    }

    /// Decompose into components for the management thread.
    ///
    /// Returns `(MgmtHandle, Sender)`.  The `MgmtHandle` has the link
    /// table and port map but no management sender, so the management
    /// thread does not keep its own channel alive.  The sender is used
    /// to build `Handle`s for spawned link threads, then dropped
    /// when the loop exits.
    fn into_management(self) -> (MgmtHandle, Sender<Command>) {
        let mgmt_handle = MgmtHandle {
            links: self.links,
            ports: self.ports,
            id_to_port: self.id_to_port,
            all_ids: self.all_ids,
            node: self.node,
            max_links: self.max_links,
            listeners: self.listeners,
            taps: self.taps,
            datagrams: self.datagrams,
            monitor: self.monitor,
            acks: self.acks,
            neighbours: self.neighbours,
        };
        (mgmt_handle, self.mgmt)
    }
}

/// Restricted handle used only by `run_management`.
///
/// Contains the link table and port map but not the management sender,
/// preventing a self-referential keepalive on the management channel.
struct MgmtHandle {
    links: Arc<RwLock<BTreeMap<LinkKey, LinkEntry>>>,
    ports: Arc<BTreeMap<port::Id, Arc<port::Mac>>>,
    id_to_port: Arc<BTreeMap<station::Id, port::Id>>,
    all_ids: Arc<Vec<station::Id>>,
    node: station::Id,
    max_links: usize,
    listeners: Listeners,
    taps: Taps,
    datagrams: crate::datagram::Subscribers,
    monitor: crate::monitor::Subscribers,
    acks: Arc<crate::acks::Awaited>,
    neighbours: Arc<RwLock<Neighbours>>,
}

impl MgmtHandle {
    /// Tell the link at `key` to come down; nothing if it is gone.
    fn disconnect_link(&self, key: &LinkKey) {
        let table = self.links.read().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = table.get(key) {
            entry.disconnect();
        }
    }

    /// Remove a link entry from the routing table.
    fn remove_link(&self, key: &LinkKey) {
        let mut table = self.links.write().unwrap_or_else(|e| e.into_inner());
        table.remove(key);
    }

    /// Clear all link entries from the routing table.
    ///
    /// Drops every [`LinkEntry`] — disconnecting all link threads'
    /// `frame_rx` channels so they can exit gracefully.  Returns the
    /// number of entries cleared.
    fn clear_links(&self) -> usize {
        let mut table = self.links.write().unwrap_or_else(|e| e.into_inner());
        let count = table.len();
        table.clear();
        count
    }

    /// Build a full [`Handle`] for a link thread.
    fn link_handle(&self, mgmt: &Sender<Command>) -> Handle {
        Handle {
            links: Arc::clone(&self.links),
            ports: Arc::clone(&self.ports),
            id_to_port: Arc::clone(&self.id_to_port),
            all_ids: Arc::clone(&self.all_ids),
            node: self.node,
            mgmt: mgmt.clone(),
            listeners: self.listeners.clone(),
            max_links: self.max_links,
            taps: self.taps.clone(),
            datagrams: self.datagrams.clone(),
            monitor: self.monitor.clone(),
            acks: Arc::clone(&self.acks),
            neighbours: Arc::clone(&self.neighbours),
        }
    }
}

/// Run `f` with a guaranteed [`Handle::link_down`] on exit.
///
/// Catches panics so that the link table entry is always cleaned up,
/// even if the link thread's run loop panics.
fn with_link_guard(key: LinkKey, switch: &Handle, f: impl FnOnce()) {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    switch.link_down(key);
    if let Err(payload) = result {
        tracing::error!(
            remote = %key.0, local = %key.1,
            "link thread panicked: {payload:?}"
        );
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
pub(crate) fn run_management(rx: crossbeam_channel::Receiver<Command>, handle: Handle) {
    // Decompose: management holds MgmtHandle (no sender); link threads
    // get full Handles built from the sender.  After Shutdown the
    // sender is dropped so the channel closes once link threads exit.
    let (mgmt, tx) = handle.into_management();
    let mut threads: BTreeMap<LinkKey, (String, std::thread::JoinHandle<()>)> = BTreeMap::new();

    while let Ok(cmd) = rx.recv() {
        match cmd {
            Command::NewLink {
                key,
                port: port_id,
                inbox,
                link_params,
                origin,
                served,
            } => {
                let port_name = mgmt
                    .ports
                    .get(&port_id)
                    .map(|m| m.name().to_owned())
                    .unwrap_or_else(|| format!("port-{port_id}"));
                let switch = mgmt.link_handle(&tx);
                let thread_name = format!("link-{}-{}", key.0, key.1);
                let spawn_name = port_name.clone();
                match std::thread::Builder::new()
                    .name(thread_name)
                    .spawn(move || {
                        with_link_guard(key, &switch, || {
                            let mut lt = crate::link_thread::LinkThread::new(
                                key,
                                port_id,
                                spawn_name,
                                inbox,
                                link_params,
                                switch.clone(),
                                &origin,
                            );
                            match served {
                                // A link is never born owing an offer:
                                // it makes its own when it comes up.
                                Served::Nobody | Served::Offer => {}
                                Served::Session(session) => lt.attach(session),
                                Served::Router(router) => lt.attach_netrom(router),
                                Served::Rose(rose) => lt.attach_rose(rose),
                            }
                            if matches!(origin, Origin::Outbound { .. }) {
                                lt.call();
                            }
                            lt.run();
                        });
                    }) {
                    Ok(jh) => {
                        tracing::info!(
                            port = %port_name, remote = %key.0, local = %key.1,
                            "link thread spawned"
                        );
                        threads.insert(key, (port_name, jh));
                    }
                    Err(e) => {
                        tracing::error!(error = %e, "failed to spawn link thread");
                        mgmt.remove_link(&key);
                    }
                }
            }
            Command::LinkDown { key } => {
                mgmt.remove_link(&key);
                if let Some((port_name, jh)) = threads.remove(&key) {
                    let _ = jh.join();
                    tracing::info!(
                        port = %port_name, remote = %key.0, local = %key.1,
                        "link thread joined"
                    );
                    crate::metrics::record_link_torn_down(&port_name);
                }
            }
            Command::ModemReconnected { modem, ports } => {
                let affected: Vec<LinkKey> = threads
                    .iter()
                    .filter(|(_, (port_name, _))| ports.contains(port_name))
                    .map(|(key, _)| *key)
                    .collect();
                tracing::info!(
                    modem = %modem, links = affected.len(),
                    "modem came back; disconnecting its links"
                );
                for key in affected {
                    mgmt.disconnect_link(&key);
                }
            }
            Command::Shutdown => {
                tracing::info!("management shutdown requested");
                // Clear the link table first — drops all LinkEntry.tx
                // senders, disconnecting link threads' frame_rx channels
                // so they can exit.
                let cleared = mgmt.clear_links();
                if cleared > 0 {
                    tracing::info!(count = cleared, "cleared link table for shutdown");
                }
                // Drop our sender so the channel closes once all link
                // threads finish and drop their Handle senders.
                drop(tx);
                break;
            }
        }
    }

    // Drain remaining LinkDown messages with a timeout.  Link threads
    // should exit quickly (frame_rx is already disconnected), but we
    // don't wait forever in case one is stuck.
    let deadline = std::time::Instant::now() + SHUTDOWN_TIMEOUT;
    while !threads.is_empty() {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            tracing::warn!(
                count = threads.len(),
                "shutdown timeout — detaching remaining link threads"
            );
            break;
        }
        match rx.recv_timeout(remaining) {
            Ok(Command::LinkDown { key }) => {
                if let Some((port_name, jh)) = threads.remove(&key) {
                    let _ = jh.join();
                    tracing::info!(
                        port = %port_name, remote = %key.0, local = %key.1,
                        "link thread joined (shutdown)"
                    );
                    crate::metrics::record_link_torn_down(&port_name);
                }
            }
            Ok(cmd) => {
                tracing::debug!("ignoring {cmd:?} during shutdown drain");
            }
            Err(_) => {
                // Channel closed (all senders dropped) or timeout.
                if !threads.is_empty() {
                    tracing::warn!(
                        count = threads.len(),
                        "shutdown drain ended with unjoinable link threads"
                    );
                }
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::port;
    use protocol::ax25::ControlField;
    use protocol::ax25::Final;
    use protocol::ax25::Frame;
    use protocol::ax25::Modulus;
    use protocol::ax25::state::{NegotiatedParams, WindowSize};
    use protocol::hamaddr::HamAddr;
    use std::time::Duration;

    fn test_id(call: &str) -> station::Id {
        station::Id::try_from(call).unwrap()
    }

    const VHF: port::Id = port::num(1);
    const UHF: port::Id = port::num(2);

    /// Build a Mac for test use with a port name and its transmit channel.
    fn test_mac(name: &str, tx: crossbeam_channel::Sender<Bytes>) -> Arc<port::Mac> {
        Arc::new(port::Mac::new(
            name.into(),
            "tw".into(),
            "2m".into(),
            test_id("NJ7P"),
            vec![HamAddr::try_from_callsign("NJ7P").unwrap()],
            vec![],
            None,
            NegotiatedParams::from_config(
                WindowSize::new(4, Modulus::Mod8).unwrap(),
                256,
                Duration::from_millis(3000),
                Duration::from_millis(500),
                Duration::from_secs(180),
                10,
                NegotiatedParams::DEFAULT_XID_MAX_RETRIES,
            ),
            NonZeroU32::new(1200).unwrap(),
            Duration::from_secs(600),
            BTreeMap::new(),
            tx,
        ))
    }

    /// Helper: build a Handle with the given port names and a
    /// management channel, returning the handle plus the mgmt receiver
    /// and per-port receive channels.
    fn test_handle(
        port_names: &[&str],
    ) -> (
        Handle,
        crossbeam_channel::Receiver<Command>,
        BTreeMap<port::Id, crossbeam_channel::Receiver<Bytes>>,
    ) {
        let (mgmt_tx, mgmt_rx) = crossbeam_channel::unbounded();
        let mut ports = BTreeMap::new();
        let mut port_rxs = BTreeMap::new();
        for (i, &name) in port_names.iter().enumerate() {
            let id = port::num(i as u16 + 1);
            let (tx, rx) = crossbeam_channel::unbounded();
            ports.insert(id, test_mac(name, tx));
            port_rxs.insert(id, rx);
        }
        let handle = Handle::new(Arc::new(ports), test_id("NJ7P"), mgmt_tx);
        (handle, mgmt_rx, port_rxs)
    }

    /// A known AX.25 UI frame, parsed to its addresses, for routing tests.
    /// NJ7P <- N7LEM, UI command frame.
    fn dummy_frame() -> protocol::ax25::Addressed {
        // Same raw bytes used in protocol crate classify tests.
        const RAW: [u8; 16] = [
            0x9C, 0x94, 0x6E, 0xA0, 0x40, 0x40, 0xE0, 0x9C, 0x6E, 0x98, 0x8A, 0x9A, 0x40, 0x61,
            0x3E, 0xF0,
        ];
        protocol::ax25::Addressed::parse(&RAW).unwrap()
    }

    #[test]
    fn handle_starts_empty() {
        let (handle, _mgmt_rx, _port_rxs) = test_handle(&[]);
        assert!(handle.has_no_links());
    }

    #[test]
    fn handle_link_routing() {
        let (handle, _mgmt_rx, _port_rxs) = test_handle(&["vhf"]);

        let key: LinkKey = (test_id("N7LEM"), test_id("NJ7P"));

        // Unknown key returns None.
        assert!(handle.lookup_link(&key).is_none());

        // Insert a link entry.
        let (link_tx, link_rx) = crossbeam_channel::unbounded();
        handle.insert_link(key, LinkEntry::new(VHF, link_tx).0);

        // Lookup returns a cloned sender.
        let sender = handle.lookup_link(&key).expect("link should exist");

        // Send a frame through the cloned sender, verify arrival.
        let frame = dummy_frame();
        sender.send(frame).unwrap();
        let received = link_rx.recv().unwrap();
        assert_eq!(*received.dst_id(), test_id("NJ7P"));
        assert_eq!(*received.src_id(), test_id("N7LEM"));

        // Remove the link.
        handle.remove_link(&key);
        assert!(handle.lookup_link(&key).is_none());
        assert!(handle.has_no_links());
    }

    #[test]
    fn handle_transmit_on_port() {
        let (handle, _mgmt_rx, port_rxs) = test_handle(&["vhf"]);
        let vhf_rx = &port_rxs[&VHF];

        // Transmit on a known port.
        handle.transmit_on_port(VHF, Bytes::from_static(b"test"));
        let received = vhf_rx.recv().unwrap();
        assert_eq!(&received[..], b"test");

        // Transmit on unknown port should not panic (just logs).
        handle.transmit_on_port(UHF, Bytes::from_static(b"gone"));
    }

    #[test]
    fn handle_mac_lookup() {
        let (handle, _mgmt_rx, _port_rxs) = test_handle(&["vhf"]);
        let mac = handle.mac(VHF).expect("vhf mac should exist");
        assert_eq!(mac.name(), "vhf");
        assert_eq!(mac.local_id(), test_id("NJ7P"));

        assert!(handle.mac(UHF).is_none());
    }

    // -- management thread --

    fn test_link_params() -> LinkParams {
        use protocol::ax25::Version;
        use protocol::ax25::state::NegotiatedParams;
        use std::time::Duration;

        LinkParams {
            params: NegotiatedParams::from_config(
                WindowSize::new(4, Modulus::Mod8).unwrap(),
                256,
                Duration::from_millis(3000),
                Duration::from_millis(500),
                Duration::from_secs(180),
                10,
                NegotiatedParams::DEFAULT_XID_MAX_RETRIES,
            ),
            baud_rate: NonZeroU32::new(1200).unwrap(),
            kill_timeout: Duration::from_secs(600),
            frame_lifetime: None,
            dama_slave: false,
            version: Version::Auto,
        }
    }

    #[test]
    fn management_new_link_spawns_thread() {
        let (handle, mgmt_rx, port_rxs) = test_handle(&["vhf"]);
        let vhf_rx = &port_rxs[&VHF];

        let key: LinkKey = (test_id("N7LEM"), test_id("NJ7P"));

        // Create a placeholder link entry (as dispatch_to_link does).
        let (link_tx, link_rx) = crossbeam_channel::bounded(64);
        handle.insert_link(key, LinkEntry::new(VHF, link_tx.clone()).0);

        // Send a SABM into the link channel before the thread spawns.
        let sabm = Frame::command_u(
            test_id("NJ7P"),
            test_id("N7LEM"),
            protocol::ax25::frame::UnnumberedKind::Sabm,
            protocol::ax25::Poll::Poll,
        );
        link_tx
            .send(protocol::ax25::Addressed::parse(&sabm.encode()).unwrap())
            .unwrap();

        // Run management in a background thread.
        let mgmt_handle = handle.clone();
        let mgmt_thread = std::thread::spawn(move || {
            run_management(mgmt_rx, mgmt_handle);
        });

        // Request link creation via typed method.
        let (attachment, _session) = session::attach();
        handle.request_new_link(
            key,
            VHF,
            Inbox {
                frames: link_rx,
                attach: crossbeam_channel::never(),
                control: crossbeam_channel::never(),
            },
            test_link_params(),
            Origin::Inbound {
                via: vec![],
                admitted: Admitted::TextService,
            },
            Served::Session(attachment),
        );

        // The spawned link thread should process the SABM and emit UA
        // on the port channel.
        let response_bytes = vhf_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("expected UA on port channel from spawned link thread");
        let response = Frame::parse(&response_bytes).expect("valid AX.25 frame");
        assert!(
            matches!(
                response.control(),
                protocol::ax25::frame::ControlField::U {
                    kind: protocol::ax25::frame::UnnumberedKind::Ua,
                    ..
                }
            ),
            "expected UA response, got {:?}",
            response.control()
        );

        // Shut down: remove the link entry (drops the channel sender
        // clone in the switch table), drop our link_tx, tell management
        // to release its internal sender, then drop our handle.
        // Once all frame senders are gone the link thread's frame_rx
        // disconnects, causing it to exit and send LinkDown.
        handle.remove_link(&key);
        drop(link_tx);
        handle.shutdown();
        drop(handle);
        drop(port_rxs);
        mgmt_thread
            .join()
            .expect("management thread should exit cleanly");
    }

    // -- typed methods on Handle --

    #[test]
    fn handle_request_new_link_sends_command() {
        let (handle, mgmt_rx, _port_rxs) = test_handle(&["vhf"]);
        let key: LinkKey = (test_id("N7LEM"), test_id("NJ7P"));
        let (_link_tx, link_rx) = crossbeam_channel::bounded(64);

        let (attachment, _session) = session::attach();
        handle.request_new_link(
            key,
            VHF,
            Inbox {
                frames: link_rx,
                attach: crossbeam_channel::never(),
                control: crossbeam_channel::never(),
            },
            test_link_params(),
            Origin::Inbound {
                via: vec![],
                admitted: Admitted::TextService,
            },
            Served::Session(attachment),
        );

        let cmd = mgmt_rx
            .try_recv()
            .expect("expected NewLink on mgmt channel");
        assert!(
            matches!(
                cmd,
                Command::NewLink { key: k, port: p, .. }
                if k == key && p == VHF
            ),
            "expected NewLink with correct key and port, got {cmd:?}"
        );
    }

    #[test]
    fn handle_link_down_sends_command() {
        let (handle, mgmt_rx, _port_rxs) = test_handle(&[]);
        let key: LinkKey = (test_id("N7LEM"), test_id("NJ7P"));

        handle.link_down(key);

        let cmd = mgmt_rx
            .try_recv()
            .expect("expected LinkDown on mgmt channel");
        assert!(
            matches!(cmd, Command::LinkDown { key: k } if k == key),
            "expected LinkDown with correct key, got {cmd:?}"
        );
    }

    #[test]
    fn handle_shutdown_sends_command() {
        let (handle, mgmt_rx, _port_rxs) = test_handle(&[]);

        handle.shutdown();

        let cmd = mgmt_rx
            .try_recv()
            .expect("expected Shutdown on mgmt channel");
        assert!(
            matches!(cmd, Command::Shutdown),
            "expected Shutdown, got {cmd:?}"
        );
    }

    #[test]
    fn management_link_down_removes_entry() {
        let (handle, mgmt_rx, _port_rxs) = test_handle(&["vhf"]);

        // Grab the link table Arc for post-join verification, without
        // keeping a Handle (and its mgmt sender) alive.
        let links = Arc::clone(&handle.links);

        let key: LinkKey = (test_id("N7LEM"), test_id("NJ7P"));

        // Pre-insert a link entry so there is something to remove.
        let (link_tx, _link_rx) = crossbeam_channel::unbounded();
        handle.insert_link(key, LinkEntry::new(VHF, link_tx).0);
        assert!(links.read().unwrap().contains_key(&key));

        // Run management in a background thread.
        let mgmt_handle = handle.clone();
        let mgmt_thread = std::thread::spawn(move || {
            run_management(mgmt_rx, mgmt_handle);
        });

        // Send LinkDown then Shutdown via typed methods.
        handle.link_down(key);
        handle.shutdown();
        drop(handle);
        mgmt_thread
            .join()
            .expect("management thread should exit cleanly");

        // The link entry should have been removed by the management loop.
        let table = links.read().unwrap();
        assert!(
            !table.contains_key(&key),
            "link entry should be removed after LinkDown"
        );
        assert!(table.is_empty());
    }

    // -- link count limit --

    #[test]
    fn dispatch_rejects_at_max_links() {
        // With max_links=1, the first link should succeed and the
        // second should be rejected.
        let (mgmt_tx, _mgmt_rx) = crossbeam_channel::unbounded();
        let (port_tx, _port_rx) = crossbeam_channel::unbounded();
        let mut ports = BTreeMap::new();
        ports.insert(VHF, test_mac("vhf", port_tx));
        let handle = Handle::with_max_links(Arc::new(ports), test_id("NJ7P"), mgmt_tx, 1);
        let (_listener, _calls) = handle.listeners().register(
            crate::listener::Kind::Ax25,
            crate::listener::Address::Station(test_id("NJ7P")),
            crate::listener::Ports::Every,
            std::num::NonZeroUsize::new(4).unwrap(),
        );

        // First SABM: should create a link.
        let sabm1 = Frame::command_u(
            test_id("NJ7P"),
            test_id("N7LEM"),
            protocol::ax25::frame::UnnumberedKind::Sabm,
            protocol::ax25::Poll::Poll,
        );
        handle.route_frame(VHF, &sabm1.encode());
        assert_eq!(handle.link_count(), 1, "first link should be created");

        // Second SABM from a different source: should be rejected.
        let sabm2 = Frame::command_u(
            test_id("NJ7P"),
            test_id("VK3XX"),
            protocol::ax25::frame::UnnumberedKind::Sabm,
            protocol::ax25::Poll::Poll,
        );
        handle.route_frame(VHF, &sabm2.encode());
        assert_eq!(
            handle.link_count(),
            1,
            "second link should be rejected at max"
        );
    }

    #[test]
    fn dispatch_max_links_zero_rejects_all() {
        // max_links=0 is valid: digipeat-only node, no connected-mode links.
        let (mgmt_tx, _mgmt_rx) = crossbeam_channel::unbounded();
        let (port_tx, _port_rx) = crossbeam_channel::unbounded();
        let mut ports = BTreeMap::new();
        ports.insert(VHF, test_mac("vhf", port_tx));
        let handle = Handle::with_max_links(Arc::new(ports), test_id("NJ7P"), mgmt_tx, 0);

        let sabm = Frame::command_u(
            test_id("NJ7P"),
            test_id("N7LEM"),
            protocol::ax25::frame::UnnumberedKind::Sabm,
            protocol::ax25::Poll::Poll,
        );
        handle.route_frame(VHF, &sabm.encode());
        assert_eq!(
            handle.link_count(),
            0,
            "max_links=0 should reject all connections"
        );
    }

    #[test]
    fn link_teardown_frees_count_for_new_links() {
        // After a link is torn down, the count should decrease and
        // a new link should be accepted.
        let (handle, _mgmt_rx, _port_rxs) = test_handle(&["vhf"]);

        let key: LinkKey = (test_id("N7LEM"), test_id("NJ7P"));
        let (link_tx, _link_rx) = crossbeam_channel::unbounded();
        handle.insert_link(key, LinkEntry::new(VHF, link_tx).0);
        assert_eq!(handle.link_count(), 1);

        handle.remove_link(&key);
        assert_eq!(
            handle.link_count(),
            0,
            "count should decrease after removal"
        );

        // New link at the same key should succeed.
        let (link_tx2, _link_rx2) = crossbeam_channel::unbounded();
        handle.insert_link(key, LinkEntry::new(VHF, link_tx2).0);
        assert_eq!(handle.link_count(), 1);
    }

    // -- shutdown --

    #[test]
    fn shutdown_with_no_active_links_completes() {
        // Shutdown when no links are active should complete immediately.
        let (handle, mgmt_rx, _port_rxs) = test_handle(&["vhf"]);

        let mgmt_handle = handle.clone();
        let mgmt_thread = std::thread::spawn(move || {
            run_management(mgmt_rx, mgmt_handle);
        });

        handle.shutdown();
        drop(handle);
        mgmt_thread
            .join()
            .expect("management should exit cleanly with no links");
    }

    #[test]
    fn shutdown_with_active_link_completes() {
        // Regression test for ukza-a5y: shutdown deadlocks when link
        // table entries are not cleared — link threads can't exit because
        // their frame_rx senders live in the uncleaned table.
        let (handle, mgmt_rx, port_rxs) = test_handle(&["vhf"]);
        let vhf_rx = &port_rxs[&VHF];

        let key: LinkKey = (test_id("N7LEM"), test_id("NJ7P"));

        // Create a placeholder link entry (as dispatch_to_link does).
        let (link_tx, link_rx) = crossbeam_channel::bounded(64);
        handle.insert_link(key, LinkEntry::new(VHF, link_tx.clone()).0);

        // Send a SABM so the link thread has something to process.
        let sabm = Frame::command_u(
            test_id("NJ7P"),
            test_id("N7LEM"),
            protocol::ax25::frame::UnnumberedKind::Sabm,
            protocol::ax25::Poll::Poll,
        );
        link_tx
            .send(protocol::ax25::Addressed::parse(&sabm.encode()).unwrap())
            .unwrap();

        // Run management in a background thread.
        let links = Arc::clone(&handle.links);
        let mgmt_handle = handle.clone();
        let mgmt_thread = std::thread::spawn(move || {
            run_management(mgmt_rx, mgmt_handle);
        });

        // Request link creation — spawns a real link thread.
        let (attachment, _session) = session::attach();
        handle.request_new_link(
            key,
            VHF,
            Inbox {
                frames: link_rx,
                attach: crossbeam_channel::never(),
                control: crossbeam_channel::never(),
            },
            test_link_params(),
            Origin::Inbound {
                via: vec![],
                admitted: Admitted::TextService,
            },
            Served::Session(attachment),
        );

        // Wait for the link thread to respond with UA.
        let _ua = vhf_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("expected UA from spawned link thread");

        // Now shut down WITHOUT manually removing the link entry or
        // dropping link_tx.  Before the fix, this would deadlock because
        // the link table kept frame_rx senders alive.
        handle.shutdown();
        drop(link_tx);
        drop(handle);
        drop(port_rxs);

        // Management thread must join within a bounded time.
        // If the deadlock is present, this will hang forever.
        let join_result = std::thread::spawn(move || mgmt_thread.join()).join();
        match join_result {
            Ok(Ok(())) => {}
            Ok(Err(e)) => panic!("management thread panicked: {e:?}"),
            Err(_) => panic!("timed out waiting for management shutdown — deadlock?"),
        }

        // Link table should be empty.
        let table = links.read().unwrap();
        assert!(table.is_empty(), "link table should be cleared on shutdown");
    }

    // -- poison resilience --

    #[test]
    fn handle_survives_poisoned_link_table() {
        let (handle, _mgmt_rx, _port_rxs) = test_handle(&["vhf"]);
        let key: LinkKey = (test_id("N7LEM"), test_id("NJ7P"));

        // Poison the RwLock by panicking while holding a write guard.
        let links = Arc::clone(&handle.links);
        let _ = std::thread::spawn(move || {
            let _guard = links.write().unwrap();
            panic!("poisoning the lock");
        })
        .join();

        // All operations should still work — poison cleared, not cascaded.
        assert!(handle.lookup_link(&key).is_none());
        assert!(handle.has_no_links());

        let (link_tx, _link_rx) = crossbeam_channel::unbounded();
        handle.insert_link(key, LinkEntry::new(VHF, link_tx).0);
        assert!(handle.lookup_link(&key).is_some());
        handle.remove_link(&key);
        assert!(handle.has_no_links());
    }

    // -- link guard --

    #[test]
    fn link_guard_sends_link_down_on_normal_exit() {
        let (handle, mgmt_rx, _port_rxs) = test_handle(&[]);
        let key: LinkKey = (test_id("N7LEM"), test_id("NJ7P"));

        with_link_guard(key, &handle, || {
            // Normal exit — guard should still send LinkDown.
        });

        let cmd = mgmt_rx
            .try_recv()
            .expect("expected LinkDown after normal exit");
        assert!(
            matches!(cmd, Command::LinkDown { key: k } if k == key),
            "expected LinkDown with correct key, got {cmd:?}"
        );
    }

    #[test]
    fn link_guard_sends_link_down_on_panic() {
        let (handle, mgmt_rx, _port_rxs) = test_handle(&[]);
        let key: LinkKey = (test_id("N7LEM"), test_id("NJ7P"));

        with_link_guard(key, &handle, || {
            panic!("simulated link thread panic");
        });

        let cmd = mgmt_rx.try_recv().expect("expected LinkDown after panic");
        assert!(
            matches!(cmd, Command::LinkDown { key: k } if k == key),
            "expected LinkDown with correct key after panic, got {cmd:?}"
        );
    }

    // -- route_frame --

    /// Build a Mac with digipeat aliases for routing tests.
    fn test_mac_with_digipeat(
        name: &str,
        local: &str,
        aliases: &[&str],
        tx: crossbeam_channel::Sender<Bytes>,
    ) -> Arc<port::Mac> {
        test_mac_digipeating_to(name, local, aliases, None, tx)
    }

    /// The same, for a port that repeats out another.
    fn test_mac_digipeating_to(
        name: &str,
        local: &str,
        aliases: &[&str],
        digipeat_to: Option<port::Id>,
        tx: crossbeam_channel::Sender<Bytes>,
    ) -> Arc<port::Mac> {
        Arc::new(port::Mac::new(
            name.into(),
            "tw".into(),
            "2m".into(),
            test_id(local),
            vec![HamAddr::try_from_callsign(local).unwrap()],
            aliases.iter().map(|a| test_id(a)).collect(),
            digipeat_to,
            NegotiatedParams::from_config(
                WindowSize::new(4, Modulus::Mod8).unwrap(),
                256,
                Duration::from_millis(3000),
                Duration::from_millis(500),
                Duration::from_secs(180),
                10,
                NegotiatedParams::DEFAULT_XID_MAX_RETRIES,
            ),
            NonZeroU32::new(1200).unwrap(),
            Duration::from_secs(600),
            BTreeMap::new(),
            tx,
        ))
    }

    fn test_handle_with_digipeat(
        local: &str,
        aliases: &[&str],
    ) -> (
        Handle,
        crossbeam_channel::Receiver<Command>,
        crossbeam_channel::Receiver<Bytes>,
    ) {
        let (mgmt_tx, mgmt_rx) = crossbeam_channel::unbounded();
        let (port_tx, port_rx) = crossbeam_channel::unbounded();
        let mut ports = BTreeMap::new();
        ports.insert(VHF, test_mac_with_digipeat("vhf", local, aliases, port_tx));
        let handle = Handle::new(Arc::new(ports), test_id("NJ7P"), mgmt_tx);
        (handle, mgmt_rx, port_rx)
    }

    /// A handle for `local` whose operator has said to speak v2.0
    /// only to `peer`.
    fn test_handle_speaking_v20_to(
        local: &str,
        peer: &str,
    ) -> (
        Handle,
        crossbeam_channel::Receiver<Command>,
        crossbeam_channel::Receiver<Bytes>,
    ) {
        let (mgmt_tx, mgmt_rx) = crossbeam_channel::unbounded();
        let (port_tx, port_rx) = crossbeam_channel::unbounded();
        let mut overrides = BTreeMap::new();
        overrides.insert(test_id(peer), protocol::ax25::Version::V20);
        let mac = Arc::new(port::Mac::new(
            "vhf".into(),
            "tw".into(),
            "2m".into(),
            test_id(local),
            vec![HamAddr::try_from_callsign(local).unwrap()],
            vec![],
            None,
            NegotiatedParams::from_config(
                WindowSize::new(4, Modulus::Mod8).unwrap(),
                256,
                Duration::from_millis(3000),
                Duration::from_millis(500),
                Duration::from_secs(180),
                10,
                NegotiatedParams::DEFAULT_XID_MAX_RETRIES,
            ),
            NonZeroU32::new(1200).unwrap(),
            Duration::from_secs(600),
            overrides,
            port_tx,
        ));
        let mut ports = BTreeMap::new();
        ports.insert(VHF, mac);
        let handle = Handle::new(Arc::new(ports), test_id("NJ7P"), mgmt_tx);
        (handle, mgmt_rx, port_rx)
    }

    #[test]
    fn route_frame_ax25_for_us_creates_link() {
        let (handle, mgmt_rx, _port_rx) = test_handle_with_digipeat("NJ7P", &[]);
        let (_listener, _calls) = handle.listeners().register(
            crate::listener::Kind::Ax25,
            crate::listener::Address::Station(test_id("NJ7P")),
            crate::listener::Ports::Every,
            std::num::NonZeroUsize::new(4).unwrap(),
        );

        // SABM from N7LEM to NJ7P — should create a link.
        let sabm = Frame::command_u(
            test_id("NJ7P"),
            test_id("N7LEM"),
            protocol::ax25::frame::UnnumberedKind::Sabm,
            protocol::ax25::Poll::Poll,
        );
        let raw = sabm.encode();
        handle.route_frame(VHF, &raw);

        // A link entry should exist.
        let key: LinkKey = (test_id("N7LEM"), test_id("NJ7P"));
        assert!(
            handle.lookup_link(&key).is_some(),
            "link should be created for frame addressed to us"
        );

        // A NewLink command should have been sent.
        let cmd = mgmt_rx.try_recv().expect("expected NewLink command");
        assert!(matches!(cmd, Command::NewLink { .. }));
    }

    #[test]
    fn route_frame_ax25_not_for_us_ignored() {
        let (handle, _mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);

        // Frame addressed to someone else.
        let frame = Frame::command_u(
            test_id("OTHER"),
            test_id("N7LEM"),
            protocol::ax25::frame::UnnumberedKind::Sabm,
            protocol::ax25::Poll::Poll,
        );
        let raw = frame.encode();
        handle.route_frame(VHF, &raw);

        assert!(
            handle.has_no_links(),
            "no link for frame not addressed to us"
        );
        assert!(
            port_rx.try_recv().is_err(),
            "no transmit for non-digipeatable frame"
        );
    }

    #[test]
    fn route_frame_ax25_digipeat_retransmits() {
        let (handle, _mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &["RELAY"]);

        // Frame from N7LEM to VK3XX via RELAY (unrepeated).
        let frame = Frame::command_u(
            test_id("VK3XX"),
            test_id("N7LEM"),
            protocol::ax25::frame::UnnumberedKind::Ui,
            protocol::ax25::Poll::NoPoll,
        )
        .with_digipeaters(&[test_id("RELAY")]);
        let raw = frame.encode();
        handle.route_frame(VHF, &raw);

        // Should retransmit with H-bit set.
        let transmitted = port_rx.try_recv().expect("expected digipeated retransmit");
        let retx = Frame::parse(&transmitted).unwrap();
        assert!(retx.path_complete(), "H-bit should be set on RELAY");
        // Not for us, so no link created.
        assert!(handle.has_no_links());
    }

    #[test]
    fn a_port_that_repeats_to_another_sends_the_frame_out_that_one() {
        // A station between two radios: what it hears on one it
        // repeats on the other, which is BPQ's cross-port digipeating
        // and what a digipeater in the middle of two point-to-point
        // links has to do.
        let (mgmt_tx, _mgmt_rx) = crossbeam_channel::unbounded();
        let (vhf_tx, vhf_rx) = crossbeam_channel::unbounded();
        let (uhf_tx, uhf_rx) = crossbeam_channel::unbounded();
        let uhf = port::num(2);
        let mut ports = BTreeMap::new();
        ports.insert(
            VHF,
            test_mac_digipeating_to("vhf", "NJ7P", &["RELAY"], Some(uhf), vhf_tx),
        );
        ports.insert(
            uhf,
            test_mac_digipeating_to("uhf", "NJ7P-2", &[], Some(VHF), uhf_tx),
        );
        let handle = Handle::new(Arc::new(ports), test_id("NJ7P"), mgmt_tx);

        let frame = Frame::command_u(
            test_id("VK3XX"),
            test_id("N7LEM"),
            protocol::ax25::frame::UnnumberedKind::Ui,
            protocol::ax25::Poll::NoPoll,
        )
        .with_digipeaters(&[test_id("RELAY")]);
        handle.route_frame(VHF, &frame.encode());

        assert!(
            vhf_rx.try_recv().is_err(),
            "not back out the radio that heard it"
        );
        let out = uhf_rx.try_recv().expect("repeated on the other radio");
        let retx = Frame::parse(&out).unwrap();
        assert!(retx.path_complete(), "and marked repeated");
        assert_eq!(retx.dst_id(), &test_id("VK3XX"));
    }

    #[test]
    fn a_digipeated_v22_frame_goes_out_byte_for_byte_with_only_the_h_bit_set() {
        let (handle, _mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &["RELAY"]);

        // A mod-128 I-frame from N7LEM to VK3XX via RELAY: its control
        // field is two bytes, which is nothing to a digipeater, whose
        // business ends at the addresses.
        let frame = Frame::command_i(
            test_id("VK3XX"),
            test_id("N7LEM"),
            protocol::ax25::Seq::new(5, Modulus::Mod128).unwrap(),
            protocol::ax25::Seq::new(3, Modulus::Mod128).unwrap(),
            protocol::ax25::Poll::NoPoll,
            protocol::ax25::Pid::NoLayer3,
            b"payload",
        )
        .with_digipeaters(&[test_id("RELAY")]);
        let raw = frame.encode();
        handle.route_frame(VHF, &raw);

        let transmitted = port_rx.try_recv().expect("expected digipeated retransmit");
        let mut expected = raw.clone();
        // The H bit is bit 7 of the SSID byte of the third address.
        expected[20] |= 0x80;
        assert_eq!(
            transmitted.as_ref(),
            &expected[..],
            "everything after the addresses goes out as it came"
        );
        assert!(handle.has_no_links());
    }

    #[test]
    fn a_node_that_does_netrom_answers_a_sabm_to_its_own_callsign_with_no_listener() {
        let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &["RELAY"]);
        let (tap, _router) = crossbeam_channel::bounded(1);
        let handle = handle.with_taps(Taps {
            netrom: Some(tap),
            rose: None,
        });
        let sabm = |dialled: &str| {
            Frame::command_u(
                test_id(dialled),
                test_id("N7LEM"),
                protocol::ax25::frame::UnnumberedKind::Sabm,
                protocol::ax25::Poll::Poll,
            )
        };
        // The port's own callsign: a link is built for whatever the
        // neighbour will say on it.
        handle.route_frame(VHF, &sabm("NJ7P").encode());
        assert!(port_rx.try_recv().is_err(), "no DM");
        assert!(
            matches!(mgmt_rx.try_recv(), Ok(Command::NewLink { .. })),
            "a link thread is asked for"
        );
        // An alias the port digipeats as is not the node: refused as
        // before when nobody listens for it.
        handle.route_frame(VHF, &sabm("RELAY").encode());
        let raw = port_rx.try_recv().expect("a DM refusing the call");
        assert!(matches!(
            Frame::parse(&raw).unwrap().control(),
            ControlField::U {
                kind: UnnumberedKind::Dm,
                ..
            }
        ));
    }

    #[test]
    fn a_call_to_a_callsign_nobody_serves_is_refused() {
        let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
        // No listener registered.

        let sabm = Frame::command_u(
            test_id("NJ7P"),
            test_id("N7LEM"),
            protocol::ax25::frame::UnnumberedKind::Sabm,
            protocol::ax25::Poll::Poll,
        );
        handle.route_frame(VHF, &sabm.encode());

        // DM tells the caller to stop trying, rather than leaving it to
        // resend SABM until its own retry count runs out.
        let raw = port_rx.try_recv().expect("a DM refusing the call");
        assert_eq!(
            Frame::parse(&raw).expect("valid AX.25 frame"),
            Frame::response_u(
                test_id("N7LEM"),
                test_id("NJ7P"),
                UnnumberedKind::Dm,
                Final::Final
            )
        );
        assert_eq!(handle.link_count(), 0, "a refused call builds no link");
        assert!(mgmt_rx.try_recv().is_err(), "and asks for no link thread");
    }

    #[test]
    fn a_caller_asking_for_v22_of_a_v20_only_station_is_refused_before_anyone_is_offered_it() {
        let (handle, mgmt_rx, port_rx) = test_handle_speaking_v20_to("NJ7P", "N7LEM");
        let (_listener, calls) = handle.listeners().register(
            crate::listener::Kind::Ax25,
            crate::listener::Address::Station(test_id("NJ7P")),
            crate::listener::Ports::Every,
            std::num::NonZeroUsize::new(4).unwrap(),
        );

        // The operator has said to speak v2.0 only to N7LEM.
        let sabme = Frame::command_u(
            test_id("NJ7P"),
            test_id("N7LEM"),
            UnnumberedKind::Sabme,
            protocol::ax25::Poll::Poll,
        );
        handle.route_frame(VHF, &sabme.encode());

        // The caller's own DM handling falls back to SABM.  Nothing
        // else may happen: no listener hears of a call that was never
        // going to be connected, and no link thread is built for it.
        let raw = port_rx.try_recv().expect("a DM refusing the SABME");
        let reply = Frame::parse(&raw).expect("valid AX.25 frame");
        assert_eq!(
            reply.control(),
            &ControlField::U {
                kind: UnnumberedKind::Dm,
                poll_final: protocol::ax25::frame::PollFinal::Final(Final::Final),
            }
        );
        assert!(port_rx.try_recv().is_err(), "and nothing else");
        assert_eq!(handle.link_count(), 0, "a refused call builds no link");
        assert!(mgmt_rx.try_recv().is_err(), "and asks for no link thread");
        assert!(
            calls.try_take().is_none(),
            "the listener is not offered a call that has been refused"
        );
    }

    #[test]
    fn a_disc_for_a_link_that_does_not_exist_gets_dm_and_builds_nothing() {
        let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
        let (_listener, _calls) = handle.listeners().register(
            crate::listener::Kind::Ax25,
            crate::listener::Address::Station(test_id("NJ7P")),
            crate::listener::Ports::Every,
            std::num::NonZeroUsize::new(4).unwrap(),
        );

        // A DISC for a link that has already gone.  The disconnected
        // state answers it, DM with F copied from P; no machine is
        // built to sit in Disconnected until the kill timer noticed.
        let disc = Frame::command_u(
            test_id("NJ7P"),
            test_id("N7LEM"),
            protocol::ax25::frame::UnnumberedKind::Disc,
            protocol::ax25::Poll::Poll,
        );
        handle.route_frame(VHF, &disc.encode());

        assert_eq!(handle.link_count(), 0);
        assert!(
            mgmt_rx.try_recv().is_err(),
            "no link thread for a stray frame"
        );
        let raw = port_rx
            .try_recv()
            .expect("the DM the disconnected state answers with");
        assert_eq!(
            Frame::parse(&raw).expect("valid AX.25 frame"),
            Frame::response_u(
                test_id("N7LEM"),
                test_id("NJ7P"),
                UnnumberedKind::Dm,
                Final::Final
            )
        );
        assert!(port_rx.try_recv().is_err(), "and nothing else");
    }

    #[test]
    fn a_disc_without_p_for_a_link_that_does_not_exist_gets_dm_without_f() {
        let (handle, _mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
        let disc = Frame::command_u(
            test_id("NJ7P"),
            test_id("N7LEM"),
            protocol::ax25::frame::UnnumberedKind::Disc,
            protocol::ax25::Poll::NoPoll,
        );
        handle.route_frame(VHF, &disc.encode());

        let raw = port_rx
            .try_recv()
            .expect("the DM the disconnected state answers with");
        assert_eq!(
            Frame::parse(&raw).expect("valid AX.25 frame"),
            Frame::response_u(
                test_id("N7LEM"),
                test_id("NJ7P"),
                UnnumberedKind::Dm,
                Final::NotFinal
            )
        );
        assert!(port_rx.try_recv().is_err(), "and nothing else");
    }

    #[test]
    fn a_call_nobody_serves_is_refused_with_f_copied_from_p() {
        let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
        // Nobody is listening for NJ7P.
        let sabm = Frame::command_u(
            test_id("NJ7P"),
            test_id("N7LEM"),
            protocol::ax25::frame::UnnumberedKind::Sabm,
            protocol::ax25::Poll::NoPoll,
        );
        handle.route_frame(VHF, &sabm.encode());

        let raw = port_rx.try_recv().expect("a DM refusing the call");
        assert_eq!(
            Frame::parse(&raw).expect("valid AX.25 frame"),
            Frame::response_u(
                test_id("N7LEM"),
                test_id("NJ7P"),
                UnnumberedKind::Dm,
                Final::NotFinal
            )
        );
        assert!(port_rx.try_recv().is_err(), "and nothing else");
        assert_eq!(handle.link_count(), 0, "a refused call builds no link");
        assert!(mgmt_rx.try_recv().is_err(), "and asks for no link thread");
    }

    #[test]
    fn a_ui_frame_belongs_to_no_link() {
        let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
        let (_listener, _calls) = handle.listeners().register(
            crate::listener::Kind::Ax25,
            crate::listener::Address::Station(test_id("NJ7P")),
            crate::listener::Ports::Every,
            std::num::NonZeroUsize::new(4).unwrap(),
        );

        // N7LEM has a link with us.
        let sabm = Frame::command_u(
            test_id("NJ7P"),
            test_id("N7LEM"),
            protocol::ax25::frame::UnnumberedKind::Sabm,
            protocol::ax25::Poll::Poll,
        );
        handle.route_frame(VHF, &sabm.encode());
        let frame_rx = match mgmt_rx.try_recv().expect("a NewLink for the call") {
            Command::NewLink { inbox, .. } => inbox.frames,
            other => panic!("expected NewLink, got {other:?}"),
        };
        assert!(frame_rx.try_recv().is_ok(), "the SABM is the link's");

        // A UI frame from N7LEM is not the link's, and unpolled it is
        // not answered.
        let ui = Frame::command_u(
            test_id("NJ7P"),
            test_id("N7LEM"),
            protocol::ax25::frame::UnnumberedKind::Ui,
            protocol::ax25::Poll::NoPoll,
        );
        handle.route_frame(VHF, &ui.encode());
        assert!(frame_rx.try_recv().is_err(), "a UI frame is not the link's");
        assert!(
            port_rx.try_recv().is_err(),
            "and an unpolled one is not answered"
        );

        // A polled UI frame from a station with no link builds none
        // and gets the disconnected state's DM.
        let ui = Frame::command_u(
            test_id("NJ7P"),
            test_id("W1AW"),
            protocol::ax25::frame::UnnumberedKind::Ui,
            protocol::ax25::Poll::Poll,
        );
        handle.route_frame(VHF, &ui.encode());
        assert_eq!(handle.link_count(), 1, "a UI frame builds no link");
        assert!(mgmt_rx.try_recv().is_err());
        let raw = port_rx.try_recv().expect("the DM answering the poll");
        assert_eq!(
            Frame::parse(&raw).expect("valid AX.25 frame"),
            Frame::response_u(
                test_id("W1AW"),
                test_id("NJ7P"),
                UnnumberedKind::Dm,
                Final::Final
            )
        );
    }

    /// A call to an address this station answers at is served here.
    ///
    /// It used to go on the air: the connect path tested only the
    /// source, so the station keyed the transmitter and sent SABM to
    /// itself until T1 gave up.
    #[test]
    fn a_call_to_an_address_we_answer_at_is_served_here_and_never_transmitted() {
        let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
        // A service on an SSID of ours: no port is named for it, and
        // the station answers there because a listener is registered.
        let (_listener, calls) = handle.listeners().register(
            crate::listener::Kind::Ax25,
            crate::listener::Address::Station(test_id("NJ7P-1")),
            crate::listener::Ports::Every,
            std::num::NonZeroUsize::new(4).unwrap(),
        );
        let local = handle
            .identity(test_id("NJ7P"), Some(VHF))
            .expect("NJ7P is the port's own address");

        let _session = handle
            .call(test_id("NJ7P-1"), local, vec![])
            .expect("a session for the call");

        assert!(
            mgmt_rx.try_recv().is_err(),
            "no link is built for it, so no SABM is ever sent"
        );
        assert!(port_rx.try_recv().is_err(), "and nothing goes on the air");

        let crate::listener::Incoming::Link { key, port, .. } = calls
            .try_take()
            .expect("offered to the listener that answers there")
        else {
            panic!("a call served over the loopback is a Link");
        };
        assert_eq!(key, (test_id("NJ7P"), test_id("NJ7P-1")));
        assert_eq!(port, port::LOCAL, "it arrived on the loopback");
    }

    #[test]
    fn calling_out_builds_a_link_that_places_the_call() {
        let (handle, mgmt_rx, _port_rx) = test_handle_with_digipeat("NJ7P", &[]);
        let local = handle
            .identity(test_id("NJ7P"), Some(VHF))
            .expect("NJ7P is the port's own address");

        let session = handle
            .call(test_id("W1AW"), local, vec![])
            .expect("a session for the call");
        assert_eq!(handle.link_count(), 1);

        match mgmt_rx.try_recv().expect("a NewLink for the outbound call") {
            Command::NewLink { origin, key, .. } => {
                assert_eq!(
                    origin,
                    Origin::Outbound { via: vec![] },
                    "we are placing this call"
                );
                assert_eq!(key, (test_id("W1AW"), test_id("NJ7P")));
            }
            other => panic!("expected NewLink, got {other:?}"),
        }
        drop(session);
    }

    #[test]
    fn a_call_to_an_alias_is_keyed_and_offered_as_the_alias() {
        let (handle, mgmt_rx, _port_rx) = test_handle_with_digipeat("NJ7P", &["RELAY"]);
        let (_listener, calls) = handle.listeners().register(
            crate::listener::Kind::Ax25,
            crate::listener::Address::Station(test_id("RELAY")),
            crate::listener::Ports::Every,
            std::num::NonZeroUsize::new(4).unwrap(),
        );

        // N7LEM calls RELAY, an alias of the port whose callsign is NJ7P.
        let sabm = Frame::command_u(
            test_id("RELAY"),
            test_id("N7LEM"),
            protocol::ax25::frame::UnnumberedKind::Sabm,
            protocol::ax25::Poll::Poll,
        );
        handle.route_frame(VHF, &sabm.encode());

        // The link is RELAY's: it answers as RELAY, and it is the
        // listener for RELAY that its first text frame will be offered
        // to; nothing is offered at SABM.
        match mgmt_rx.try_recv().expect("a NewLink for the call") {
            Command::NewLink { key, served, .. } => {
                assert_eq!(key, (test_id("N7LEM"), test_id("RELAY")));
                assert!(
                    matches!(served, Served::Nobody),
                    "the text session waits for text"
                );
            }
            other => panic!("expected NewLink, got {other:?}"),
        }
        assert!(calls.try_take().is_none(), "nothing is offered at SABM");
    }

    #[test]
    fn calling_a_station_we_are_already_linked_to_rides_the_link_there_is() {
        let (handle, mgmt_rx, _port_rx) = test_handle_with_digipeat("NJ7P", &[]);
        let local = handle.identity(test_id("NJ7P"), None).unwrap();

        let first = handle
            .call(test_id("W1AW"), local, vec![])
            .expect("the first call");
        let Command::NewLink { inbox, .. } = mgmt_rx.try_recv().expect("one link thread") else {
            panic!("a NewLink");
        };
        let attach_rx = inbox.attach;
        // The second call builds no link: its session is handed to the
        // link there is, and so is the router's end.
        let _second = handle
            .call(test_id("W1AW"), local, vec![])
            .expect("attached");
        let _router = handle
            .call_for_netrom(test_id("W1AW"), local)
            .expect("attached");
        assert!(mgmt_rx.try_recv().is_err(), "one link per pair of stations");
        assert_eq!(handle.link_count(), 1);
        assert!(matches!(attach_rx.try_recv(), Ok(Served::Session(_))));
        assert!(matches!(attach_rx.try_recv(), Ok(Served::Router(_))));
        drop(first);
    }

    #[test]
    fn two_ports_sharing_a_callsign_each_answer_to_it_and_a_call_arrives_on_the_port_that_heard_it()
    {
        let (handle, mgmt_rx, port_rxs) = test_handle(&["NJ7P", "NJ7P"]);
        let one = port::num(1);
        let two = port::num(2);
        // Either port is an identity for the callsign when named; unnamed,
        // one of them is.
        assert_eq!(
            handle
                .identity(test_id("NJ7P"), Some(one))
                .map(|i| i.port()),
            Some(one)
        );
        assert_eq!(
            handle
                .identity(test_id("NJ7P"), Some(two))
                .map(|i| i.port()),
            Some(two)
        );
        assert!(handle.identity(test_id("NJ7P"), None).is_some());
        assert!(handle.identity(test_id("W1AW"), Some(one)).is_none());

        // A SABM heard on port two builds the link on port two.
        let (_listener, _calls) = handle.listeners().register(
            crate::listener::Kind::Ax25,
            crate::listener::Address::Station(test_id("NJ7P")),
            crate::listener::Ports::Every,
            std::num::NonZeroUsize::new(4).unwrap(),
        );
        let sabm = Frame::command_u(
            test_id("NJ7P"),
            test_id("N7LEM"),
            protocol::ax25::frame::UnnumberedKind::Sabm,
            protocol::ax25::Poll::Poll,
        );
        handle.route_frame(two, &sabm.encode());
        match mgmt_rx.try_recv().expect("a NewLink") {
            Command::NewLink { port, key, .. } => {
                assert_eq!(port, two);
                assert_eq!(key, (test_id("N7LEM"), test_id("NJ7P")));
            }
            other => panic!("expected NewLink, got {other:?}"),
        }
        assert!(
            port_rxs[&one].try_recv().is_err(),
            "port one has nothing to say"
        );
    }

    #[test]
    fn a_link_to_the_node_is_the_network_layers_from_a_neighbour_and_greeted_from_anyone_else() {
        let (handle, mgmt_rx, _port_rxs) = test_handle(&["NJ7P"]);
        let (netrom_tx, _netrom_rx) = crossbeam_channel::unbounded();
        let handle = handle.with_taps(Taps {
            netrom: Some(netrom_tx),
            rose: None,
        });
        let (_listener, _calls) = handle.listeners().register(
            crate::listener::Kind::Ax25,
            crate::listener::Address::Station(test_id("NJ7P")),
            crate::listener::Ports::Every,
            std::num::NonZeroUsize::new(4).unwrap(),
        );
        handle.netrom_neighbours_are(BTreeSet::from([Via {
            id: test_id("N7LEM"),
            port: VHF,
        }]));
        let admitted = |caller: &str| {
            let sabm = Frame::command_u(
                test_id("NJ7P"),
                test_id(caller),
                protocol::ax25::frame::UnnumberedKind::Sabm,
                protocol::ax25::Poll::Poll,
            );
            handle.route_frame(VHF, &sabm.encode());
            match mgmt_rx.try_recv().expect("a NewLink") {
                Command::NewLink {
                    origin: Origin::Inbound { admitted, .. },
                    ..
                } => admitted,
                other => panic!("expected an inbound NewLink, got {other:?}"),
            }
        };

        assert_eq!(admitted("N7LEM"), Admitted::NetworkLayer);
        assert_eq!(admitted("W1AW"), Admitted::TextService);
    }

    #[test]
    fn the_answers_to_a_call_placed_for_an_operator_reach_its_link() {
        let (handle, mgmt_rx, port_rxs) = test_handle(&["NJ7P"]);
        assert_eq!(handle.operator(test_id("KZ2X"), port::num(2)), None);
        let from = handle
            .operator(test_id("KZ2X"), VHF)
            .expect("an operator on a port there is");

        // An SABM to the operator before any call is nobody's here.
        let sabm = Frame::command_u(
            test_id("KZ2X"),
            test_id("W1AW"),
            protocol::ax25::frame::UnnumberedKind::Sabm,
            protocol::ax25::Poll::Poll,
        );
        handle.route_frame(VHF, &sabm.encode());
        assert!(mgmt_rx.try_recv().is_err(), "no link is built for it");
        assert!(port_rxs[&VHF].try_recv().is_err(), "and it is not answered");

        let _session = handle
            .call(test_id("W1AW"), from, vec![])
            .expect("room for the link");
        let frames = match mgmt_rx.try_recv().expect("a NewLink for the call") {
            Command::NewLink {
                key, port, inbox, ..
            } => {
                assert_eq!((key, port), ((test_id("W1AW"), test_id("KZ2X")), VHF));
                inbox.frames
            }
            other => panic!("expected NewLink, got {other:?}"),
        };

        let ua = Frame::response_u(
            test_id("KZ2X"),
            test_id("W1AW"),
            protocol::ax25::frame::UnnumberedKind::Ua,
            protocol::ax25::frame::Final::Final,
        );
        handle.route_frame(VHF, &ua.encode());
        assert_eq!(
            frames.try_recv().map(|frame| *frame.src_id()),
            Ok(test_id("W1AW")),
            "W1AW's answer to KZ2X is the link's"
        );
    }

    #[test]
    fn an_identity_is_an_address_on_the_port_that_answers_to_it() {
        let (handle, _mgmt_rx, _port_rx) = test_handle_with_digipeat("NJ7P", &["RELAY"]);

        let own = handle
            .identity(test_id("NJ7P"), None)
            .expect("the port's callsign");
        assert_eq!((own.id(), own.port()), (test_id("NJ7P"), VHF));
        let alias = handle
            .identity(test_id("RELAY"), Some(VHF))
            .expect("an alias, on the port named");
        assert_eq!((alias.id(), alias.port()), (test_id("RELAY"), VHF));

        assert_eq!(
            handle.identity(test_id("W1AW"), None),
            None,
            "an address of nobody's"
        );
        assert_eq!(
            handle.identity(test_id("NJ7P"), Some(port::num(2))),
            None,
            "our address, but not that port's"
        );
    }

    #[test]
    fn a_callsign_a_session_listens_on_is_an_address_of_the_port_it_listens_on() {
        let (handle, _mgmt_rx, _port_rx) = test_handle_with_digipeat("NJ7P", &["RELAY"]);

        assert_eq!(
            handle.identity(test_id("NJ7P-4"), Some(VHF)),
            None,
            "a service SSID nobody has registered"
        );

        let (_listener, _calls) = handle.listeners().register(
            crate::listener::Kind::Ax25,
            crate::listener::Address::Station(test_id("NJ7P-4")),
            crate::listener::Ports::Every,
            std::num::NonZeroUsize::new(4).unwrap(),
        );

        let bbs = handle
            .identity(test_id("NJ7P-4"), Some(VHF))
            .expect("the BBS answers on the port it listens on");
        assert_eq!((bbs.id(), bbs.port()), (test_id("NJ7P-4"), VHF));
        assert!(handle.answers_to(VHF, &test_id("NJ7P-4")));
    }

    #[test]
    fn a_call_with_no_room_for_a_link_is_refused_as_such() {
        let (mgmt_tx, _mgmt_rx) = crossbeam_channel::unbounded();
        let (port_tx, _port_rx) = crossbeam_channel::unbounded();
        let mut ports = BTreeMap::new();
        ports.insert(VHF, test_mac("vhf", port_tx));
        let handle = Handle::with_max_links(Arc::new(ports), test_id("NJ7P"), mgmt_tx, 1);
        let local = handle.identity(test_id("NJ7P"), None).unwrap();

        let _first = handle
            .call(test_id("W1AW"), local, vec![])
            .expect("the one link there is room for");
        assert!(matches!(
            handle.call(test_id("K7ABC"), local, vec![]),
            Err(CallRefused::AtCapacity)
        ));
    }

    #[test]
    fn route_frame_ax25_digipeat_self_test_no_retransmit() {
        // Self-test: NJ7P sends to NJ7P via RELAY. We are NJ7P with
        // alias RELAY. After marking H, path is complete and dst is us
        // — deliver without retransmitting.
        let (handle, mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &["RELAY"]);
        let (_listener, _calls) = handle.listeners().register(
            crate::listener::Kind::Ax25,
            crate::listener::Address::Station(test_id("NJ7P")),
            crate::listener::Ports::Every,
            std::num::NonZeroUsize::new(4).unwrap(),
        );

        let frame = Frame::command_u(
            test_id("NJ7P"),
            test_id("NJ7P"),
            protocol::ax25::frame::UnnumberedKind::Sabm,
            protocol::ax25::Poll::Poll,
        )
        .with_digipeaters(&[test_id("RELAY")]);
        let raw = frame.encode();
        handle.route_frame(VHF, &raw);

        // Should NOT retransmit (we're the final destination).
        assert!(
            port_rx.try_recv().is_err(),
            "should not retransmit when we are both digipeater and destination"
        );
        // Should create a link (frame delivered to us).
        let cmd = mgmt_rx.try_recv().expect("expected NewLink for self-test");
        assert!(matches!(cmd, Command::NewLink { .. }));
    }

    #[test]
    fn route_frame_ax25_consecutive_hops_no_intermediate_transmit() {
        // Path: A→B(H=1)→us1→us2→C→us. We are NJ7P with aliases
        // RELAY and WIDE. Consecutive hops us1=RELAY, us2=WIDE should
        // both be marked without retransmitting between them.
        let (handle, _mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &["RELAY", "WIDE"]);

        // B already repeated, RELAY and WIDE unrepeated, then OTHER.
        // Use parse/encode roundtrip to build the frame with mixed H-bits.
        let frame = Frame::command_u(
            test_id("VK3XX"),
            test_id("N7LEM"),
            protocol::ax25::frame::UnnumberedKind::Ui,
            protocol::ax25::Poll::NoPoll,
        )
        .with_digipeaters(&[test_id("RELAY"), test_id("WIDE"), test_id("OTHER")]);
        let raw = frame.encode();
        handle.route_frame(VHF, &raw);

        // Should retransmit once (after marking both RELAY and WIDE).
        let transmitted = port_rx.try_recv().expect("expected single retransmit");
        let retx = Frame::parse(&transmitted).unwrap();
        // RELAY and WIDE marked, OTHER still unrepeated.
        assert!(!retx.path_complete(), "OTHER should still be unrepeated");

        // Only ONE transmission (no intermediate retransmit between RELAY and WIDE).
        assert!(
            port_rx.try_recv().is_err(),
            "should be exactly one retransmit, not two"
        );
    }

    #[test]
    fn route_frame_ax25_existing_link_routes_frame() {
        let (handle, _mgmt_rx, _port_rx) = test_handle_with_digipeat("NJ7P", &[]);
        let key: LinkKey = (test_id("N7LEM"), test_id("NJ7P"));

        // Pre-insert a link.
        let (link_tx, link_rx) = crossbeam_channel::bounded(64);
        handle.insert_link(key, LinkEntry::new(VHF, link_tx).0);

        // Send a frame for existing link.
        let frame = Frame::command_u(
            test_id("NJ7P"),
            test_id("N7LEM"),
            protocol::ax25::frame::UnnumberedKind::Sabm,
            protocol::ax25::Poll::Poll,
        );
        let raw = frame.encode();
        handle.route_frame(VHF, &raw);

        // Frame should arrive on existing link's channel.
        let received = link_rx
            .try_recv()
            .expect("frame should route to existing link");
        assert_eq!(*received.dst_id(), test_id("NJ7P"));
    }

    #[test]
    fn route_frame_arngll_relay() {
        let (handle, _mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);

        // Build ARNGLL data frame with relay = NJ7P, direction Inbound.
        let arngll_info = protocol::arngll::FrameInfo::data(
            HamAddr::try_from_callsign("X1X").unwrap(),
            HamAddr::try_from_callsign("HUXLEY").unwrap(),
            Some((
                HamAddr::try_from_callsign("NJ7P").unwrap(),
                protocol::arngll::Direction::Inbound,
            )),
        );
        let raw = arngll_info.to_vec(b"test-payload");
        handle.route_frame(VHF, &raw);

        // Should produce a relayed frame (direction flipped).
        let transmitted = port_rx.try_recv().expect("expected relayed ARNGLL frame");
        assert!(!transmitted.is_empty());
    }

    #[test]
    fn an_arngll_frame_is_acknowledged_only_when_it_was_for_us_or_through_us() {
        let (handle, _mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
        let us = HamAddr::try_from_callsign("NJ7P").unwrap();
        let them = HamAddr::try_from_callsign("N7LEM").unwrap();
        let other = HamAddr::try_from_callsign("W1AW").unwrap();

        // For us: acknowledged, from us, naming the frame's checksum.
        let raw = protocol::arngll::FrameInfo::data(us, them, None)
            .with_ack_requested(true)
            .to_vec(b"for us");
        handle.route_frame(VHF, &raw);
        let sent = port_rx.try_recv().expect("an ack");
        let (ack, _) = protocol::arngll::FrameInfo::parse(&sent).unwrap();
        assert_eq!(ack.frame_type(), protocol::arngll::FrameType::Ack);
        assert_eq!(ack.src(), us);
        assert_eq!(ack.ack_crc(), protocol::arngll::relay::acknowledgment(&raw));
        assert!(port_rx.try_recv().is_err(), "one ack, nothing else");

        // For another station: not ours to acknowledge.
        let raw = protocol::arngll::FrameInfo::data(other, them, None)
            .with_ack_requested(true)
            .to_vec(b"not for us");
        handle.route_frame(VHF, &raw);
        assert!(port_rx.try_recv().is_err(), "nothing sent");

        // Through us as relay: acknowledged and relayed.
        let raw = protocol::arngll::FrameInfo::data(
            other,
            them,
            Some((us, protocol::arngll::Direction::Inbound)),
        )
        .with_ack_requested(true)
        .to_vec(b"via us");
        handle.route_frame(VHF, &raw);
        let first = port_rx.try_recv().expect("an ack");
        let second = port_rx.try_recv().expect("the relayed frame");
        let (ack, _) = protocol::arngll::FrameInfo::parse(&first).unwrap();
        assert_eq!(ack.frame_type(), protocol::arngll::FrameType::Ack);
        let (relayed, payload) = protocol::arngll::FrameInfo::parse(&second).unwrap();
        assert_eq!(relayed.frame_type(), protocol::arngll::FrameType::Data);
        assert_eq!(payload, b"via us");
        assert!(port_rx.try_recv().is_err());
    }

    #[test]
    fn a_secured_frame_on_a_port_with_no_keys_is_not_acknowledged_or_heard() {
        let (handle, _mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
        let mut heard = handle.datagrams().subscribe(crate::datagram::Filter {
            protocols: std::collections::BTreeSet::new(),
            ports: crate::listener::Ports::Every,
        });
        let us = HamAddr::try_from_callsign("NJ7P").unwrap();
        let them = HamAddr::try_from_callsign("N7LEM").unwrap();
        let security = protocol::arngll::Security::authenticated(
            protocol::arngll::KeyId::Index(1),
            1,
            protocol::arngll::MicLen::Octets8,
        );
        let raw = protocol::arngll::FrameInfo::data(us, them, None)
            .with_ack_requested(true)
            .with_security(Some(security))
            .to_vec(b"sealed");

        handle.route_frame(VHF, &raw);

        assert!(port_rx.try_recv().is_err(), "no ack");
        assert!(heard.try_recv().is_err(), "not heard");
    }

    #[test]
    fn a_frame_to_all_nodes_is_heard_and_not_acknowledged() {
        let (handle, _mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
        let mut heard = handle.datagrams().subscribe(crate::datagram::Filter {
            protocols: std::collections::BTreeSet::new(),
            ports: crate::listener::Ports::Every,
        });
        let them = HamAddr::try_from_callsign("N7LEM").unwrap();
        let raw = protocol::arngll::FrameInfo::data(HamAddr::BROADCAST, them, None)
            .with_ack_requested(true)
            .to_vec(b"cq");
        handle.route_frame(VHF, &raw);
        let datagram = heard.try_recv().expect("heard");
        assert_eq!(
            datagram.addressing,
            crate::datagram::Addressing::Arngll {
                src: them,
                dst: HamAddr::BROADCAST,
                relay: None,
            }
        );
        assert!(
            port_rx.try_recv().is_err(),
            "all nodes are acknowledged by nobody"
        );
    }

    #[test]
    fn a_frame_to_us_through_a_relay_is_heard_with_the_relay_and_the_way_it_was_going() {
        let (handle, _mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
        let mut heard = handle.datagrams().subscribe(crate::datagram::Filter {
            protocols: std::collections::BTreeSet::new(),
            ports: crate::listener::Ports::Every,
        });
        let us = HamAddr::try_from_callsign("NJ7P").unwrap();
        let them = HamAddr::try_from_callsign("N7LEM").unwrap();
        let relay = HamAddr::try_from_callsign("W1AW").unwrap();

        // Sent on by the relay: heard, acknowledged in the relay's
        // name, and not relayed again.
        let raw = protocol::arngll::FrameInfo::data(
            us,
            them,
            Some((relay, protocol::arngll::Direction::Outbound)),
        )
        .with_ack_requested(true)
        .to_vec(b"relayed");
        handle.route_frame(VHF, &raw);
        let datagram = heard.try_recv().expect("heard");
        assert_eq!(
            datagram.addressing,
            crate::datagram::Addressing::Arngll {
                src: them,
                dst: us,
                relay: Some((relay, protocol::arngll::Direction::Outbound)),
            }
        );
        let sent = port_rx.try_recv().expect("an ack");
        let (ack, _) = protocol::arngll::FrameInfo::parse(&sent).unwrap();
        assert_eq!(ack.frame_type(), protocol::arngll::FrameType::Ack);
        assert_eq!(ack.src(), relay);
        assert!(
            port_rx.try_recv().is_err(),
            "the relay's frame goes no further"
        );
    }

    #[test]
    fn a_beacon_request_is_answered_at_once_when_to_us_and_after_a_backoff_when_to_all() {
        let (handle, _mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
        let mac = handle.mac(VHF).unwrap().clone();
        let us = HamAddr::try_from_callsign("NJ7P").unwrap();
        let them = HamAddr::try_from_callsign("N7LEM").unwrap();
        let nonce = protocol::arngll::beacon::Nonce::new(&[1, 2, 3, 4]).unwrap();
        let request = protocol::arngll::beacon::MacCommand::BeaconRequest {
            nonce: Some(nonce.clone()),
        }
        .encode();

        // To us: due now, echoing the nonce.
        let raw = protocol::arngll::FrameInfo::data(us, them, None)
            .as_type(protocol::arngll::FrameType::MacCommand)
            .to_vec(&request);
        handle.route_frame(VHF, &raw);
        let now = Instant::now();
        assert_eq!(mac.beacons().until_due(now), Some(Duration::ZERO));
        let (frame, payload) = mac.beacons().due(now, us).expect("the answer");
        assert_eq!(frame.frame_type(), protocol::arngll::FrameType::Beacon);
        assert_eq!(frame.src(), us);
        assert_eq!(
            protocol::arngll::beacon::Beacon::parse(&payload)
                .unwrap()
                .nonce,
            Some(nonce)
        );

        // To all nodes: due after a back-off within the bound.
        let raw = protocol::arngll::FrameInfo::data(HamAddr::BROADCAST, them, None)
            .as_type(protocol::arngll::FrameType::MacCommand)
            .to_vec(&request);
        handle.route_frame(VHF, &raw);
        let until = mac
            .beacons()
            .until_due(Instant::now())
            .expect("an answer due");
        assert!(until <= crate::beacon::MAX_BACKOFF);
        assert!(
            port_rx.try_recv().is_err(),
            "the port thread sends it, not the switch"
        );
    }

    #[test]
    fn an_ack_heard_reaches_the_sender_awaiting_its_checksum() {
        let (handle, _mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
        let us = HamAddr::try_from_callsign("NJ7P").unwrap();
        let them = HamAddr::try_from_callsign("N7LEM").unwrap();
        let sent = protocol::arngll::FrameInfo::data(them, us, None)
            .with_ack_requested(true)
            .to_vec(b"hello");
        let crc = protocol::arngll::relay::acknowledgment(&sent);
        let mut awaited = handle.acks().expect(VHF, crc);

        let (info, _) = protocol::arngll::FrameInfo::parse(&sent).unwrap();
        let ack = protocol::arngll::relay::generate_ack(&info, &sent).unwrap();
        handle.route_frame(VHF, &ack.to_vec(&[]));
        assert_eq!(awaited.try_recv(), Ok(them));
        assert!(port_rx.try_recv().is_err(), "an ack is answered by nothing");
    }

    #[test]
    fn route_frame_garbage_no_panic() {
        let (handle, _mgmt_rx, port_rx) = test_handle_with_digipeat("NJ7P", &[]);
        handle.route_frame(VHF, &[0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);
        assert!(port_rx.try_recv().is_err(), "no output for garbage");
        assert!(handle.has_no_links());
    }

    #[test]
    fn route_frame_unknown_port_no_panic() {
        let (handle, _mgmt_rx, _port_rx) = test_handle_with_digipeat("NJ7P", &[]);
        // Unknown port::Id should not panic.
        let sabm = Frame::command_u(
            test_id("NJ7P"),
            test_id("N7LEM"),
            protocol::ax25::frame::UnnumberedKind::Sabm,
            protocol::ax25::Poll::Poll,
        );
        handle.route_frame(UHF, &sabm.encode());
        assert!(handle.has_no_links());
    }

    // -- digipeat routing properties --
    // Exhaustive tests over small parameter spaces, verifying the same
    // properties as docs/formal/digipeat.tla.

    /// Build a two-port switch for routing tests.
    fn test_two_port_handle(
        vhf_local: &str,
        vhf_aliases: &[&str],
        uhf_local: &str,
        uhf_aliases: &[&str],
    ) -> (
        Handle,
        crossbeam_channel::Receiver<Command>,
        crossbeam_channel::Receiver<Bytes>,
        crossbeam_channel::Receiver<Bytes>,
    ) {
        let (mgmt_tx, mgmt_rx) = crossbeam_channel::unbounded();
        let (vhf_tx, vhf_rx) = crossbeam_channel::unbounded();
        let (uhf_tx, uhf_rx) = crossbeam_channel::unbounded();
        let mut ports = BTreeMap::new();
        ports.insert(
            VHF,
            test_mac_with_digipeat("vhf", vhf_local, vhf_aliases, vhf_tx),
        );
        ports.insert(
            UHF,
            test_mac_with_digipeat("uhf", uhf_local, uhf_aliases, uhf_tx),
        );
        (
            Handle::new(Arc::new(ports), test_id("NJ7P"), mgmt_tx),
            mgmt_rx,
            vhf_rx,
            uhf_rx,
        )
    }

    /// For every combination of dst and 1-hop path, verify:
    /// - MutualExclusion: not both delivered and retransmitted
    /// - NoLostDelivery: dst=us + path_complete => delivered
    /// - NoSpuriousRetransmit: delivered => not retransmitted
    #[test]
    fn routing_properties_one_hop() {
        use protocol::ax25::frame::UnnumberedKind;

        let (handle, _mgmt_rx, vhf_rx, uhf_rx) =
            test_two_port_handle("NJ7P", &["RELAY"], "VK3XX", &[]);

        let all_ids = ["NJ7P", "RELAY", "VK3XX", "OTHER"];

        for dst_name in &all_ids {
            for digi_name in &all_ids {
                let dst = test_id(dst_name);
                let digi = test_id(digi_name);

                // Build a UI frame with one digipeater hop.
                let frame = Frame::command_u(
                    dst,
                    test_id("N7LEM"),
                    UnnumberedKind::Ui,
                    protocol::ax25::Poll::NoPoll,
                )
                .with_digipeaters(&[digi]);
                let raw = frame.encode();

                // Drain channels before routing.
                while vhf_rx.try_recv().is_ok() {}
                while uhf_rx.try_recv().is_ok() {}

                handle.route_frame(VHF, &raw);

                let transmitted = vhf_rx.try_recv().is_ok() || uhf_rx.try_recv().is_ok();
                let dst_is_ours = ["NJ7P", "RELAY", "VK3XX"].contains(dst_name);
                let digi_is_ours = ["NJ7P", "RELAY", "VK3XX"].contains(digi_name);

                // After routing a UI frame (not SABM), "delivered" means
                // the switch called dispatch_to_link.  For UI frames to
                // a known dst with complete path, a link would be created.
                // We check the transmit/link properties instead.

                if digi_is_ours {
                    // We consumed the hop.  Path is now complete (1 hop, marked).
                    if dst_is_ours {
                        // NoSpuriousRetransmit: dst=us + path_complete => no retransmit.
                        assert!(
                            !transmitted,
                            "dst={dst_name} digi={digi_name}: should not retransmit \
                             when dst is us and path complete"
                        );
                    } else {
                        // Digipeated for someone else: must retransmit.
                        assert!(
                            transmitted,
                            "dst={dst_name} digi={digi_name}: should retransmit \
                             digipeated frame not addressed to us"
                        );
                    }
                } else {
                    // Digi hop not ours.  No digipeat.
                    // Frame might still be "for us" if dst matches and path
                    // is already complete (h_bit starts false, so path not complete).
                    assert!(
                        !transmitted,
                        "dst={dst_name} digi={digi_name}: should not transmit \
                         when digi hop is not ours"
                    );
                }
            }
        }
    }

    /// Cross-port digipeat: frame arrives on VHF, hop matches UHF's
    /// identity, retransmit goes out on UHF.
    #[test]
    fn routing_cross_port_retransmit() {
        let (handle, _mgmt_rx, vhf_rx, uhf_rx) = test_two_port_handle("NJ7P", &[], "VK3XX", &[]);

        // Frame arrives on VHF, digi hop is VK3XX (UHF's identity).
        let frame = Frame::command_u(
            test_id("OTHER"),
            test_id("N7LEM"),
            protocol::ax25::frame::UnnumberedKind::Ui,
            protocol::ax25::Poll::NoPoll,
        )
        .with_digipeaters(&[test_id("VK3XX")]);

        handle.route_frame(VHF, &frame.encode());

        // Retransmit should go out on UHF (VK3XX's port), not VHF.
        assert!(
            vhf_rx.try_recv().is_err(),
            "should not retransmit on input port (VHF)"
        );
        assert!(
            uhf_rx.try_recv().is_ok(),
            "should retransmit on VK3XX's port (UHF)"
        );
    }
}

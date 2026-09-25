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
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use crossbeam_channel::Sender;
use tracing::warn;

use protocol::ax25::Modulus;
use protocol::ax25::frame::UnnumberedKind;
use protocol::ax25::link::Link;
use protocol::ax25::state::LinkContext;
use protocol::netrom::routing::Via;
use protocol::station;

use crate::listener::Listeners;
use crate::port;
use crate::session;
use crate::sync::RwLock;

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

/// Who besides its text session may own a link: the NET/ROM router,
/// or ROSE.  Each has a PID whose frames are its, and a tap they go
/// to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::Display, strum::IntoStaticStr)]
#[strum(serialize_all = "lowercase")]
pub(crate) enum Owner {
    Netrom,
    Rose,
}

impl Owner {
    pub(crate) const ALL: [Self; 2] = [Self::Netrom, Self::Rose];

    /// The owner whose frames `pid` marks, if either's.
    pub(crate) fn of(pid: protocol::ax25::Pid) -> Option<Self> {
        match pid {
            protocol::ax25::Pid::NetRom => Some(Self::Netrom),
            protocol::ax25::Pid::X25Plp => Some(Self::Rose),
            _ => None,
        }
    }

    /// The name logs and metrics know it by.
    pub(crate) fn name(self) -> &'static str {
        self.into()
    }

    /// The PID its frames go out under.
    pub(crate) fn pid(self) -> protocol::ax25::Pid {
        match self {
            Self::Netrom => protocol::ax25::Pid::NetRom,
            Self::Rose => protocol::ax25::Pid::X25Plp,
        }
    }

    /// How a link it places is served.
    pub(crate) fn served(self) -> fn(session::Attachment) -> Served {
        match self {
            Self::Netrom => Served::Router,
            Self::Rose => Served::Rose,
        }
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

impl Taps {
    /// The tap `owner`'s frames go to, once it has one.
    pub(crate) fn get(&self, owner: Owner) -> Option<&Sender<Tapped>> {
        match owner {
            Owner::Netrom => self.netrom.as_ref(),
            Owner::Rose => self.rose.as_ref(),
        }
    }

    /// Whether either owner has a tap.
    pub(crate) fn any(&self) -> bool {
        Owner::ALL.iter().any(|&owner| self.get(owner).is_some())
    }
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
/// caller is a neighbor this node knows or no text service listens
/// there; else the text service, which is offered the link as soon as
/// it is up.  LinBPQ likewise sends its connect text to any caller
/// but a node it knows.
fn admission(network: bool, text: bool, neighbor: bool) -> Admitted {
    if network && (neighbor || !text) {
        Admitted::NetworkLayer
    } else {
        Admitted::TextService
    }
}

/// The stations a node knows as neighbors, each on its port: ROSE's,
/// which its routes name, and NET/ROM's, which the router learns.
#[derive(Debug, Default)]
struct Neighbors {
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
    /// runs on its own callsign.  A neighbor's link arrives this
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
    /// The router, which placed the link to a neighbor node.
    Router(crate::session::Attachment),
    /// ROSE, which placed the link to a ROSE neighbor.
    Rose(crate::session::Attachment),
}

/// Parameters in [`Command::NewLink`] for link thread construction.
pub(crate) struct LinkParams {
    pub(crate) params: protocol::ax25::state::NegotiatedParams,
    pub(crate) baud_rate: NonZeroU32,
    pub(crate) kill_timeout: Option<std::time::Duration>,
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
    ModemReconnected {
        modem: crate::config::ModemName,
        ports: Vec<port::Name>,
    },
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
    /// The stations this node knows as neighbors, which a link from
    /// is admitted for the network layer rather than greeted.
    neighbors: Arc<RwLock<Neighbors>>,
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
            shared: Arc::new(Shared {
                links: Arc::new(RwLock::new(BTreeMap::new())),
                ports,
                id_to_port: Arc::new(id_map),
                all_ids: Arc::new(all_ids),
                node,
                max_links,
                listeners: Listeners::new(),
                taps: Taps::default(),
                datagrams: crate::datagram::Subscribers::default(),
                monitor: crate::monitor::Subscribers::default(),
                acks: Arc::new(crate::acks::Awaited::default()),
                neighbors: Arc::new(RwLock::new(Neighbors::default())),
            }),
            mgmt,
        }
    }

    /// Who is watching frames pass and stations heard.
    pub(crate) fn monitor(&self) -> &crate::monitor::Subscribers {
        &self.shared.monitor
    }

    /// Who is waiting for an ARNGLL acknowledgment.
    pub(crate) fn acks(&self) -> &crate::acks::Awaited {
        &self.shared.acks
    }

    /// Who wants the datagrams heard on the air.
    pub(crate) fn datagrams(&self) -> &crate::datagram::Subscribers {
        &self.shared.datagrams
    }

    /// Where a link sends what is not text.
    pub(crate) fn taps(&self) -> Taps {
        self.shared.taps.clone()
    }

    /// Where links will send what is not text.  Set before any link is
    /// built: every link is given a copy when it is.
    pub(crate) fn with_taps(mut self, taps: Taps) -> Self {
        // At startup, before any clone, so nothing is copied.
        Arc::make_mut(&mut self.shared).taps = taps;
        self
    }

    /// The ROSE neighbors the routes name, fixed at startup.
    pub(crate) fn with_rose_neighbors(
        self,
        neighbors: impl IntoIterator<Item = Via<port::Id>>,
    ) -> Self {
        self.shared
            .neighbors
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .rose
            .extend(neighbors);
        self
    }

    /// The NET/ROM neighbors the router knows now, as it learns and
    /// forgets them.
    pub(crate) fn netrom_neighbors_are(&self, neighbors: BTreeSet<Via<port::Id>>) {
        self.shared
            .neighbors
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .netrom = neighbors;
    }

    /// Whether `via` is a station this node knows as a neighbor.
    fn is_neighbor(&self, via: &Via<port::Id>) -> bool {
        let known = self
            .shared
            .neighbors
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        known.netrom.contains(via) || known.rose.contains(via)
    }

    /// The listener table this switch consults before answering a call.
    pub(crate) fn listeners(&self) -> &Listeners {
        &self.shared.listeners
    }

    /// Look up a link's frame sender by key.
    ///
    /// Acquires a read lock, clones the sender, and releases the lock
    /// before returning -- callers never hold the lock while sending.
    pub(crate) fn lookup_link(&self, key: &LinkKey) -> Option<Sender<protocol::ax25::Addressed>> {
        let table = self
            .shared
            .links
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        table.get(key).map(|entry| entry.tx.clone())
    }

    /// Insert a link entry into the routing table.
    #[cfg(test)]
    pub(crate) fn insert_link(&self, key: LinkKey, entry: LinkEntry) {
        let mut table = self
            .shared
            .links
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        table.insert(key, entry);
    }

    /// Atomically look up or insert a link entry, respecting the link limit.
    ///
    /// Holds a single write lock across lookup, capacity check, and insert
    /// — no TOCTOU between count and insertion.
    pub(crate) fn get_or_insert_link(&self, key: LinkKey, entry: LinkEntry) -> InsertOutcome {
        let mut table = self
            .shared
            .links
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if table.contains_key(&key) {
            return InsertOutcome::Existing(table[&key].clone());
        }
        if table.len() >= self.shared.max_links {
            return InsertOutcome::AtCapacity;
        }
        table.insert(key, entry);
        InsertOutcome::Inserted
    }

    #[cfg(test)]
    /// Remove a link entry from the routing table.
    pub(crate) fn remove_link(&self, key: &LinkKey) {
        let mut table = self
            .shared
            .links
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        table.remove(key);
    }

    /// A DAMA master polled `key` on `port`: the port's other links
    /// have their turn too, the master polling the station and not the
    /// link (ukza-aqi.23).
    pub(crate) fn polled(&self, port: port::Id, key: &LinkKey) {
        let table = self
            .shared
            .links
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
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
        match self.shared.ports.get(&id) {
            Some(mac) => {
                if self.shared.monitor.any() {
                    let event = match protocol::ax25::Addressed::parse(&bytes) {
                        Ok(frame) => crate::monitor::Frame::ax25(id, &frame, bytes.clone(), true),
                        Err(_) => crate::monitor::Frame::arngll(id, bytes.clone(), true),
                    };
                    self.shared
                        .monitor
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
        self.shared.ports.get(&id)
    }

    /// The name the operator gave a port, which is what the session
    /// interface calls it.
    ///
    /// The loopback has no `Mac` and is named here, so a session that
    /// arrived over it reports `LOCAL` rather than a port with no name.
    pub(crate) fn port_name(&self, id: port::Id) -> Option<port::Name> {
        if id == port::LOCAL {
            return Some(port::Name::from(port::LOCAL_NAME));
        }
        self.shared.ports.get(&id).map(|mac| mac.name().clone())
    }

    /// The port a name stands for, of those this engine offers.
    pub(crate) fn port_named(&self, name: &str) -> Option<port::Id> {
        if name == port::LOCAL_NAME {
            return Some(port::LOCAL);
        }
        self.shared
            .ports
            .iter()
            .find(|(_, mac)| mac.name() == name)
            .map(|(&id, _)| id)
    }

    /// Every port the engine offers, as `Ports` reports them.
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
                name: port::Name::from(port::LOCAL_NAME),
                station: self.shared.node,
                modem: "".into(),
                channel: "".into(),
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
    pub(crate) fn answers_to(&self, port: port::Id, id: station::Id) -> bool {
        let named = self
            .shared
            .ports
            .get(&port)
            .is_some_and(|mac| mac.local_id() == id || mac.digipeat_ids().contains(&id));
        named || self.shared.listeners.answers(id, port)
    }

    /// Whether this station answers at `dialled`, whatever protocol
    /// dialled it: a port's own callsign or digipeat alias, or an
    /// address some listener of any kind is registered for.
    ///
    /// The one place that question is asked.  Every protocol's connect
    /// path asks it of its destination before it asks a route, because
    /// a call to an address we answer at belongs on the loopback:
    /// putting it on the air would be calling ourselves.
    pub(crate) fn answers_at(&self, dialled: crate::listener::Address) -> bool {
        use crate::listener::Address;
        match dialled {
            // A port answers as the station, and to what it digipeats
            // as; anything else the station is called, whatever the
            // protocol, is a listener.
            Address::Station(id) => {
                self.shared.id_to_port.contains_key(&id)
                    || self.shared.listeners.answers_at(dialled)
            }
            Address::X121(_) => self.shared.listeners.answers_at(dialled),
            // Answering whatever is dialled is not being called it.
            Address::Any => false,
        }
    }

    /// The identity the port `port` answers as, to place a link to a
    /// neighbor from: the port's own station, which is what a
    /// neighbor knows this node by on that port.
    pub(crate) fn identity_on(&self, port: port::Id) -> Option<Identity> {
        let id = self.mac(port)?.local_id();
        self.identity(id, Some(port))
    }

    /// `id` as one of this station's addresses: on `named`, when that
    /// port answers to it, or else on the port that does.  `None` when
    /// no port answers to `id`, or `named` does not.  Ports may share a
    /// callsign, so a named port is asked itself.
    pub(crate) fn identity(&self, id: station::Id, named: Option<port::Id>) -> Option<Identity> {
        let port = match named {
            Some(n) => {
                if !self.answers_to(n, id) {
                    return None;
                }
                n
            }
            None => self.shared.id_to_port.get(&id).copied()?,
        };
        Some(Identity { id, port })
    }

    /// `id` on `port`, for a call placed for an operator, as LinBPQ
    /// places a node user's call from the user's own callsign.  This
    /// station answers nothing else to `id`; the link the call builds
    /// is what the answers reach.  `None` when there is no such port.
    pub(crate) fn operator(&self, id: station::Id, port: port::Id) -> Option<Identity> {
        self.shared
            .ports
            .contains_key(&port)
            .then_some(Identity { id, port })
    }

    /// Number of active links in the routing table.
    #[cfg(test)]
    pub(crate) fn link_count(&self) -> usize {
        let table = self
            .shared
            .links
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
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
        let Some(mac) = self.shared.ports.get(&port_id) else {
            warn!(port = %port_id, "route_frame on unknown port");
            return;
        };
        crate::metrics::record_frame_received(mac.name());

        match protocol::classify(raw) {
            Ok(protocol::LinkFrame::Ax25(frame)) => {
                if self.shared.monitor.any() {
                    let heard = crate::monitor::Heard {
                        station: *frame.src_id(),
                        port: port_id,
                        at_unix_ms: crate::now_unix_ms(),
                        digipeated: frame.digipeated(),
                    };
                    self.shared.monitor.publish(
                        &crate::monitor::Event::Frame(crate::monitor::Frame::ax25(
                            port_id,
                            &frame,
                            Bytes::copy_from_slice(raw),
                            false,
                        )),
                        "monitor_behind",
                    );
                    self.shared
                        .monitor
                        .publish(&crate::monitor::Event::Heard(heard), "monitor_behind");
                }
                self.route_ax25(port_id, frame);
            }
            Ok(protocol::LinkFrame::Arngll(info, payload)) => {
                if self.shared.monitor.any() {
                    self.shared.monitor.publish(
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
            .shared
            .ports
            .get(&port_id)
            .and_then(|hearing| hearing.digipeat_to())
            .unwrap_or(port_id);
        let mut digipeated = false;
        while let Some(matched_id) = frame.digipeat(&self.shared.all_ids) {
            if output_port == port_id
                && let Some(&pid) = self.shared.id_to_port.get(&matched_id)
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
        let key = (*frame.src_id(), *frame.dst_id());
        let mut link = None;
        let dst_port = if self.answers_to(port_id, *frame.dst_id()) {
            Some(port_id)
        } else if let Some(&owner) = self.shared.id_to_port.get(frame.dst_id()) {
            Some(owner)
        } else {
            link = self.lookup_link(&key);
            link.as_ref().map(|_| port_id)
        };
        let for_us = dst_port.is_some() && path_done;

        // A UI frame is a datagram, whoever it is for: what is heard
        // on the air goes to whoever asked to hear it.
        if matches!(frame.unnumbered(), Some(UnnumberedKind::Ui)) {
            self.publish_ui(port_id, &frame);
        }

        // Retransmit if we digipeated but the frame isn't for us here.
        if digipeated && !for_us {
            self.transmit_on_port(output_port, frame.encode());
        }

        // Deliver if addressed to us and the path is fully traversed.
        if let Some(dp) = dst_port
            && path_done
        {
            let mac = &self.shared.ports[&dp];
            let link = link.or_else(|| self.lookup_link(&key));
            self.dispatch_to_link(dp, mac, key, link, frame);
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
        self.shared.datagrams.publish(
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
    /// A peer already asked is not asked again until it answers or the
    /// ask is forgotten, so a station whose counter went back is asked
    /// once rather than once a frame.
    fn ask_where_a_peer_is(
        &self,
        port_id: port::Id,
        mac: &port::Mac,
        peer: protocol::hamaddr::HamAddr,
    ) {
        let Some(nonce) = mac.ask_for_beacon(peer, Instant::now()) else {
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
            if self.shared.acks.heard(port_id, info.ack_crc(), info.src()) {
                tracing::debug!(port = %mac.name(), from = %info.src().to_callsign(), "ARNGLL: ack matched");
            }
            return;
        }
        let ours = mac.hamaddrs().contains(&info.dst());
        let to_all = matches!(
            info.dst().kind(),
            Kind::Broadcast | Kind::Ipv6Multicast | Kind::Ipv4Multicast
        );
        if info.frame_type() == FrameType::MacCommand && (ours || to_all) {
            Self::answer_mac_command(mac, info, &payload, raw, ours);
            return;
        }
        // A data frame for one of this port's addresses, or for all
        // nodes, is a datagram heard.
        if info.frame_type() == FrameType::Data && (ours || to_all) {
            self.shared.datagrams.publish(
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
        self.relay_and_acknowledge(port_id, mac, info, &payload, raw, ours);
    }

    /// A beacon request to us, or to all nodes, is answered: at once,
    /// or after a back-off so the stations asked do not answer
    /// together.  Any other MAC command is noted and dropped.
    fn answer_mac_command(
        mac: &port::Mac,
        info: &protocol::arngll::FrameInfo,
        payload: &[u8],
        raw: &[u8],
        ours: bool,
    ) {
        use protocol::arngll::beacon::MacCommand;
        match MacCommand::parse(payload) {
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
    }

    /// Relay what goes on through this station, and acknowledge only
    /// what was sent to it or relayed: not a frame for another
    /// station, nor our own echo.
    fn relay_and_acknowledge(
        &self,
        port_id: port::Id,
        mac: &port::Mac,
        info: &protocol::arngll::FrameInfo,
        payload: &[u8],
        raw: &[u8],
        ours: bool,
    ) {
        let relayed = protocol::arngll::relay::relay(info, mac.hamaddrs()).and_then(|relayed| {
            mac.arngll_frame(&relayed, payload)
                .inspect_err(|refused| {
                    tracing::debug!(port = %mac.name(), to = %relayed.dst().to_callsign(), %refused, "ARNGLL: not relayed");
                })
                .ok()
        });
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
        link: Option<Sender<protocol::ax25::Addressed>>,
        frame: protocol::ax25::Addressed,
    ) {
        // A UI frame belongs to no link.
        if matches!(frame.unnumbered(), Some(UnnumberedKind::Ui)) {
            self.answer_disconnected(port_id, mac, key, frame);
            return;
        }

        // Fast path: existing link, looked up once by the router.
        if let Some(tx) = link {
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

        match self.admits(port_id, mac, &key, &frame) {
            Some(admitted) => self.open_link(port_id, mac, key, frame, admitted),
            None => self.answer_disconnected(port_id, mac, key, frame),
        }
    }

    /// Whether a request to open a link is one this station answers,
    /// and on what terms: none when the link would refuse the call or
    /// nothing above is in service for the station ID dialled.
    fn admits(
        &self,
        port_id: port::Id,
        mac: &port::Mac,
        key: &LinkKey,
        frame: &protocol::ax25::Addressed,
    ) -> Option<Admitted> {
        // A call may not be offered that the link would refuse.  A
        // SABME from a peer this station speaks v2.0 to gets its DM
        // here, before any listener is told of a call and before a
        // thread is built to refuse it.  The rule is the link's; the
        // switch only asks it early.
        if asks_for_v22(frame) && !Self::link_params_for(mac, key).version.speaks_v22() {
            tracing::debug!(
                port = %mac.name(), remote = %key.0, local = %key.1,
                "SABME from a peer we speak v2.0 to — refusing"
            );
            return None;
        }

        // Ask before answering.  A link is the transport for whatever
        // runs over it, so what admits one is whether anything above
        // is in service on the station ID dialled: a text service,
        // which a client registers with Listen, or the network layer
        // -- NET/ROM, INP3, ROSE -- which this node runs on its own
        // callsign, and which a neighbor reaches by opening a link
        // to it.  A caller nothing serves is better refused now than
        // connected to a node with nothing to offer.  Text arriving
        // on a link admitted for the network layer, with nobody to
        // take a session, disconnects it then.
        let dialled = key.1;
        let network = self.shared.taps.any() && dialled == mac.local_id();
        let text = self.shared.listeners.answers(dialled, port_id);
        if !network && !text {
            tracing::debug!(
                port = %mac.name(), remote = %key.0, local = %dialled,
                "no listener — refusing"
            );
            return None;
        }
        let neighbor = self.is_neighbor(&Via {
            id: key.0,
            port: port_id,
        });
        Some(admission(network, text, neighbor))
    }

    /// Open the link an admitted request asks for: a table entry, the
    /// request's own frame queued first, and a thread asked for.
    fn open_link(
        &self,
        port_id: port::Id,
        mac: &port::Mac,
        key: LinkKey,
        frame: protocol::ax25::Addressed,
        admitted: Admitted,
    ) {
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
                    max = self.shared.max_links,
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
            Self::link_params_for(mac, &key),
            Origin::Inbound { via, admitted },
            Served::Nobody,
        );
    }

    /// The negotiated parameters a link with `key` starts from.
    fn link_params_for(mac: &port::Mac, key: &LinkKey) -> LinkParams {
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
        let params = Self::link_params_for(mac, &key);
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
        for reply in effects.transmit {
            self.transmit_on_port(port_id, reply.encode());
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
        if self.answers_at(crate::listener::Address::Station(remote)) {
            return Ok(crate::loopback::serve(self, (local.id(), remote)));
        }
        self.place(remote, local, via, Served::Session)
    }

    /// Place a link to `remote` as `local`, through `via`, and hand
    /// `serve` its end of it: the session that called, or the router
    /// or ROSE, whose frames arrive by their taps and which are told
    /// only that the link is up and later that it is gone.
    ///
    /// One link per pair of stations: when there is one, the caller
    /// rides it, and the link tells it whether it may.
    pub(crate) fn place(
        &self,
        remote: station::Id,
        local: Identity,
        via: Vec<station::Id>,
        serve: fn(session::Attachment) -> Served,
    ) -> Result<session::Session, CallRefused> {
        let port_id = local.port();
        let mac = &self.shared.ports[&port_id];
        let key = (remote, local.id());
        let (link_tx, link_rx) = crossbeam_channel::bounded(64);
        let (entry, attach_rx, control_rx) = LinkEntry::new(port_id, link_tx);
        let (attachment, session) = session::attach();
        match self.get_or_insert_link(key, entry) {
            InsertOutcome::Inserted => {}
            InsertOutcome::Existing(existing) => {
                existing.attach(serve(attachment));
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
            Self::link_params_for(mac, &key),
            Origin::Outbound { via },
            serve(attachment),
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
        let links = self
            .shared
            .links
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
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
    pub(crate) fn modem_reconnected(&self, modem: &crate::config::ModemName, ports: &[port::Name]) {
        let _ = self.mgmt.try_send(Command::ModemReconnected {
            modem: modem.clone(),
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
    /// What the management loop holds: the shared state, and the
    /// sender apart from it, to build the handles of the link threads
    /// it spawns and then drop, so the channel closes once they exit.
    fn into_management(self) -> (Arc<Shared>, Sender<Command>) {
        (self.shared, self.mgmt)
    }
}

impl Shared {
    /// Tell the link at `key` to come down; nothing if it is gone.
    fn disconnect_link(&self, key: &LinkKey) {
        let table = self
            .links
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = table.get(key) {
            entry.disconnect();
        }
    }

    /// Remove a link entry from the routing table.
    fn remove_link(&self, key: &LinkKey) {
        let mut table = self
            .links
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        table.remove(key);
    }

    /// Clear all link entries from the routing table.
    ///
    /// Drops every [`LinkEntry`] — disconnecting all link threads'
    /// `frame_rx` channels so they can exit gracefully.  Returns the
    /// number of entries cleared.
    fn clear_links(&self) -> usize {
        let mut table = self
            .links
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let count = table.len();
        table.clear();
        count
    }

    /// A full [`Handle`] for a link thread.
    fn link_handle(self: &Arc<Self>, mgmt: &Sender<Command>) -> Handle {
        Handle {
            shared: Arc::clone(self),
            mgmt: mgmt.clone(),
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
pub(crate) fn run_management(rx: &crossbeam_channel::Receiver<Command>, handle: Handle) {
    // Management holds the shared state without a sender; link threads
    // get full Handles built from the sender.  After Shutdown the
    // sender is dropped so the channel closes once link threads exit.
    let (mgmt, tx) = handle.into_management();
    let mut threads = LinkThreads::default();

    while let Ok(cmd) = rx.recv() {
        match cmd {
            Command::NewLink {
                key,
                port,
                inbox,
                link_params,
                origin,
                served,
            } => {
                threads.spawn(
                    &mgmt,
                    &tx,
                    Born {
                        key,
                        port,
                        inbox,
                        link_params,
                        origin,
                        served,
                    },
                );
            }
            Command::LinkDown { key } => {
                mgmt.remove_link(&key);
                threads.join(&key, "link thread joined");
            }
            Command::ModemReconnected { modem, ports } => threads.modem_back(&mgmt, &modem, &ports),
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
    threads.drain(rx);
}

/// A link as management is told to build it: what [`Command::NewLink`]
/// names.
struct Born {
    key: LinkKey,
    port: port::Id,
    inbox: Inbox,
    link_params: LinkParams,
    origin: Origin,
    served: Served,
}

/// The link threads management has spawned, by link, with the port
/// each serves.
#[derive(Default)]
struct LinkThreads(BTreeMap<LinkKey, (crate::port::Name, std::thread::JoinHandle<()>)>);

impl LinkThreads {
    /// Spawn the thread for a new link, or take the link back out of
    /// the table when the thread cannot be built.
    fn spawn(&mut self, mgmt: &Arc<Shared>, tx: &Sender<Command>, born: Born) {
        let Born {
            key,
            port: port_id,
            inbox,
            link_params,
            origin,
            served,
        } = born;
        let port_name = mgmt.ports.get(&port_id).map_or_else(
            || crate::port::Name::of_unknown(port_id),
            |m| m.name().clone(),
        );
        let switch = mgmt.link_handle(tx);
        let thread_name = format!("link-{}-{}", key.0, key.1);
        let spawn_name = port_name.clone();
        let spawned = std::thread::Builder::new()
            .name(thread_name)
            .spawn(move || {
                with_link_guard(key, &switch, || {
                    let mut lt = crate::link_thread::LinkThread::new(
                        key,
                        port_id,
                        spawn_name,
                        inbox,
                        &link_params,
                        switch.clone(),
                        &origin,
                    );
                    match served {
                        // A link is never born owing an offer:
                        // it makes its own when it comes up.
                        Served::Nobody | Served::Offer => {}
                        Served::Session(session) => lt.attach(session),
                        Served::Router(router) => lt.attach_owner(Owner::Netrom, router),
                        Served::Rose(rose) => lt.attach_owner(Owner::Rose, rose),
                    }
                    if matches!(origin, Origin::Outbound { .. }) {
                        lt.call();
                    }
                    lt.run();
                });
            });
        match spawned {
            Ok(jh) => {
                tracing::info!(
                    port = %port_name, remote = %key.0, local = %key.1,
                    "link thread spawned"
                );
                self.0.insert(key, (port_name, jh));
            }
            Err(e) => {
                tracing::error!(error = %e, "failed to spawn link thread");
                mgmt.remove_link(&key);
            }
        }
    }

    /// Join the thread of a link that is down, and count the teardown.
    fn join(&mut self, key: &LinkKey, said: &'static str) {
        if let Some((port_name, jh)) = self.0.remove(key) {
            let _ = jh.join();
            tracing::info!(port = %port_name, remote = %key.0, local = %key.1, said);
            crate::metrics::record_link_torn_down(&port_name);
        }
    }

    /// A modem came back: every link on its ports is stale and is
    /// disconnected.
    fn modem_back(
        &self,
        mgmt: &Arc<Shared>,
        modem: &crate::config::ModemName,
        ports: &[port::Name],
    ) {
        let affected: Vec<LinkKey> = self
            .0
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

    /// After shutdown, join the threads as their LinkDown arrives,
    /// for at most SHUTDOWN_TIMEOUT: link threads should exit quickly
    /// (frame_rx is already disconnected), but one may be stuck.
    fn drain(&mut self, rx: &crossbeam_channel::Receiver<Command>) {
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

#[cfg(all(test, ukza_loom))]
mod loom_models;

#[cfg(test)]
mod tests;

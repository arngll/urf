// SPDX-License-Identifier: ISC

//! Who answers an incoming call.
//!
//! packetd speaks the protocols; it does not decide what a connection
//! means.  The session daemon says which callsigns it serves by
//! registering listeners here, and a call to a callsign nobody is
//! listening for is refused rather than answered by a node with
//! nothing to say.  That decision belongs on this side: a filter on
//! the far side would mean answering callers nobody serves, and the
//! peer would have been told the connection succeeded before anyone
//! knew whether it could.
//!
//! The switch consults this table and offers answered calls into it;
//! the session server registers listeners and takes calls from them,
//! one `Accept` at a time.  A call waits in its listener's `Calls`
//! until an `Accept` takes it, and an `Accept` that is given up on
//! takes nothing: the call stays for the next.
//!
//! Design: `docs/packetd/design/packet-api.md`, and
//! [ax25-netrom-architecture](/docs/packetd/design/ax25-netrom-architecture.md).

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroUsize;
use std::sync::Arc;

use urf::types::rose;
use urf::types::station;

use crate::port;
use crate::session::Session;
use crate::switch::LinkKey;
use crate::sync::{AtomicU64, RwLock};

/// Names one registered listener.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Id(pub(crate) u64);

impl std::fmt::Display for Id {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "listener {}", self.0)
    }
}

/// The protocol a listener answers, and a circuit is spoken over.
/// ARNGLL is not here: it has no connected mode, and is spoken through
/// datagrams alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Ax25,
    Netrom,
    Inp3,
    Rose,
}

pub(crate) enum Answer {
    Up(Session),
    Held(Held),
}

pub(crate) enum Held {
    Ax25(Box<crate::switch::Held>),
    Netrom(crate::served::Held<protocol::netrom::transport::CircuitId>),
    Rose(crate::served::Held<crate::rose::CallKey>),
}

impl Held {
    pub(crate) async fn accept(self) -> Option<Session> {
        match self {
            Self::Ax25(held) => held.accept(),
            Self::Netrom(held) => held.accept().await,
            Self::Rose(held) => held.accept().await,
        }
    }

    #[cfg(test)]
    pub(crate) fn answer(self) -> Option<tokio::sync::oneshot::Receiver<Option<Session>>> {
        match self {
            Self::Ax25(_) => None,
            Self::Netrom(held) => Some(held.answer()),
            Self::Rose(held) => Some(held.answer()),
        }
    }
}

/// A call that arrived for a listener and is waiting to be taken.
pub(crate) enum Incoming {
    Held {
        key: LinkKey,
        port: port::Num,
        held: Box<crate::switch::Held>,
    },
    /// An AX.25 link a peer opened, offered when its first text frame
    /// arrived.
    Link {
        /// The link, as the switch keys it: (remote, local).  The
        /// local half is what the caller dialled, which is not always
        /// the listener's own address: a wildcard listener answers
        /// whatever is called, and the session daemon resolves the
        /// service from it.
        key: LinkKey,
        /// The port it arrived on.
        port: port::Num,
        /// The session's end of the link, already connected.
        session: Session,
        on_layer3_link: bool,
    },
    /// A NET/ROM circuit a node asked for, offered before it is
    /// accepted: taking it is accepting.
    Circuit {
        /// The port its frames arrived on.
        port: port::Num,
        /// The node asking.
        node: station::Id,
        /// The operator at that node the circuit is for.
        user: station::Id,
        /// What was dialled: our node, or an application it advertises.
        dialled: station::Id,
        /// Whether the route to the node is INP3's word, which is what
        /// an INP3 listener answers.
        by_inp3: bool,
        /// The session's end of the circuit.
        session: Answer,
    },
    /// A ROSE virtual call to this node's X.121 address, offered
    /// before it is accepted: taking it is accepting.
    Rose {
        /// The port its packets arrived on.
        port: port::Num,
        /// What was dialled: this node's address.
        called: rose::Address,
        callsign: station::Id,
        /// The calling node's address.
        calling: rose::Address,
        /// The operator calling, from the facilities.
        user: station::Id,
        /// The session's end of the call.
        session: Answer,
    },
}

/// Who a call is between, however it arrived.
///
/// Every transport parses its own wire identity into this at the
/// boundary, so nothing above has to match on which one it was.  The
/// question this answers used to be answered by a match per variant
/// in the session server, which is where a field goes missing from
/// one arm and not the others (ukza-6tc, ukza-rap).
pub(crate) struct Taken {
    /// What it arrived over.
    pub(crate) protocol: Kind,
    /// The distant end.
    pub(crate) remote: Address,
    /// This end: what the caller dialled, which is not always the
    /// listener's own address.
    pub(crate) local: Address,
    /// The operator behind the circuit, where the protocol names one
    /// apart from its addresses.  `None` on an AX.25 link, whose
    /// remote is the operator.
    pub(crate) user: Option<station::Id>,
    pub(crate) called: Option<station::Id>,
    pub(crate) on_layer3_link: bool,
    /// The session's end of it.
    pub(crate) session: Answer,
}

impl Incoming {
    /// The kind of listener that answers this call, and the other
    /// kind that serves it when none of the first does.  INP3 is
    /// routing, not transport: a circuit is served by an INP3 listener
    /// or a NET/ROM one, those of the route's own word first.
    fn kinds(&self) -> (Kind, Option<Kind>) {
        match self {
            Self::Link { .. } | Self::Held { .. } => (Kind::Ax25, None),
            Self::Circuit { by_inp3: true, .. } => (Kind::Inp3, Some(Kind::Netrom)),
            Self::Circuit { by_inp3: false, .. } => (Kind::Netrom, Some(Kind::Inp3)),
            Self::Rose { .. } => (Kind::Rose, None),
        }
    }

    /// Who this call is between, and the session that serves it.
    pub(crate) fn taken(self) -> Taken {
        let protocol = self.kinds().0;
        match self {
            Self::Held { key, held, .. } => Taken {
                protocol,
                remote: Address::Station(key.0),
                local: Address::Station(key.1),
                user: None,
                called: None,
                on_layer3_link: false,
                session: Answer::Held(Held::Ax25(held)),
            },
            Self::Link { key, session, on_layer3_link, .. } => Taken {
                protocol,
                remote: Address::Station(key.0),
                local: Address::Station(key.1),
                user: None,
                called: None,
                on_layer3_link,
                session: Answer::Up(session),
            },
            // The remote is the node that asked, and what it dialled
            // is ours.
            Self::Circuit { node, user, dialled, session, .. } => Taken {
                protocol,
                remote: Address::Station(node),
                local: Address::Station(dialled),
                user: Some(user),
                called: None,
                on_layer3_link: false,
                session,
            },
            // A ROSE call: the calling node is the remote, what it
            // dialled is ours, and the operator is from the
            // facilities.
            Self::Rose { called, callsign, calling, user, session, .. } => Taken {
                protocol,
                remote: Address::X121(calling),
                local: Address::X121(called),
                user: Some(user),
                called: Some(callsign),
                on_layer3_link: false,
                session,
            },
        }
    }

    /// The address the caller dialled.
    fn dialled(&self) -> Address {
        match self {
            Self::Link { key, .. } | Self::Held { key, .. } => Address::Station(key.1),
            Self::Circuit { dialled, .. } => Address::Station(*dialled),
            Self::Rose { called, .. } => Address::X121(*called),
        }
    }

    /// The port a listener is matched on; none for a circuit above
    /// the links, which any listener of its kind answers.
    fn matched_on(&self) -> Option<port::Num> {
        match self {
            Self::Link { port, .. } | Self::Held { port, .. } => Some(*port),
            Self::Circuit { .. } | Self::Rose { .. } => None,
        }
    }

    /// The port it arrived on.  Every call packetd takes came over a
    /// link, so every one of them has one.
    pub(crate) fn arrived_on(&self) -> port::Num {
        match self {
            Self::Link { port, .. }
            | Self::Held { port, .. }
            | Self::Circuit { port, .. }
            | Self::Rose { port, .. } => *port,
        }
    }
}

/// Where a listener's calls wait to be taken.
///
/// Shared by every `Accept` outstanding on the listener.  Taking is
/// cancel-safe: an `Accept` given up on while it waits leaves the next
/// call where it was, for the next `Accept`.  The queue is async on
/// the taking side because that is where the waiting happens; the
/// switch, on its threads, only ever offers without waiting.
#[derive(Clone)]
pub(crate) struct Calls(async_channel::Receiver<Incoming>);

impl Calls {
    /// Wait for the next call.  `None` once the listener is gone.
    pub(crate) async fn take(&self) -> Option<Incoming> {
        self.0.recv().await.ok()
    }

    pub(crate) fn close(&self) {
        self.0.close();
        while self.0.try_recv().is_ok() {}
    }

    /// How many calls are waiting.
    pub(crate) fn waiting(&self) -> usize {
        self.0.len()
    }
}

/// An address a listener answers, or a circuit's end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Address {
    /// One callsign.
    Station(station::Id),
    /// One X.121 address (ROSE).
    X121(rose::Address),
    /// Whatever is dialled: how a station that serves everything says
    /// so once instead of enumerating.
    Any,
}

impl Address {
    /// Whether a listener with this address answers `dialled`.
    fn answers(self, dialled: Address) -> bool {
        match self {
            Self::Any => true,
            own => own == dialled,
        }
    }
}

/// The ports a listener answers on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Ports {
    /// Every port the engine has.
    Every,
    /// Only these.
    Only(BTreeSet<port::Num>),
}

impl Ports {
    /// `Only` the ports named, or `Every` when none are.
    pub(crate) fn named(ports: impl IntoIterator<Item = port::Num>) -> Self {
        let set: BTreeSet<port::Num> = ports.into_iter().collect();
        if set.is_empty() { Self::Every } else { Self::Only(set) }
    }

    fn answer_on(&self, port: port::Num) -> bool {
        match self {
            Self::Every => true,
            Self::Only(set) => set.contains(&port),
        }
    }
}

/// What a listener answers, and where its calls queue up.
struct Registered {
    kind: Kind,
    address: Address,
    ports: Ports,
    /// Calls waiting to be taken.
    waiting: async_channel::Sender<Incoming>,
}

/// Every listener the session daemon has registered.
///
/// Read on every inbound connection request and written only when the
/// daemon registers or drops a listener, so the lock is read-heavy in
/// exactly the way [`crate::switch::Handle`]'s link table is.
#[derive(Clone, Default)]
pub(crate) struct Listeners {
    registered: Arc<RwLock<BTreeMap<Id, Registered>>>,
    next: Arc<AtomicU64>,
}

impl Listeners {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Register a listener, returning its id and the queue its calls
    /// arrive on.
    pub(crate) fn register(
        &self,
        kind: Kind,
        address: Address,
        ports: Ports,
        backlog: NonZeroUsize,
    ) -> (Id, Calls) {
        let id = Id(self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        let (waiting, calls) = async_channel::bounded(backlog.get());
        let mut table = self.registered.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        table.insert(id, Registered { kind, address, ports, waiting });
        (id, Calls(calls))
    }

    /// Drop a listener.  Calls already taken are unaffected; calls
    /// still waiting are refused when their queue is dropped.
    pub(crate) fn remove(&self, id: Id) -> bool {
        let mut table = self.registered.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        table.remove(&id).is_some()
    }

    /// Whether anyone would answer an AX.25 call to `dialled` on
    /// `port`.
    ///
    /// Asked before a link is built, so that a call nobody serves is
    /// refused while refusing still costs nothing.
    pub(crate) fn answers(&self, dialled: station::Id, port: port::Num) -> bool {
        let table = self.registered.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        table.values().any(|l| l.matches(Kind::Ax25, Address::Station(dialled), Some(port)))
    }

    /// Whether any listener, of any kind, holds `dialled` as an
    /// address this station answers at.
    ///
    /// Every protocol registers here under the same [`Address`], so
    /// this is the one place that knows what the station is called,
    /// whatever called it: a NET/ROM endpoint is ours to an AX.25
    /// caller, and an X.121 address is ours to a ROSE one.
    ///
    /// Not "would this call be answered" but "is this one of ours", so
    /// a listener that answers whatever is dialled does not make every
    /// address ours: it says what the station serves, not what it is
    /// called.  Only a listener naming the address counts.
    pub(crate) fn answers_at(&self, dialled: Address) -> bool {
        let table = self.registered.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        table.values().any(|l| l.address == dialled)
    }

    /// Hand a connected call to whoever is listening for it.
    ///
    /// The listeners of the call's own kind are asked before those of
    /// the other kind that serves it, and within a kind the most
    /// specific first: one that names the address before one that
    /// answers anything, and one that names the port before one on
    /// every port, so a wildcard never shadows a service registered
    /// for one callsign.  Returns the call back when nobody is
    /// listening or every listener that would take it has a full
    /// backlog, so the caller can refuse it rather than leave the peer
    /// connected to nothing.
    pub(crate) fn offer(&self, call: Incoming) -> Result<(), Incoming> {
        let table = self.registered.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (first, then) = call.kinds();
        let answering_of = |kind: Kind| {
            let mut answering: Vec<&Registered> = table
                .values()
                .filter(|l| l.matches(kind, call.dialled(), call.matched_on()))
                .collect();
            answering.sort_by_key(|l| std::cmp::Reverse(l.specificity()));
            answering
        };
        let mut answering = answering_of(first);
        if let Some(then) = then {
            answering.extend(answering_of(then));
        }
        let mut call = call;
        for listener in answering {
            match listener.waiting.try_send(call) {
                Ok(()) => return Ok(()),
                // A full backlog is this listener refusing; another
                // listener may still want it.
                Err(async_channel::TrySendError::Full(returned))
                | Err(async_channel::TrySendError::Closed(returned)) => {
                    call = returned;
                }
            }
        }
        Err(call)
    }
}

impl Registered {
    /// Whether this listener answers a call of `kind` to `dialled` on
    /// `port`.
    fn matches(&self, kind: Kind, dialled: Address, port: Option<port::Num>) -> bool {
        self.kind == kind
            && self.address.answers(dialled)
            && port.is_none_or(|port| self.ports.answer_on(port))
    }

    /// How much this listener says: a named address counts for more
    /// than named ports, and either for more than neither.
    fn specificity(&self) -> u8 {
        let address = match self.address {
            Address::Station(_) | Address::X121(_) => 2,
            Address::Any => 0,
        };
        let ports = match self.ports {
            Ports::Only(_) => 1,
            Ports::Every => 0,
        };
        address + ports
    }
}

#[cfg(all(test, packetd_loom))]
mod loom_models;

#[cfg(test)]
mod tests;

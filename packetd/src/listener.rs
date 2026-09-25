// SPDX-License-Identifier: MIT

//! Who answers an incoming call.
//!
//! ukza speaks the protocols; it does not decide what a connection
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
//! Design: usrv's `docs/design/session-interface.md`, and
//! [ax25-netrom-architecture](/docs/design/ax25-netrom-architecture.md).

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroUsize;
use std::sync::Arc;

use protocol::rose::address::RoseAddress;
use protocol::station;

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

/// A call that arrived for a listener and is waiting to be taken.
pub(crate) enum Incoming {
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
        port: port::Id,
        /// The session's end of the link, already connected.
        session: Session,
    },
    /// A NET/ROM circuit a node asked for, offered before it is
    /// accepted: taking it is accepting.
    Circuit {
        /// The port its frames arrived on.
        port: port::Id,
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
        session: Session,
    },
    /// A ROSE virtual call to this node's X.121 address, offered
    /// before it is accepted: taking it is accepting.
    Rose {
        /// The port its packets arrived on.
        port: port::Id,
        /// What was dialled: this node's address.
        called: RoseAddress,
        /// The calling node's address.
        calling: RoseAddress,
        /// The operator calling, from the facilities.
        user: station::Id,
        /// The session's end of the call.
        session: Session,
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
    /// The session's end of it.
    pub(crate) session: Session,
}

impl Incoming {
    /// The kind of listener that answers this call, and the other
    /// kind that serves it when none of the first does.  INP3 is
    /// routing, not transport: a circuit is served by an INP3 listener
    /// or a NET/ROM one, those of the route's own word first.
    fn kinds(&self) -> (Kind, Option<Kind>) {
        match self {
            Self::Link { .. } => (Kind::Ax25, None),
            Self::Circuit { by_inp3: true, .. } => (Kind::Inp3, Some(Kind::Netrom)),
            Self::Circuit { by_inp3: false, .. } => (Kind::Netrom, Some(Kind::Inp3)),
            Self::Rose { .. } => (Kind::Rose, None),
        }
    }

    /// Who this call is between, and the session that serves it.
    pub(crate) fn taken(self) -> Taken {
        let protocol = self.kinds().0;
        match self {
            Self::Link { key, session, .. } => Taken {
                protocol,
                remote: Address::Station(key.0),
                local: Address::Station(key.1),
                user: None,
                session,
            },
            // The remote is the node that asked, and what it dialled
            // is ours.
            Self::Circuit {
                node,
                user,
                dialled,
                session,
                ..
            } => Taken {
                protocol,
                remote: Address::Station(node),
                local: Address::Station(dialled),
                user: Some(user),
                session,
            },
            // A ROSE call: the calling node is the remote, what it
            // dialled is ours, and the operator is from the
            // facilities.
            Self::Rose {
                called,
                calling,
                user,
                session,
                ..
            } => Taken {
                protocol,
                remote: Address::X121(calling),
                local: Address::X121(called),
                user: Some(user),
                session,
            },
        }
    }

    /// The address the caller dialled.
    fn dialled(&self) -> Address {
        match self {
            Self::Link { key, .. } => Address::Station(key.1),
            Self::Circuit { dialled, .. } => Address::Station(*dialled),
            Self::Rose { called, .. } => Address::X121(*called),
        }
    }

    /// The port a listener is matched on; none for a circuit above
    /// the links, which any listener of its kind answers.
    fn matched_on(&self) -> Option<port::Id> {
        match self {
            Self::Link { port, .. } => Some(*port),
            Self::Circuit { .. } | Self::Rose { .. } => None,
        }
    }

    /// The port it arrived on.  Every call ukza takes came over a
    /// link, so every one of them has one.
    pub(crate) fn arrived_on(&self) -> port::Id {
        match self {
            Self::Link { port, .. } | Self::Circuit { port, .. } | Self::Rose { port, .. } => *port,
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

    /// How many calls are waiting.
    pub(crate) fn waiting(&self) -> usize {
        self.0.len()
    }

    /// The next call, if one is waiting.
    #[cfg(test)]
    pub(crate) fn try_take(&self) -> Option<Incoming> {
        self.0.try_recv().ok()
    }
}

/// An address a listener answers, or a circuit's end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Address {
    /// One callsign.
    Station(station::Id),
    /// One X.121 address (ROSE).
    X121(RoseAddress),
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
    Only(BTreeSet<port::Id>),
}

impl Ports {
    /// `Only` the ports named, or `Every` when none are.
    pub(crate) fn named(ports: impl IntoIterator<Item = port::Id>) -> Self {
        let set: BTreeSet<port::Id> = ports.into_iter().collect();
        if set.is_empty() {
            Self::Every
        } else {
            Self::Only(set)
        }
    }

    fn answer_on(&self, port: port::Id) -> bool {
        match self {
            Self::Every => true,
            Self::Only(set) => set.contains(&port),
        }
    }

    /// The ports named, in order; none for `Every`.
    pub(crate) fn iter(&self) -> impl Iterator<Item = port::Id> + '_ {
        match self {
            Self::Every => None,
            Self::Only(set) => Some(set.iter().copied()),
        }
        .into_iter()
        .flatten()
    }
}

/// What a listener answers, and where its calls queue up.
struct Registered {
    kind: Kind,
    address: Address,
    ports: Ports,
    /// How many calls may wait.  Bounded: a backlog that grew without
    /// limit would accept callers the far end will never serve, and
    /// they would sit connected to nobody.
    backlog: NonZeroUsize,
    /// Calls waiting to be taken.
    waiting: async_channel::Sender<Incoming>,
}

/// A listener as `Status` reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Description {
    pub(crate) kind: Kind,
    pub(crate) address: Address,
    pub(crate) ports: Ports,
    pub(crate) backlog: NonZeroUsize,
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
        let mut table = self
            .registered
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        table.insert(
            id,
            Registered {
                kind,
                address,
                ports,
                backlog,
                waiting,
            },
        );
        (id, Calls(calls))
    }

    /// What a listener answers, for `Status`; `None` once it is gone.
    pub(crate) fn describe(&self, id: Id) -> Option<Description> {
        let table = self
            .registered
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        table.get(&id).map(|l| Description {
            kind: l.kind,
            address: l.address,
            ports: l.ports.clone(),
            backlog: l.backlog,
        })
    }

    /// Drop a listener.  Calls already taken are unaffected; calls
    /// still waiting are refused when their queue is dropped.
    pub(crate) fn remove(&self, id: Id) -> bool {
        let mut table = self
            .registered
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        table.remove(&id).is_some()
    }

    /// How many listeners are registered.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        let table = self
            .registered
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        table.len()
    }

    /// Whether anyone would answer an AX.25 call to `dialled` on
    /// `port`.
    ///
    /// Asked before a link is built, so that a call nobody serves is
    /// refused while refusing still costs nothing.
    pub(crate) fn answers(&self, dialled: station::Id, port: port::Id) -> bool {
        let table = self
            .registered
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        table
            .values()
            .any(|l| l.matches(Kind::Ax25, Address::Station(dialled), Some(port)))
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
        let table = self
            .registered
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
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
        let table = self
            .registered
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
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
    fn matches(&self, kind: Kind, dialled: Address, port: Option<port::Id>) -> bool {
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

#[cfg(all(test, ukza_loom))]
mod loom_models;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session;

    fn id(call: &str) -> station::Id {
        station::Id::try_from(call).unwrap()
    }

    fn backlog(n: usize) -> NonZeroUsize {
        NonZeroUsize::new(n).unwrap()
    }

    fn call_to(dialled: &str, port: port::Id) -> Incoming {
        let (_attachment, session) = session::attach();
        Incoming::Link {
            key: (id("N7LEM"), id(dialled)),
            port,
            session,
        }
    }

    fn key_of(call: &Incoming) -> LinkKey {
        let Incoming::Link { key, .. } = call else {
            panic!("a link");
        };
        *key
    }

    fn port_of(call: &Incoming) -> port::Id {
        let Incoming::Link { port, .. } = call else {
            panic!("a link");
        };
        *port
    }

    #[test]
    fn nobody_answers_a_call_to_a_callsign_no_one_registered() {
        let listeners = Listeners::new();
        listeners.register(
            Kind::Ax25,
            Address::Station(id("NJ7P")),
            Ports::Every,
            backlog(4),
        );
        assert!(!listeners.answers(id("W1AW"), port::num(1)));
        assert!(listeners.offer(call_to("W1AW", port::num(1))).is_err());
    }

    #[test]
    fn a_listener_answers_the_callsign_it_registered() {
        let listeners = Listeners::new();
        let (_id, calls) = listeners.register(
            Kind::Ax25,
            Address::Station(id("NJ7P")),
            Ports::Every,
            backlog(4),
        );
        assert!(listeners.answers(id("NJ7P"), port::num(1)));
        assert!(listeners.offer(call_to("NJ7P", port::num(1))).is_ok());
        assert_eq!(calls.try_take().map(|c| key_of(&c).1), Some(id("NJ7P")));
    }

    #[test]
    fn calls_waiting_are_counted_even_while_an_accept_waits_for_one() {
        use std::future::Future;
        let listeners = Listeners::new();
        let (_id, calls) = listeners.register(
            Kind::Ax25,
            Address::Station(id("NJ7P")),
            Ports::Every,
            backlog(4),
        );
        let mut pending = std::pin::pin!(calls.take());
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(pending.as_mut().poll(&mut cx).is_pending());
        assert!(listeners.offer(call_to("NJ7P", port::num(1))).is_ok());
        assert_eq!(
            calls.waiting(),
            1,
            "an accept waiting takes nothing from the count"
        );
        assert!(pending.as_mut().poll(&mut cx).is_ready());
        assert_eq!(calls.waiting(), 0);
    }

    fn circuit_to(dialled: &str, by_inp3: bool) -> Incoming {
        let (_attachment, session) = session::attach();
        Incoming::Circuit {
            port: port::num(1),
            node: id("N7LEM"),
            user: id("N7LEM-5"),
            dialled: id(dialled),
            by_inp3,
            session,
        }
    }

    fn route_of(call: &Incoming) -> bool {
        let Incoming::Circuit { by_inp3, .. } = call else {
            panic!("a circuit");
        };
        *by_inp3
    }

    #[test]
    fn a_circuit_goes_to_the_listener_of_its_routes_kind_first_and_the_other_kind_serves_it_too() {
        let listeners = Listeners::new();
        let (_n, netrom) = listeners.register(
            Kind::Netrom,
            Address::Station(id("NJ7P")),
            Ports::Every,
            backlog(4),
        );
        let (_i, inp3) = listeners.register(
            Kind::Inp3,
            Address::Station(id("NJ7P")),
            Ports::Every,
            backlog(4),
        );
        assert!(listeners.offer(circuit_to("NJ7P", true)).is_ok());
        assert_eq!(inp3.try_take().map(|c| route_of(&c)), Some(true));
        assert!(netrom.try_take().is_none());
        assert!(listeners.offer(circuit_to("NJ7P", false)).is_ok());
        assert_eq!(netrom.try_take().map(|c| route_of(&c)), Some(false));
        assert!(inp3.try_take().is_none());

        // Only an INP3 listener: a circuit routed by NET/ROM is still
        // served, and says so.
        let alone = Listeners::new();
        let (_i, inp3) = alone.register(
            Kind::Inp3,
            Address::Station(id("NJ7P")),
            Ports::Every,
            backlog(4),
        );
        assert!(alone.offer(circuit_to("NJ7P", false)).is_ok());
        assert_eq!(inp3.try_take().map(|c| route_of(&c)), Some(false));
        // An AX.25 listener is no listener for a circuit.
        let ax25 = Listeners::new();
        ax25.register(
            Kind::Ax25,
            Address::Station(id("NJ7P")),
            Ports::Every,
            backlog(4),
        );
        assert!(ax25.offer(circuit_to("NJ7P", true)).is_err());
    }

    #[test]
    fn a_wildcard_listener_answers_whatever_is_dialled() {
        let listeners = Listeners::new();
        let (_id, calls) = listeners.register(Kind::Ax25, Address::Any, Ports::Every, backlog(4));
        assert!(listeners.answers(id("W1AW"), port::num(4)));
        assert!(listeners.offer(call_to("W1AW", port::num(4))).is_ok());
        assert_eq!(calls.try_take().map(|c| key_of(&c).1), Some(id("W1AW")));
    }

    #[test]
    fn a_listener_bound_to_a_port_ignores_the_others() {
        let listeners = Listeners::new();
        listeners.register(
            Kind::Ax25,
            Address::Station(id("NJ7P")),
            Ports::named([port::num(2)]),
            backlog(4),
        );
        assert!(listeners.answers(id("NJ7P"), port::num(2)));
        assert!(!listeners.answers(id("NJ7P"), port::num(1)));
    }

    #[test]
    fn a_listener_that_names_the_address_is_offered_the_call_before_one_that_answers_anything() {
        let listeners = Listeners::new();
        let (_any, any) = listeners.register(Kind::Ax25, Address::Any, Ports::Every, backlog(4));
        let (_own, own) = listeners.register(
            Kind::Ax25,
            Address::Station(id("NJ7P")),
            Ports::Every,
            backlog(4),
        );
        assert!(listeners.offer(call_to("NJ7P", port::num(1))).is_ok());
        assert_eq!(own.try_take().map(|c| key_of(&c).1), Some(id("NJ7P")));
        assert!(
            any.try_take().is_none(),
            "the wildcard registered first does not shadow it"
        );
        // What nobody names goes to the wildcard.
        assert!(listeners.offer(call_to("W1AW", port::num(1))).is_ok());
        assert_eq!(any.try_take().map(|c| key_of(&c).1), Some(id("W1AW")));
    }

    #[test]
    fn a_listener_that_names_the_port_is_offered_the_call_before_one_on_every_port() {
        let listeners = Listeners::new();
        let (_every, every) = listeners.register(
            Kind::Ax25,
            Address::Station(id("NJ7P")),
            Ports::Every,
            backlog(4),
        );
        let (_only, only) = listeners.register(
            Kind::Ax25,
            Address::Station(id("NJ7P")),
            Ports::named([port::num(2)]),
            backlog(4),
        );
        assert!(listeners.offer(call_to("NJ7P", port::num(2))).is_ok());
        assert_eq!(only.try_take().map(|c| port_of(&c)), Some(port::num(2)));
        assert!(every.try_take().is_none());
        assert!(listeners.offer(call_to("NJ7P", port::num(1))).is_ok());
        assert_eq!(every.try_take().map(|c| port_of(&c)), Some(port::num(1)));
    }

    #[test]
    fn no_ports_named_is_every_port() {
        assert_eq!(Ports::named([]), Ports::Every);
        assert_eq!(
            Ports::named([port::num(2), port::num(1)])
                .iter()
                .collect::<Vec<_>>(),
            vec![port::num(1), port::num(2)]
        );
    }

    #[test]
    fn a_full_backlog_refuses_rather_than_queueing_without_bound() {
        let listeners = Listeners::new();
        let (_id, _calls) = listeners.register(
            Kind::Ax25,
            Address::Station(id("NJ7P")),
            Ports::Every,
            backlog(1),
        );
        assert!(listeners.offer(call_to("NJ7P", port::num(1))).is_ok());
        // The one slot is taken and nobody has accepted it yet.
        assert!(listeners.offer(call_to("NJ7P", port::num(1))).is_err());
    }

    #[test]
    fn a_removed_listener_stops_answering() {
        let listeners = Listeners::new();
        let (listener, _calls) = listeners.register(
            Kind::Ax25,
            Address::Station(id("NJ7P")),
            Ports::Every,
            backlog(4),
        );
        assert!(listeners.answers(id("NJ7P"), port::num(1)));
        assert!(listeners.remove(listener));
        assert!(!listeners.answers(id("NJ7P"), port::num(1)));
        assert_eq!(listeners.len(), 0);
        // Removing it twice is not an error the caller can act on.
        assert!(!listeners.remove(listener));
    }
}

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

use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::sync::{Arc, RwLock};

use protocol::station;

use crate::port;
use crate::session::Session;
use crate::switch::LinkKey;

/// Names one registered listener.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Id(pub(crate) u64);

impl std::fmt::Display for Id {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "listener {}", self.0)
    }
}

/// A call that arrived for a listener and is waiting to be taken.
pub(crate) struct Incoming {
    /// The link it arrived on, as the switch keys it: (remote, local).
    pub(crate) key: LinkKey,
    /// The port it arrived on.
    pub(crate) port: port::Id,
    /// What the caller dialled.  Not always the listener's own
    /// address: a wildcard listener answers whatever is called, and
    /// the session daemon resolves the service from this.
    pub(crate) dialled: station::Id,
    /// The session's end of the link, already connected.
    pub(crate) session: Session,
}

/// Where a listener's calls wait to be taken.
///
/// Shared by every `Accept` outstanding on the listener.  Taking is
/// cancel-safe: an `Accept` given up on while it waits leaves the next
/// call where it was, for the next `Accept`.  The queue is async on
/// the taking side because that is where the waiting happens; the
/// switch, on its threads, only ever offers without waiting.
#[derive(Clone)]
pub(crate) struct Calls(Arc<tokio::sync::Mutex<tokio::sync::mpsc::Receiver<Incoming>>>);

impl Calls {
    /// Wait for the next call.  `None` once the listener is gone.
    pub(crate) async fn take(&self) -> Option<Incoming> {
        self.0.lock().await.recv().await
    }

    /// How many calls are waiting.
    ///
    /// Zero while an `Accept` holds the queue, which is when it is
    /// empty: a waiting `Accept` takes a call as it arrives.
    pub(crate) fn waiting(&self) -> usize {
        self.0.try_lock().map_or(0, |calls| calls.len())
    }

    /// The next call, if one is waiting.
    #[cfg(test)]
    pub(crate) fn try_take(&self) -> Option<Incoming> {
        self.0.try_lock().ok()?.try_recv().ok()
    }
}

/// What a listener answers, and where its calls queue up.
struct Registered {
    /// The callsign it answers.  `None` answers whatever is dialled,
    /// which is how a station that serves everything says so once
    /// instead of enumerating.
    address: Option<station::Id>,
    /// The ports it answers on.  Empty answers on all of them.
    ports: Vec<port::Id>,
    /// Calls waiting to be taken.  Bounded: a backlog that grew
    /// without limit would accept callers the far end will never
    /// serve, and they would sit connected to nobody.
    waiting: tokio::sync::mpsc::Sender<Incoming>,
}

/// Every listener the session daemon has registered.
///
/// Read on every inbound connection request and written only when the
/// daemon registers or drops a listener, so the lock is read-heavy in
/// exactly the way [`crate::switch::Handle`]'s link table is.
#[derive(Clone, Default)]
pub(crate) struct Listeners {
    registered: Arc<RwLock<BTreeMap<Id, Registered>>>,
    next: Arc<std::sync::atomic::AtomicU64>,
}

impl Listeners {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Register a listener, returning its id and the queue its calls
    /// arrive on.
    ///
    /// `address` of `None` answers whatever is dialled; `ports` empty
    /// answers on every port.
    pub(crate) fn register(
        &self,
        address: Option<station::Id>,
        ports: Vec<port::Id>,
        backlog: NonZeroUsize,
    ) -> (Id, Calls) {
        let id = Id(self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        let (waiting, calls) = tokio::sync::mpsc::channel(backlog.get());
        let mut table = self.registered.write().unwrap_or_else(|e| e.into_inner());
        table.insert(
            id,
            Registered {
                address,
                ports,
                waiting,
            },
        );
        (id, Calls(Arc::new(tokio::sync::Mutex::new(calls))))
    }

    /// Drop a listener.  Calls already taken are unaffected; calls
    /// still waiting are refused when their queue is dropped.
    pub(crate) fn remove(&self, id: Id) -> bool {
        let mut table = self.registered.write().unwrap_or_else(|e| e.into_inner());
        table.remove(&id).is_some()
    }

    /// How many listeners are registered.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        let table = self.registered.read().unwrap_or_else(|e| e.into_inner());
        table.len()
    }

    /// Whether anyone would answer a call to `dialled` on `port`.
    ///
    /// Asked before a link is built, so that a call nobody serves is
    /// refused while refusing still costs nothing.
    pub(crate) fn answers(&self, dialled: &station::Id, port: port::Id) -> bool {
        let table = self.registered.read().unwrap_or_else(|e| e.into_inner());
        table.values().any(|l| l.matches(dialled, port))
    }

    /// Hand a connected call to whoever is listening for it.
    ///
    /// Returns the call back when nobody is listening or the listener
    /// that would take it has a full backlog, so the caller can refuse
    /// it rather than leave the peer connected to nothing.
    pub(crate) fn offer(&self, call: Incoming) -> Result<(), Incoming> {
        let table = self.registered.read().unwrap_or_else(|e| e.into_inner());
        let mut call = call;
        for listener in table.values() {
            if !listener.matches(&call.dialled, call.port) {
                continue;
            }
            match listener.waiting.try_send(call) {
                Ok(()) => return Ok(()),
                // A full backlog is this listener refusing; another
                // listener may still want it.
                Err(tokio::sync::mpsc::error::TrySendError::Full(returned))
                | Err(tokio::sync::mpsc::error::TrySendError::Closed(returned)) => {
                    call = returned;
                }
            }
        }
        Err(call)
    }
}

impl Registered {
    fn matches(&self, dialled: &station::Id, port: port::Id) -> bool {
        let address_matches = match self.address {
            Some(ref own) => own == dialled,
            None => true,
        };
        let port_matches = self.ports.is_empty() || self.ports.contains(&port);
        address_matches && port_matches
    }
}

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
        Incoming {
            key: (id("N7LEM"), id(dialled)),
            port,
            dialled: id(dialled),
            session,
        }
    }

    #[test]
    fn nobody_answers_a_call_to_a_callsign_no_one_registered() {
        let listeners = Listeners::new();
        listeners.register(Some(id("NJ7P")), vec![], backlog(4));
        assert!(!listeners.answers(&id("W1AW"), port::num(1)));
        assert!(listeners.offer(call_to("W1AW", port::num(1))).is_err());
    }

    #[test]
    fn a_listener_answers_the_callsign_it_registered() {
        let listeners = Listeners::new();
        let (_id, calls) = listeners.register(Some(id("NJ7P")), vec![], backlog(4));
        assert!(listeners.answers(&id("NJ7P"), port::num(1)));
        assert!(listeners.offer(call_to("NJ7P", port::num(1))).is_ok());
        assert_eq!(calls.try_take().map(|c| c.dialled), Some(id("NJ7P")));
    }

    #[test]
    fn a_wildcard_listener_answers_whatever_is_dialled() {
        let listeners = Listeners::new();
        let (_id, calls) = listeners.register(None, vec![], backlog(4));
        assert!(listeners.answers(&id("W1AW"), port::num(4)));
        assert!(listeners.offer(call_to("W1AW", port::num(4))).is_ok());
        assert_eq!(calls.try_take().map(|c| c.dialled), Some(id("W1AW")));
    }

    #[test]
    fn a_listener_bound_to_a_port_ignores_the_others() {
        let listeners = Listeners::new();
        listeners.register(Some(id("NJ7P")), vec![port::num(2)], backlog(4));
        assert!(listeners.answers(&id("NJ7P"), port::num(2)));
        assert!(!listeners.answers(&id("NJ7P"), port::num(1)));
    }

    #[test]
    fn a_full_backlog_refuses_rather_than_queueing_without_bound() {
        let listeners = Listeners::new();
        let (_id, _calls) = listeners.register(Some(id("NJ7P")), vec![], backlog(1));
        assert!(listeners.offer(call_to("NJ7P", port::num(1))).is_ok());
        // The one slot is taken and nobody has accepted it yet.
        assert!(listeners.offer(call_to("NJ7P", port::num(1))).is_err());
    }

    #[test]
    fn a_removed_listener_stops_answering() {
        let listeners = Listeners::new();
        let (listener, _calls) = listeners.register(Some(id("NJ7P")), vec![], backlog(4));
        assert!(listeners.answers(&id("NJ7P"), port::num(1)));
        assert!(listeners.remove(listener));
        assert!(!listeners.answers(&id("NJ7P"), port::num(1)));
        assert_eq!(listeners.len(), 0);
        // Removing it twice is not an error the caller can act on.
        assert!(!listeners.remove(listener));
    }
}

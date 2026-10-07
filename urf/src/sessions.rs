// SPDX-License-Identifier: ISC

//! Shared session registry types.
//!
//! [`Sessions`] owns the table; transports and terminal servers
//! register sessions through it, and consumers read via
//! [`SessionsView`] clones (commands, display pages).

use std::sync::Arc;

use crate::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard};
use crate::transport::{Address, CircuitId, Protocol};
use crate::types::keys::SessionKey;
use crate::types::{port, station::Id};
use bytes::Bytes;

/// Events delivered from the transport layer to an application session.
#[derive(Debug, Clone)]
pub enum SessionEvent {
    /// The L4 session has connected.
    Connected,
    /// Data received from the remote end.
    Data(Bytes),
    Reset(crate::circuit::Reset),
    Lost(crate::circuit::Loss),
    /// The session has been disconnected.
    Disconnected(crate::circuit::Close),
    Terminal(crate::circuit::Terminal),
}

impl From<crate::circuit::Received> for SessionEvent {
    fn from(received: crate::circuit::Received) -> Self {
        use crate::circuit::Received;
        match received {
            Received::Data(data) => Self::Data(data),
            Received::Reset(reset) => Self::Reset(reset),
            Received::Lost(loss) => Self::Lost(loss),
            Received::Closed(close) => Self::Disconnected(close),
            Received::Terminal(terminal) => Self::Terminal(terminal),
        }
    }
}

/// How a session reached the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// Local terminal (telnet, SSH, WebSocket).
    Terminal,
    Engine(Protocol),
}

#[derive(Debug, Clone, PartialEq, Eq, strum::Display)]
pub enum Doing {
    #[strum(serialize = "node")]
    Node,
    #[strum(serialize = "BBS")]
    Bbs,
    #[strum(serialize = "chat")]
    Chat,
    #[strum(serialize = "convers")]
    Convers,
    #[strum(serialize = "ABTP")]
    Abtp,
    #[strum(serialize = "DIDADIT")]
    Didadit,
    #[strum(serialize = "FBB")]
    Relay,
    #[strum(to_string = "{0}")]
    Spawn(crate::types::config::services::Name),
    #[strum(serialize = "call")]
    Calling,
}

/// A way to say something to a session that is not listening for it.
///
/// The write goes to the terminal, not through the session's own
/// loop, so it lands while the session sits in a read waiting for the
/// operator's next line.  That is what the TTY's split is for: the
/// write half is cloneable while the read half is uniquely owned
/// ([tty](/docs/sessiond/design/tty.md)).
///
/// Declared here, where the session registry is, and implemented by
/// the TTY, so the registry can hold one without knowing what a
/// terminal is.
#[async_trait::async_trait]
pub trait Tell: Send + Sync {
    /// Say `text` to the session.  False when it has gone.
    async fn tell(&self, text: &str) -> bool;
}

impl std::fmt::Debug for dyn Tell {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Tell")
    }
}

/// Session record for the display/lifecycle registry.
///
/// Every active session has one entry, keyed by [`SessionKey`].
/// Transport internals (windows, circuits, timers) live in the
/// protocol engine; this record holds only what the session
/// server itself knows.
#[derive(Debug, Clone)]
pub struct SessionRecord {
    /// How to say something to this session while it waits in a read.
    /// Absent for one with no terminal of its own.
    pub tell: Option<Arc<dyn Tell>>,
    /// Calling user's callsign.
    pub user: Id,
    /// Our callsign on this session.
    pub my_id: Id,
    /// How the session reached us.
    pub origin: Origin,
    /// Remote address (engine-side sessions).
    pub remote: Option<Address>,
    /// When the session was established.
    pub connect_time: std::time::Instant,
    pub placed: Option<Placed>,
    pub circuit: Option<CircuitId>,
    pub port: Option<port::Name>,
    pub doing: Option<Doing>,
}

impl SessionRecord {
    /// Create a record for a session of the given origin.
    pub fn new(user: Id, my_id: Id, origin: Origin, connect_time: std::time::Instant) -> Self {
        Self {
            tell: None,
            user,
            my_id,
            origin,
            remote: None,
            connect_time,
            placed: None,
            circuit: None,
            port: None,
            doing: None,
        }
    }

    /// Create a record for an incoming engine link session.
    #[cfg(any(test, feature = "test-util"))]
    pub fn link(user: Id, my_id: Id, connect_time: std::time::Instant) -> Self {
        Self::new(user, my_id, Origin::Engine(Protocol::Ax25), connect_time)
    }

    /// Create a record for an incoming network circuit session.
    #[cfg(any(test, feature = "test-util"))]
    pub fn circuit(user: Id, my_id: Id, remote: Address, protocol: Protocol) -> Self {
        Self {
            remote: Some(remote),
            ..Self::new(user, my_id, Origin::Engine(protocol), std::time::Instant::now())
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placed {
    pub protocol: Protocol,
    pub called: Address,
    pub port: Option<port::Name>,
    pub circuit: CircuitId,
}

/// Session display entry with key and record.
#[derive(Debug, Clone)]
pub struct SessionDisplayEntry {
    /// The session key.
    pub key: SessionKey,
    /// The session record.
    pub record: SessionRecord,
}

type Table = slotmap::SlotMap<SessionKey, SessionRecord>;

/// Shared mutable session table, wrapped in `Arc<RwLock<…>>`.
///
/// Created once at startup.  Transport backends and terminal servers
/// register sessions; consumers read via [`SessionsView`] clones.
#[derive(Clone, Default)]
pub struct Sessions(Arc<RwLock<Table>>);

impl Sessions {
    /// Create a new shared session table.
    pub fn new() -> Self {
        Self::default()
    }

    /// Read-only view for consumers that only need query access.
    pub fn view(&self) -> SessionsView {
        SessionsView(Arc::clone(&self.0))
    }

    fn write(&self) -> RwLockWriteGuard<'_, Table> {
        self.0.write().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn insert(&self, record: SessionRecord) -> SessionKey {
        self.write().insert(record)
    }

    pub fn remove(&self, key: SessionKey) -> Option<SessionRecord> {
        self.write().remove(key)
    }

    pub fn placed(&self, key: SessionKey, placed: Placed) -> bool {
        self.write().get_mut(key).map(|record| record.placed = Some(placed)).is_some()
    }

    pub fn call_ended(&self, key: SessionKey, circuit: CircuitId) {
        if let Some(record) = self.write().get_mut(key)
            && record.placed.as_ref().is_some_and(|placed| placed.circuit == circuit)
        {
            record.placed = None;
        }
    }

    pub fn doing(&self, key: SessionKey, doing: Doing) {
        if let Some(record) = self.write().get_mut(key) {
            record.doing = Some(doing);
        }
    }

    pub fn tell_through(&self, key: SessionKey, tell: Arc<dyn Tell>) {
        if let Some(record) = self.write().get_mut(key) {
            record.tell = Some(tell);
        }
    }
}

impl std::fmt::Debug for Sessions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sessions").finish_non_exhaustive()
    }
}

/// Read-only view of the shared session table.
///
/// Wraps the same `Arc<RwLock<…>>` and exposes only query methods;
/// consumers hold a clone and read via [`snapshot()`](Self::snapshot),
/// [`len()`](Self::len), etc.
#[derive(Clone)]
pub struct SessionsView(Arc<RwLock<Table>>);

impl SessionsView {
    fn read(&self) -> RwLockReadGuard<'_, Table> {
        self.0.read().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Build a display snapshot of all sessions.
    pub fn snapshot(&self) -> Vec<SessionDisplayEntry> {
        self.read()
            .iter()
            .map(|(key, record)| SessionDisplayEntry { key, record: record.clone() })
            .collect()
    }

    /// Number of registered sessions.
    pub fn len(&self) -> usize {
        self.read().len()
    }

    /// Whether no sessions are registered.
    pub fn is_empty(&self) -> bool {
        self.read().is_empty()
    }

    pub fn record(&self, key: SessionKey) -> Option<SessionRecord> {
        self.read().get(key).cloned()
    }

    pub fn origin(&self, key: SessionKey) -> Option<Origin> {
        self.read().get(key).map(|record| record.origin)
    }

    /// Say `text` to the session at `key`, whatever it is doing.
    ///
    /// `None` when there is no such session or it has no terminal of
    /// its own; `Some(false)` when it had one and has gone.  The lock
    /// is released before the write, which is what lets the write
    /// wait on a terminal without holding the registry.
    pub async fn tell(&self, key: SessionKey, text: &str) -> Option<bool> {
        let telling = self.read().get(key).and_then(|r| r.tell.clone())?;
        Some(telling.tell(text).await)
    }

    /// The sessions that can be told something, in the order `USERS`
    /// numbers them.
    pub fn tellable(&self) -> Vec<(SessionKey, Id)> {
        self.read()
            .iter()
            .filter(|(_, record)| record.tell.is_some())
            .map(|(key, record)| (key, record.user.clone()))
            .collect()
    }
}

impl std::fmt::Debug for SessionsView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionsView").finish_non_exhaustive()
    }
}

/// Bridge a circuit's inbound data into a
/// [`SessionEvent`] channel.
///
/// Emits `Connected` once, then `Data` per chunk and `Reset` when the
/// link beneath starts over, then `Disconnected` when the
/// conversation ends.  A transitional shim for the consumer still
/// structured around event polling, RHP (usrv-6so.28); it goes with
/// it.
pub fn spawn_event_shim(
    mut reader: Box<dyn crate::circuit::Reader>,
) -> tokio::sync::mpsc::Receiver<SessionEvent> {
    let (event_tx, event_rx) = tokio::sync::mpsc::channel(64);
    tokio::spawn(async move {
        let _ = event_tx.send(SessionEvent::Connected).await;
        while let Ok(received) = reader.recv().await {
            let closed = matches!(received, crate::circuit::Received::Closed(_));
            if event_tx.send(SessionEvent::from(received)).await.is_err() || closed {
                break;
            }
        }
    });
    event_rx
}

#[cfg(all(test, urf_loom))]
mod loom_models;

#[cfg(test)]
mod tests {
    use super::*;

    fn id(s: &str) -> Id {
        Id::parse(s).unwrap()
    }

    fn link() -> SessionRecord {
        SessionRecord::link(id("VK2DOT"), id("W1AW"), std::time::Instant::now())
    }

    #[test]
    fn session_record_link_defaults() {
        let record = link();
        assert_eq!(record.user.to_string(), "VK2DOT");
        assert_eq!(record.my_id.to_string(), "W1AW");
        assert_eq!(record.origin, Origin::Engine(Protocol::Ax25));
        assert!(record.remote.is_none());
    }

    #[test]
    fn session_record_link_with_connect_time() {
        let now = std::time::Instant::now();
        let record = SessionRecord::link(id("VK2DOT"), id("W1AW"), now);
        assert_eq!(record.connect_time, now);
    }

    #[test]
    fn a_registered_session_is_seen_by_the_view_until_it_is_removed() {
        let sessions = Sessions::new();
        let view = sessions.view();
        assert!(view.is_empty());
        assert_eq!(view.len(), 0);

        let key = sessions.insert(link());
        assert!(!view.is_empty());
        assert_eq!(view.len(), 1);
        assert_eq!(view.record(key).unwrap().user.to_string(), "VK2DOT");
        assert_eq!(view.origin(key), Some(Origin::Engine(Protocol::Ax25)));
        assert_eq!(view.snapshot().len(), 1);
        assert_eq!(view.snapshot()[0].key, key);

        assert_eq!(sessions.remove(key).unwrap().user.to_string(), "VK2DOT");
        assert!(view.is_empty());
        assert!(view.record(key).is_none());
        assert!(sessions.remove(key).is_none());
    }

    #[test]
    fn a_placed_call_is_recorded_on_the_caller_and_cleared_when_that_call_ends() {
        let sessions = Sessions::new();
        let view = sessions.view();
        let key = sessions.insert(link());
        let call = |circuit: u64| Placed {
            protocol: Protocol::Netrom,
            called: Address::Station(id("N7LEM")),
            port: None,
            circuit: CircuitId(circuit),
        };

        assert!(sessions.placed(key, call(7)));
        assert_eq!(view.record(key).unwrap().placed, Some(call(7)));

        sessions.call_ended(key, CircuitId(8));
        assert_eq!(view.record(key).unwrap().placed, Some(call(7)), "another call ending");
        sessions.call_ended(key, CircuitId(7));
        assert_eq!(view.record(key).unwrap().placed, None);

        sessions.remove(key);
        assert!(!sessions.placed(key, call(9)), "no session to record it on");
    }

    #[test]
    fn what_a_session_is_doing_is_recorded() {
        let sessions = Sessions::new();
        let key = sessions.insert(link());
        assert_eq!(sessions.view().record(key).unwrap().doing, None);
        sessions.doing(key, Doing::Bbs);
        assert_eq!(sessions.view().record(key).unwrap().doing, Some(Doing::Bbs));
    }

    #[test]
    fn sessions_debug() {
        let sessions = Sessions::new();
        assert_eq!(format!("{sessions:?}"), "Sessions { .. }");
    }

    #[test]
    fn sessions_view_debug() {
        let sessions = Sessions::new();
        let view = sessions.view();
        assert_eq!(format!("{view:?}"), "SessionsView { .. }");
    }
    #[test]
    fn what_a_session_is_doing_is_shown_by_its_name() {
        assert_eq!(Doing::Relay.to_string(), "FBB");
        assert_eq!(
            Doing::Spawn(crate::types::config::services::Name::given("weather")).to_string(),
            "weather"
        );
        assert_eq!(Doing::Calling.to_string(), "call");
    }
}

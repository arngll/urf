// SPDX-License-Identifier: MIT

//! Shared session registry types.
//!
//! [`Sessions`] owns the table; transports and terminal servers
//! register sessions through it, and consumers read via
//! [`SessionsView`] clones (commands, display pages).

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use crate::core::transport::{Address, Protocol};
use crate::types::keys::SessionKey;
use crate::types::station;
use crate::types::station::Id;
use bytes::Bytes;
use tokio::sync::mpsc;

/// Shared session statistics counters.
///
/// Live counters updated atomically by the owning session task and read
/// by display consumers.  Uses `Arc<AtomicU32>` for lock-free access —
/// the session task increments, display pages read.
#[derive(Debug, Clone, Default)]
pub struct SessionStats {
    segs_sent: Arc<AtomicU32>,
    segs_rcvd: Arc<AtomicU32>,
    /// Current TX queue depth (segments waiting to enter the window).
    tx_pending: Arc<AtomicU32>,
}

impl SessionStats {
    /// Create a new zeroed stats block.
    pub fn new() -> Self {
        Self::default()
    }

    /// Increment segments sent.
    pub fn inc_sent(&self) {
        self.segs_sent.fetch_add(1, Ordering::Relaxed);
    }

    /// Increment segments received.
    pub fn inc_rcvd(&self) {
        self.segs_rcvd.fetch_add(1, Ordering::Relaxed);
    }

    /// Read segments sent.
    pub fn sent(&self) -> u32 {
        self.segs_sent.load(Ordering::Relaxed)
    }

    /// Read segments received.
    pub fn rcvd(&self) -> u32 {
        self.segs_rcvd.load(Ordering::Relaxed)
    }

    /// Update the current TX queue depth.
    pub fn set_tx_pending(&self, depth: u32) {
        self.tx_pending.store(depth, Ordering::Relaxed);
    }

    /// Read the current TX queue depth.
    pub fn tx_pending(&self) -> u32 {
        self.tx_pending.load(Ordering::Relaxed)
    }
}

/// A task channel has closed — the receiving task has shut down.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelClosed;

impl std::fmt::Display for ChannelClosed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "channel closed")
    }
}

impl std::error::Error for ChannelClosed {}

/// Events delivered from the transport layer to an application session.
#[derive(Debug, Clone)]
pub enum SessionEvent {
    /// The L4 session has connected.
    Connected,
    /// The connection attempt failed.
    ConnectFailed {
        reason: String,
    },
    /// Data received from the remote end.
    Data(Bytes),
    Reset(crate::protocol::transport::Reset),
    /// The session has been disconnected.
    Disconnected(crate::protocol::transport::Close),
}

/// An incoming L2/L4 connection event for AGW clients.
///
/// When a remote station connects to a callsign registered by an AGW client,
/// this struct holds the connection details so the AGW server can route
/// the session data to the client.
pub struct IncomingConnect {
    pub port: String,
    pub local: station::Id,
    pub remote: station::Id,
    pub session_key: SessionKey,
    pub event_rx: mpsc::Receiver<SessionEvent>,
}

/// Session lifecycle state, for display.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// No session active.
    Disconnected,
    /// Connect request sent, awaiting confirmation.
    ConnectSent,
    /// Session is active, data transfer possible.
    Connected,
    /// Disconnect request sent, awaiting confirmation.
    DisconnectSent,
}

impl State {
    pub fn is_connected(&self) -> bool {
        *self == State::Connected
    }
}

/// How a session reached the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// Local terminal (telnet, SSH, WebSocket).
    Terminal,
    Engine(Protocol),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Doing {
    Node,
    Bbs,
    Chat,
    Convers,
    Abtp,
    Relay,
    Spawn(String),
    Calling,
}

impl std::fmt::Display for Doing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Node => f.write_str("node"),
            Self::Bbs => f.write_str("BBS"),
            Self::Chat => f.write_str("chat"),
            Self::Convers => f.write_str("convers"),
            Self::Abtp => f.write_str("ABTP"),
            Self::Relay => f.write_str("FBB"),
            Self::Spawn(name) => f.write_str(name),
            Self::Calling => f.write_str("call"),
        }
    }
}

/// A way to say something to a session that is not listening for it.
///
/// The write goes to the terminal, not through the session's own
/// loop, so it lands while the session sits in a read waiting for the
/// operator's next line.  That is what the TTY's split is for: the
/// write half is cloneable while the read half is uniquely owned
/// ([tty](/docs/design/tty.md)).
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
    pub tell: Option<std::sync::Arc<dyn Tell>>,
    /// Calling user's callsign.
    pub user: Id,
    /// Our callsign on this session.
    pub my_id: Id,
    /// How the session reached us.
    pub origin: Origin,
    /// Session state.
    pub state: State,
    /// Remote address (engine-side sessions).
    pub remote: Option<Address>,
    /// When the session was established.
    pub connect_time: Option<std::time::Instant>,
    pub placed: Option<Placed>,
    /// Live segment counters (shared with the owning task).
    pub stats: SessionStats,
    pub circuit: Option<crate::core::transport::CircuitId>,
    pub port: Option<String>,
    pub doing: Option<Doing>,
}

impl SessionRecord {
    /// Create a record for a session of the given origin.
    pub fn new(user: Id, my_id: Id, origin: Origin) -> Self {
        Self {
            tell: None,
            user,
            my_id,
            origin,
            state: State::Connected,
            remote: None,
            connect_time: Some(std::time::Instant::now()),
            placed: None,
            stats: SessionStats::default(),
            circuit: None,
            port: None,
            doing: None,
        }
    }

    /// Create a record for an incoming engine link session.
    pub fn link(user: Id, my_id: Id, connect_time: Option<std::time::Instant>) -> Self {
        Self { connect_time, ..Self::new(user, my_id, Origin::Engine(Protocol::Ax25)) }
    }

    /// Create a record for an incoming network circuit session.
    pub fn circuit(
        user: Id,
        my_id: Id,
        remote: Address,
        protocol: Protocol,
        stats: SessionStats,
    ) -> Self {
        Self { remote: Some(remote), stats, ..Self::new(user, my_id, Origin::Engine(protocol)) }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placed {
    pub protocol: Protocol,
    pub called: Address,
    pub port: Option<String>,
    pub circuit: crate::core::transport::CircuitId,
}

/// Session display entry with key and record.
#[derive(Debug, Clone)]
pub struct SessionDisplayEntry {
    /// The session key.
    pub key: SessionKey,
    /// The session record.
    pub record: SessionRecord,
}

/// Aggregate session counts.
#[derive(Debug, Clone, Copy)]
pub struct SessionCounts {
    /// Number of registered sessions.
    pub sessions: usize,
    /// Number of sessions with active event streams.
    pub streams: usize,
}

/// Shared session registry table.
///
/// Contains all registered sessions (L4 circuits, L2 links, terminals).
/// The circuit manager task is the sole writer; other consumers read via
/// [`SessionsView`].
pub struct SessionTable {
    sessions: slotmap::SlotMap<SessionKey, SessionRecord>,
    stream_count: usize,
}

impl Default for SessionTable {
    fn default() -> Self {
        Self { sessions: slotmap::SlotMap::with_key(), stream_count: 0 }
    }
}

impl SessionTable {
    /// Create an empty session table.
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert a session record, returning its key.
    pub fn insert(&mut self, record: SessionRecord) -> SessionKey {
        self.sessions.insert(record)
    }

    /// Remove a session record by key.
    pub fn remove(&mut self, key: SessionKey) -> Option<SessionRecord> {
        self.sessions.remove(key)
    }

    pub fn get_mut(&mut self, key: SessionKey) -> Option<&mut SessionRecord> {
        self.sessions.get_mut(key)
    }

    /// Get a reference to a session record by key.
    pub fn get(&self, key: SessionKey) -> Option<&SessionRecord> {
        self.sessions.get(key)
    }

    /// Number of registered sessions.
    pub fn len(&self) -> usize {
        self.sessions.len()
    }

    /// Whether no sessions are registered.
    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
    }

    /// Build a display snapshot of all sessions.
    pub fn snapshot(&self) -> Vec<SessionDisplayEntry> {
        self.sessions
            .iter()
            .map(|(key, record)| SessionDisplayEntry { key, record: record.clone() })
            .collect()
    }

    /// Update the active event stream count.
    pub fn set_stream_count(&mut self, count: usize) {
        self.stream_count = count;
    }

    /// Number of active event streams.
    pub fn stream_count(&self) -> usize {
        self.stream_count
    }

    /// Remove all sessions and reset stream count.
    pub fn clear(&mut self) {
        self.sessions.clear();
        self.stream_count = 0;
    }
}

/// Shared mutable session table, wrapped in `Arc<RwLock<…>>`.
///
/// Created once at startup.  Transport backends and terminal servers
/// register sessions; consumers read via [`SessionsView`] clones.
#[derive(Clone)]
pub struct Sessions(std::sync::Arc<std::sync::RwLock<SessionTable>>);

impl Sessions {
    /// Create a new shared session table.
    pub fn new() -> Self {
        Self(std::sync::Arc::new(std::sync::RwLock::new(SessionTable::new())))
    }

    /// Read-only view for consumers that only need query access.
    pub fn view(&self) -> SessionsView {
        SessionsView(std::sync::Arc::clone(&self.0))
    }

    /// Borrow the inner lock for direct R/W access (session writers).
    pub fn inner(&self) -> &std::sync::RwLock<SessionTable> {
        &self.0
    }
}

impl Default for Sessions {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for Sessions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sessions").finish_non_exhaustive()
    }
}

/// Read-only view of the shared session table.
///
/// Wraps `Arc<RwLock<SessionTable>>` and exposes only query methods;
/// consumers hold a clone and read via [`snapshot()`](Self::snapshot),
/// [`len()`](Self::len), etc.
#[derive(Clone)]
pub struct SessionsView(std::sync::Arc<std::sync::RwLock<SessionTable>>);

impl SessionsView {
    /// Build a display snapshot of all sessions.
    pub fn snapshot(&self) -> Vec<SessionDisplayEntry> {
        self.0.read().unwrap().snapshot()
    }

    /// Number of registered sessions.
    pub fn len(&self) -> usize {
        self.0.read().unwrap().len()
    }

    /// Whether no sessions are registered.
    pub fn is_empty(&self) -> bool {
        self.0.read().unwrap().is_empty()
    }

    /// Number of active event streams.
    pub fn stream_count(&self) -> usize {
        self.0.read().unwrap().stream_count()
    }

    pub fn origin(&self, key: SessionKey) -> Option<Origin> {
        self.0.read().unwrap().get(key).map(|record| record.origin)
    }

    /// Say `text` to the session at `key`, whatever it is doing.
    ///
    /// `None` when there is no such session or it has no terminal of
    /// its own; `Some(false)` when it had one and has gone.  The lock
    /// is released before the write, which is what lets the write
    /// wait on a terminal without holding the registry.
    pub async fn tell(&self, key: SessionKey, text: &str) -> Option<bool> {
        let telling = self.0.read().unwrap().get(key).and_then(|r| r.tell.clone())?;
        Some(telling.tell(text).await)
    }

    /// The sessions that can be told something, in the order `USERS`
    /// numbers them.
    pub fn tellable(&self) -> Vec<(SessionKey, Id)> {
        self.0
            .read()
            .unwrap()
            .snapshot()
            .into_iter()
            .filter(|entry| entry.record.tell.is_some())
            .map(|entry| (entry.key, entry.record.user))
            .collect()
    }

    /// Aggregate session counts.
    pub fn counts(&self) -> SessionCounts {
        let guard = self.0.read().unwrap();
        SessionCounts { sessions: guard.len(), streams: guard.stream_count() }
    }
}

impl std::fmt::Debug for SessionsView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionsView").finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_stats_shared_atomics() {
        let stats = SessionStats::new();
        let clone = stats.clone();

        stats.inc_sent();
        stats.inc_sent();
        stats.inc_rcvd();

        // Clone sees the same atomic values.
        assert_eq!(clone.sent(), 2);
        assert_eq!(clone.rcvd(), 1);
    }

    #[test]
    fn session_stats_default_is_zero() {
        let stats = SessionStats::default();
        assert_eq!(stats.sent(), 0);
        assert_eq!(stats.rcvd(), 0);
        assert_eq!(stats.tx_pending(), 0);
    }

    #[test]
    fn session_stats_tx_pending_shared() {
        let stats = SessionStats::new();
        let clone = stats.clone();

        stats.set_tx_pending(5);
        assert_eq!(clone.tx_pending(), 5);

        stats.set_tx_pending(0);
        assert_eq!(clone.tx_pending(), 0);
    }

    #[test]
    fn session_record_circuit_exposes_stats() {
        let stats = SessionStats::new();
        let record = SessionRecord::circuit(
            Id::parse("N7LEM").unwrap(),
            Id::parse("N7LEM-2").unwrap(),
            Address::Station(Id::parse("W1AW").unwrap()),
            Protocol::Netrom,
            stats.clone(),
        );

        // Writer increments via the original stats handle.
        stats.inc_sent();
        stats.inc_rcvd();
        stats.inc_rcvd();

        // Reader sees the same values via the record's stats.
        assert_eq!(record.stats.sent(), 1);
        assert_eq!(record.stats.rcvd(), 2);
    }

    // ── SessionRecord::link ─────────────────────────────────────

    #[test]
    fn session_record_link_defaults() {
        let record =
            SessionRecord::link(Id::parse("VK2DOT").unwrap(), Id::parse("W1AW").unwrap(), None);
        assert_eq!(record.user.to_string(), "VK2DOT");
        assert_eq!(record.my_id.to_string(), "W1AW");
        assert_eq!(record.origin, Origin::Engine(Protocol::Ax25));
        assert_eq!(record.state, State::Connected);
        assert!(record.remote.is_none());
        assert!(record.connect_time.is_none());
    }

    #[test]
    fn session_record_link_with_connect_time() {
        let now = std::time::Instant::now();
        let record = SessionRecord::link(
            Id::parse("VK2DOT").unwrap(),
            Id::parse("W1AW").unwrap(),
            Some(now),
        );
        assert_eq!(record.connect_time, Some(now));
    }

    // ── SessionTable ────────────────────────────────────────────

    #[test]
    fn session_table_insert_and_get() {
        let mut table = SessionTable::new();
        assert!(table.is_empty());
        assert_eq!(table.len(), 0);

        let record =
            SessionRecord::link(Id::parse("VK2DOT").unwrap(), Id::parse("W1AW").unwrap(), None);
        let key = table.insert(record);

        assert!(!table.is_empty());
        assert_eq!(table.len(), 1);
        assert!(table.get(key).is_some());
        assert_eq!(table.get(key).unwrap().user.to_string(), "VK2DOT");
    }

    #[test]
    fn session_table_remove() {
        let mut table = SessionTable::new();
        let record =
            SessionRecord::link(Id::parse("VK2DOT").unwrap(), Id::parse("W1AW").unwrap(), None);
        let key = table.insert(record);

        let removed = table.remove(key);
        assert!(removed.is_some());
        assert_eq!(removed.unwrap().user.to_string(), "VK2DOT");
        assert!(table.is_empty());
        assert!(table.get(key).is_none());
    }

    #[test]
    fn session_table_snapshot() {
        let mut table = SessionTable::new();
        let r1 =
            SessionRecord::link(Id::parse("VK2DOT").unwrap(), Id::parse("W1AW").unwrap(), None);
        let r2 = SessionRecord::link(Id::parse("N7LEM").unwrap(), Id::parse("W1AW").unwrap(), None);
        table.insert(r1);
        table.insert(r2);

        let snap = table.snapshot();
        assert_eq!(snap.len(), 2);
    }

    #[test]
    fn session_table_stream_count() {
        let mut table = SessionTable::new();
        assert_eq!(table.stream_count(), 0);
        table.set_stream_count(5);
        assert_eq!(table.stream_count(), 5);
    }

    #[test]
    fn session_table_clear() {
        let mut table = SessionTable::new();
        let record =
            SessionRecord::link(Id::parse("VK2DOT").unwrap(), Id::parse("W1AW").unwrap(), None);
        table.insert(record);
        table.set_stream_count(3);
        assert!(!table.is_empty());

        table.clear();
        assert!(table.is_empty());
        assert_eq!(table.stream_count(), 0);
    }

    // ── Sessions / SessionsView ─────────────────────────────────

    #[test]
    fn sessions_view_reads_table() {
        let sessions = Sessions::new();
        let view = sessions.view();

        // Initially empty.
        assert!(view.is_empty());
        assert_eq!(view.len(), 0);
        assert_eq!(view.stream_count(), 0);

        // Insert via inner.
        {
            let mut table = sessions.inner().write().unwrap();
            let record =
                SessionRecord::link(Id::parse("VK2DOT").unwrap(), Id::parse("W1AW").unwrap(), None);
            table.insert(record);
            table.set_stream_count(1);
        }

        // View sees the changes.
        assert!(!view.is_empty());
        assert_eq!(view.len(), 1);
        assert_eq!(view.stream_count(), 1);
    }

    #[test]
    fn sessions_view_counts() {
        let sessions = Sessions::new();
        let view = sessions.view();
        {
            let mut table = sessions.inner().write().unwrap();
            let r =
                SessionRecord::link(Id::parse("VK2DOT").unwrap(), Id::parse("W1AW").unwrap(), None);
            table.insert(r);
            table.set_stream_count(2);
        }
        let counts = view.counts();
        assert_eq!(counts.sessions, 1);
        assert_eq!(counts.streams, 2);
    }

    #[test]
    fn sessions_view_snapshot() {
        let sessions = Sessions::new();
        let view = sessions.view();
        {
            let mut table = sessions.inner().write().unwrap();
            let r =
                SessionRecord::link(Id::parse("VK2DOT").unwrap(), Id::parse("W1AW").unwrap(), None);
            table.insert(r);
        }
        let snap = view.snapshot();
        assert_eq!(snap.len(), 1);
        assert_eq!(snap[0].record.user.to_string(), "VK2DOT");
    }

    // ── Debug impls ─────────────────────────────────────────────

    #[test]
    fn sessions_debug() {
        let sessions = Sessions::new();
        let s = format!("{:?}", sessions);
        assert!(s.contains("Sessions"));
    }

    #[test]
    fn sessions_view_debug() {
        let sessions = Sessions::new();
        let view = sessions.view();
        let s = format!("{:?}", view);
        assert!(s.contains("SessionsView"));
    }
}

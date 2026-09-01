// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! RHP session manager — tracks active sessions per WebSocket connection.

use std::collections::HashMap;

use tokio::sync::mpsc;

use crate::core::sessions::SessionEvent;
use crate::protocol::transport::Adapter;
use crate::types::station;
use std::sync::Arc;

/// State of an individual RHP session.
pub struct RhpSession {
    pub handle: u32,
    pub adapter: Arc<dyn Adapter>,
    pub event_rx: mpsc::Receiver<SessionEvent>,
    pub local: station::Id,
    pub remote: station::Id,
    pub connected: bool,
    pub seqno: u32,
}

/// Manages RHP sessions for a single WebSocket client.
pub struct RhpConnection {
    sessions: HashMap<u32, RhpSession>,
    next_handle: u32,
}

impl RhpConnection {
    pub fn new() -> Self {
        Self { sessions: HashMap::new(), next_handle: 1 }
    }

    /// Allocate a new session handle and register the session.
    pub fn open_session(
        &mut self,
        adapter: Arc<dyn Adapter>,
        event_rx: mpsc::Receiver<SessionEvent>,
        local: station::Id,
        remote: station::Id,
    ) -> u32 {
        let handle = self.next_handle;
        self.next_handle += 1;

        self.sessions.insert(
            handle,
            RhpSession { handle, adapter, event_rx, local, remote, connected: false, seqno: 0 },
        );
        handle
    }

    /// Look up a session by handle.
    pub fn get_session(&self, handle: u32) -> Option<&RhpSession> {
        self.sessions.get(&handle)
    }

    /// Look up a session by handle (mutable).
    pub fn get_session_mut(&mut self, handle: u32) -> Option<&mut RhpSession> {
        self.sessions.get_mut(&handle)
    }

    /// Remove a session by handle.
    pub fn remove_session(&mut self, handle: u32) -> Option<RhpSession> {
        self.sessions.remove(&handle)
    }

    /// Iterate all sessions mutably (for polling events).
    pub fn all_sessions_mut(&mut self) -> impl Iterator<Item = &mut RhpSession> {
        self.sessions.values_mut()
    }

    /// All active handles.
    pub fn handles(&self) -> Vec<u32> {
        self.sessions.keys().copied().collect()
    }

    /// Number of active sessions.
    pub fn len(&self) -> usize {
        self.sessions.len()
    }

    /// Whether there are no active sessions.
    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
    }

    /// Get all session keys (for disconnect-all on WS close).
    /// Disconnect every active session's adapter.
    pub fn disconnect_all(&self) {
        for s in self.sessions.values() {
            s.adapter.disconnect();
        }
    }
}

impl Default for RhpConnection {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_event_rx() -> (mpsc::Sender<SessionEvent>, mpsc::Receiver<SessionEvent>) {
        mpsc::channel(8)
    }

    fn dummy_adapter() -> Arc<dyn Adapter> {
        let (near, _far) = crate::protocol::transport::pair(1);
        Arc::new(near)
    }

    fn id(s: &str) -> station::Id {
        station::Id::parse(s).unwrap()
    }

    #[test]
    fn open_session_allocates_handles() {
        let mut conn = RhpConnection::new();
        let (_, rx1) = make_event_rx();
        let (_, rx2) = make_event_rx();

        let h1 = conn.open_session(dummy_adapter(), rx1, id("N7LEM"), id("W1AW"));
        let h2 = conn.open_session(dummy_adapter(), rx2, id("N7LEM"), id("VK2DOT"));

        assert_eq!(h1, 1);
        assert_eq!(h2, 2);
        assert_eq!(conn.len(), 2);
    }

    #[test]
    fn get_session() {
        let mut conn = RhpConnection::new();
        let (_, rx) = make_event_rx();
        let h = conn.open_session(dummy_adapter(), rx, id("N7LEM"), id("W1AW"));

        let session = conn.get_session(h).unwrap();
        assert!(session.remote.to_string() == "W1AW");
        assert!(!session.connected);
    }

    #[test]
    fn remove_session() {
        let mut conn = RhpConnection::new();
        let (_, rx) = make_event_rx();
        let h = conn.open_session(dummy_adapter(), rx, id("N7LEM"), id("W1AW"));

        assert!(conn.remove_session(h).is_some());
        assert!(conn.get_session(h).is_none());
        assert!(conn.is_empty());
    }

    #[test]
    fn unknown_handle_returns_none() {
        let conn = RhpConnection::new();
        assert!(conn.get_session(999).is_none());
    }

    #[test]
    fn all_session_keys() {
        let mut conn = RhpConnection::new();
        let (_, rx1) = make_event_rx();
        let (_, rx2) = make_event_rx();

        conn.open_session(dummy_adapter(), rx1, id("A"), id("B"));
        conn.open_session(dummy_adapter(), rx2, id("C"), id("D"));

        assert_eq!(conn.handles().len(), 2);
    }

    #[test]
    fn handles_list() {
        let mut conn = RhpConnection::new();
        let (_, rx) = make_event_rx();
        conn.open_session(dummy_adapter(), rx, id("A"), id("B"));

        let handles = conn.handles();
        assert_eq!(handles, vec![1]);
    }

    #[test]
    fn seqno_starts_zero() {
        let mut conn = RhpConnection::new();
        let (_, rx) = make_event_rx();
        let h = conn.open_session(dummy_adapter(), rx, id("A"), id("B"));
        assert_eq!(conn.get_session(h).unwrap().seqno, 0);
    }

    #[test]
    fn mark_connected() {
        let mut conn = RhpConnection::new();
        let (_, rx) = make_event_rx();
        let h = conn.open_session(dummy_adapter(), rx, id("A"), id("B"));
        conn.get_session_mut(h).unwrap().connected = true;
        assert!(conn.get_session(h).unwrap().connected);
    }
}

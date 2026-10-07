// SPDX-License-Identifier: ISC

//! RHP session manager — tracks active sessions per WebSocket connection.

use std::collections::HashMap;

use urf::circuit::Sender;
use urf::sessions::SessionEvent;
use urf::types::station;

use super::types::{RhpResponse, StatusFlags};

/// State of an individual RHP session.
pub(crate) struct RhpSession {
    pub sender: Sender,
    pub local: station::Id,
    pub remote: station::Id,
    pub connected: bool,
    pub seqno: u32,
}

/// Manages RHP sessions for a single WebSocket client.
pub(crate) struct RhpConnection {
    sessions: HashMap<u32, RhpSession>,
    next_handle: u32,
}

impl RhpConnection {
    pub(crate) fn new() -> Self {
        Self { sessions: HashMap::new(), next_handle: 1 }
    }

    /// Allocate a new session handle and register the session.
    pub(crate) fn open_session(
        &mut self,
        sender: Sender,
        local: station::Id,
        remote: station::Id,
    ) -> u32 {
        let handle = self.next_handle;
        self.next_handle += 1;

        self.sessions
            .insert(handle, RhpSession { sender, local, remote, connected: false, seqno: 0 });
        handle
    }

    pub(crate) fn is_open(&self, local: &station::Id, remote: &station::Id) -> bool {
        self.sessions.values().any(|s| s.local == *local && s.remote == *remote)
    }

    /// Look up a session by handle.
    pub(crate) fn get_session(&self, handle: u32) -> Option<&RhpSession> {
        self.sessions.get(&handle)
    }

    /// Remove a session by handle.
    pub(crate) fn remove_session(&mut self, handle: u32) -> Option<RhpSession> {
        self.sessions.remove(&handle)
    }

    /// All active handles.
    #[cfg(test)]
    pub(crate) fn handles(&self) -> Vec<u32> {
        self.sessions.keys().copied().collect()
    }

    pub(crate) fn event(&mut self, handle: u32, event: SessionEvent) -> Vec<RhpResponse> {
        let Some(session) = self.sessions.get_mut(&handle) else {
            return Vec::new();
        };
        match event {
            SessionEvent::Connected => {
                session.connected = true;
                session.seqno += 1;
                vec![RhpResponse::Status {
                    seqno: session.seqno,
                    handle,
                    flags: StatusFlags::CONNECTED,
                }]
            }
            SessionEvent::Data(data) => {
                session.seqno += 1;
                let data = String::from_utf8_lossy(&data).into_owned();
                vec![RhpResponse::Recv { seqno: session.seqno, handle, data }]
            }
            SessionEvent::Reset(reset) => {
                log::info!("RHP handle {handle}: link reset {reset}");
                Vec::new()
            }
            SessionEvent::Lost(loss) => {
                log::warn!("RHP handle {handle}: data lost, {loss}");
                Vec::new()
            }
            SessionEvent::Terminal(_) => Vec::new(),
            SessionEvent::Disconnected(close) => {
                log::info!("RHP handle {handle}: closed, {close}");
                let seqno = session.seqno + 1;
                self.sessions.remove(&handle);
                vec![RhpResponse::Close { seqno, handle }]
            }
        }
    }

    /// Disconnect every active session's circuit.
    pub(crate) fn disconnect_all(&self) {
        for s in self.sessions.values() {
            s.sender.disconnect();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use urf::circuit::Close;

    fn dummy_sender() -> Sender {
        let (near, _far) = urf::circuit::pair(1);
        near.sender()
    }

    fn id(s: &str) -> station::Id {
        station::Id::parse(s).unwrap()
    }

    #[test]
    fn open_session_allocates_handles() {
        let mut conn = RhpConnection::new();

        let h1 = conn.open_session(dummy_sender(), id("N7LEM"), id("W1AW"));
        let h2 = conn.open_session(dummy_sender(), id("N7LEM"), id("VK2DOT"));

        assert_eq!(h1, 1);
        assert_eq!(h2, 2);
        let mut handles = conn.handles();
        handles.sort_unstable();
        assert_eq!(handles, [1, 2]);
        assert!(conn.is_open(&id("N7LEM"), &id("W1AW")));
        assert!(!conn.is_open(&id("N7LEM"), &id("K1ABC")));
    }

    #[test]
    fn get_session() {
        let mut conn = RhpConnection::new();
        let h = conn.open_session(dummy_sender(), id("N7LEM"), id("W1AW"));

        let session = conn.get_session(h).unwrap();
        assert_eq!(session.remote, id("W1AW"));
        assert!(!session.connected);
        assert_eq!(session.seqno, 0);
    }

    #[test]
    fn remove_session() {
        let mut conn = RhpConnection::new();
        let h = conn.open_session(dummy_sender(), id("N7LEM"), id("W1AW"));

        assert!(conn.remove_session(h).is_some());
        assert!(conn.get_session(h).is_none());
        assert_eq!(conn.handles(), Vec::<u32>::new());
    }

    #[test]
    fn unknown_handle_returns_none() {
        let conn = RhpConnection::new();
        assert!(conn.get_session(999).is_none());
        assert_eq!(conn.handles(), Vec::<u32>::new());
    }

    #[test]
    fn the_sessions_events_become_numbered_replies_and_a_disconnect_ends_it() {
        let mut conn = RhpConnection::new();
        let h = conn.open_session(dummy_sender(), id("N7LEM"), id("W1AW"));

        assert_eq!(
            conn.event(h, SessionEvent::Connected),
            [RhpResponse::Status { seqno: 1, handle: h, flags: StatusFlags::CONNECTED }]
        );
        assert!(conn.get_session(h).unwrap().connected);
        assert_eq!(
            conn.event(h, SessionEvent::Data(bytes::Bytes::from_static(b"hi\r"))),
            [RhpResponse::Recv { seqno: 2, handle: h, data: "hi\r".to_owned() }]
        );
        assert_eq!(
            conn.event(h, SessionEvent::Disconnected(Close::normal())),
            [RhpResponse::Close { seqno: 3, handle: h }]
        );
        assert!(conn.get_session(h).is_none());
        assert_eq!(
            conn.event(h, SessionEvent::Connected),
            Vec::<RhpResponse>::new(),
            "an event for a handle no longer open says nothing"
        );
    }
}

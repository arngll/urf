// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors

//! Routing policy for incoming engine sessions.
//!
//! When the protocol backend delivers an incoming session (a network
//! circuit or a direct link), the server decides how to handle it:
//! spawn the default radio handler, or route it to some other
//! application.  The [`SessionPolicy`] trait abstracts this decision
//! and keeps application routing out of the transport layer.

use bytes::Bytes;
use tokio::sync::mpsc;
use crate::types::keys::SessionKey;
use crate::types::{port, station};

use crate::core::sessions::SessionEvent;

/// Information about an incoming session, passed to the policy.
#[derive(Debug)]
pub struct IncomingSessionInfo {
    /// The allocated session key in the registry.
    pub session_key: SessionKey,
    /// The remote station's callsign (who is calling).
    pub remote: station::Id,
    /// The local destination callsign that matched the incoming connection.
    ///
    /// For links this is the destination the remote called (node
    /// call, BBS call, chat call, etc.); for circuits, the node
    /// callsign from the connect request.  The policy uses this to
    /// determine which application should handle the session.
    pub destination: station::Id,
    /// Whether this is a network circuit or a direct link.
    pub kind: SessionKind,
    /// The port the session arrived on (`None` for circuits).
    pub port: Option<port::Num>,
}

/// The kind of incoming session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionKind {
    /// Network circuit session (NET/ROM).
    Circuit,
    /// Direct link session (AX.25).
    Link,
}

/// Result of a session routing decision.
///
/// The policy returns the event channel sender the backend will store
/// for the session.  The policy is responsible for spawning any handler
/// task (radio session, AGW bridge, etc.) and the data bridge.
pub struct SessionRouting {
    /// The event channel sender for this session.
    ///
    /// The transport backend stores this and uses it for
    /// `SessionEvent::Disconnected` on session exit.
    pub event_tx: mpsc::Sender<SessionEvent>,
}

/// Policy for routing incoming sessions to application handlers.
///
/// The transport backend calls
/// [`route_session`](SessionPolicy::route_session) when a new session
/// is accepted.  The implementation decides which handler to use and
/// spawns it.  The returned [`SessionRouting`] says which event
/// channel to store.
///
/// The `data_rx` channel carries protocol data from the session task;
/// the policy is responsible for bridging it to the application handler
/// (typically by spawning a data bridge task).
pub trait SessionPolicy: Send + Sync + 'static {
    /// Route an incoming session to an application handler.
    ///
    /// Called on the backend's task.  Implementations should not block;
    /// spawn any long-running work as a separate task.
    fn route_session(
        &self,
        info: IncomingSessionInfo,
        data_rx: mpsc::Receiver<Bytes>,
    ) -> SessionRouting;
}

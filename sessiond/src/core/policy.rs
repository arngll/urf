// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors

//! Routing policy for incoming engine sessions.
//!
//! When the protocol backend delivers an incoming session (a network
//! circuit or a direct link), the server decides how to handle it:
//! spawn the default radio handler, or route it to some other
//! application.  The [`SessionPolicy`] trait abstracts this decision
//! and keeps application routing out of the transport layer.

use std::sync::Arc;

use crate::protocol::transport::Adapter;
use crate::types::{port, station};

/// Information about an incoming session, passed to the policy.
#[derive(Debug)]
pub struct IncomingSessionInfo {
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

/// Policy for routing incoming sessions to application handlers.
///
/// The transport backend calls
/// [`route_session`](SessionPolicy::route_session) when a new session
/// is accepted, handing over the connected [`Adapter`].  The
/// implementation decides which handler to use, spawns it, and owns
/// the session for its lifetime.
pub trait SessionPolicy: Send + Sync + 'static {
    /// Route an incoming session to an application handler.
    ///
    /// Called on the backend's task.  Implementations should not block;
    /// spawn any long-running work as a separate task.
    fn route_session(&self, info: IncomingSessionInfo, adapter: Arc<dyn Adapter>);
}

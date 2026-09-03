// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors

//! Routing for incoming engine sessions.
//!
//! Design: [session-daemon](/docs/design/session-daemon.md)
//!
//! When the protocol engine delivers an incoming session (a network
//! circuit or a direct link), the [`Router`] selects the service that
//! handles it, by the destination callsign the remote called — the
//! ax25d model.  The router is config-driven: the destination table
//! comes from service configuration (`SpawnServiceConfig` addresses,
//! consumed in phase 4 of the session-daemon split).

use std::sync::Arc;

use crate::protocol::transport::Adapter;
use crate::types::{port, station};

/// An incoming session's addressing, passed to the [`Router`].
#[derive(Debug)]
pub struct Info {
    /// The remote station (who is calling).
    pub remote: station::Id,
    /// The local callsign the remote called (node call, BBS call,
    /// chat call, …).  The router selects the service by this.
    pub local: station::Id,
    /// Whether this is a network circuit or a direct link.
    pub kind: Kind,
    /// The port the session arrived on (`None` for circuits).
    pub port: Option<port::Num>,
}

/// The kind of incoming session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Network circuit session (NET/ROM).
    Circuit,
    /// Direct link session (AX.25).
    Link,
}

/// Selects the service for an incoming session.
///
/// The protocol engine calls [`route`](Router::route) when a new
/// session is accepted, handing over the connected [`Adapter`].  The
/// implementation decides which handler runs the session, spawns it,
/// and owns the session for its lifetime.
pub trait Router: Send + Sync + 'static {
    /// Route an incoming session to its service.
    ///
    /// Called on the engine's task.  Implementations must not block;
    /// spawn any long-running work as a separate task.
    fn route(&self, info: Info, adapter: Arc<dyn Adapter>);
}

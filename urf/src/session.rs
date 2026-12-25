// SPDX-License-Identifier: ISC

//! Routing for incoming packetd sessions.
//!
//! Design: [session-daemon](/docs/Archive/session-daemon.md)
//!
//! When packetd delivers an incoming session (a network circuit or a
//! direct link), the [`Router`] selects the service that handles it by the
//! destination station ID the remote called, as ax25d does.

use std::os::fd::OwnedFd;

use crate::circuit::Circuit;
use crate::packetd::NotConnected;
use crate::port;
use crate::station;
use crate::transport::{Address, CircuitId, Protocol};

pub struct Established {
    pub id: CircuitId,
    pub protocol: Protocol,
    pub port: Option<port::Name>,
    pub circuit: Circuit,
}

/// An incoming session's addressing, passed to the [`Router`].
#[derive(Debug, Clone)]
pub struct Info {
    /// The remote station (who is calling).
    pub remote: Address,
    /// The local station ID the remote called (node call, BBS call,
    /// chat call, …).  The router selects the service by this.
    pub local: Address,
    pub user: Option<station::Id>,
    pub authenticated: bool,
    pub local_echo: bool,
    pub protocol: Protocol,
    /// The port the session arrived on, by name (`None` for circuits).
    pub port: Option<port::Name>,
}

impl Info {
    pub fn caller(&self) -> Option<station::Id> {
        if let Some(user) = &self.user {
            return Some(*user);
        }
        match &self.remote {
            Address::Station(id) => Some(*id),
            Address::X121(_) | Address::Socket(_) => None,
        }
    }
}

#[async_trait::async_trait]
pub trait Ringing: Send {
    fn info(&self) -> &Info;
    async fn answer(self: Box<Self>) -> Result<Established, NotConnected>;
    async fn hand(self: Box<Self>) -> Result<OwnedFd, crate::packet::Error>;
}

/// Selects the service for an incoming session.
///
/// The packetd attachment calls [`route`](Router::route) when a call
/// rings.  The implementation decides which handler runs the session,
/// answers the call or hands it over, and owns the session for its
/// lifetime.  A call that is dropped is rejected.
#[async_trait::async_trait]
pub trait Router: Send + Sync + 'static {
    /// Route an incoming session to its service.
    async fn route(&self, call: Box<dyn Ringing>);
}

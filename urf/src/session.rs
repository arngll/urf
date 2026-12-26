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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub port: port::Name,
    pub local: station::Id,
    pub remote: station::Id,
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
    pub protocol: Protocol,
    pub link: Link,
}

impl Info {
    /// The port the session arrived on, by name (`None` for circuits).
    pub fn port(&self) -> Option<&port::Name> {
        (self.protocol == Protocol::Ax25).then_some(&self.link.port)
    }

    pub fn nodes(&self) -> Option<[station::Id; 2]> {
        match (self.protocol, &self.local, &self.remote) {
            (Protocol::Netrom, Address::Station(local), Address::Station(remote)) => {
                Some([*local, *remote])
            }
            _ => None,
        }
    }

    pub fn caller(&self) -> Option<station::Id> {
        self.user.or_else(|| self.remote.station())
    }

    pub(crate) fn stations(&self) -> impl Iterator<Item = station::Id> + use<> {
        [self.local.station(), self.remote.station(), self.user].into_iter().flatten()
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

// SPDX-License-Identifier: ISC

//! Who is in the conference, and what it wants said.
//!
//! Design: [convers](/docs/ubbnode/design/convers.md)

use urf::convers::protocol::{Channel, Host, Name};

/// Names one caller this host is holding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Id(pub(crate) u64);

/// The channel a caller lands on before they move.
pub(crate) const DEFAULT: Channel = Channel(0);

/// Someone in the conference, here or at another host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Member {
    pub name: Name,
    /// The host they are on; ours for a local caller.
    pub host: Name,
    pub channel: Channel,
    /// What `/personal` set, which `/who` shows.
    pub personal: String,
}

/// What the conference wants said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Say {
    /// To one caller of ours.
    To(Id, String),
    /// To every caller of ours on a channel, except `except`.
    Channel(Channel, Option<Id>, String),
    /// To every host we link to, except the one it came from.
    Hosts(Host),
    /// To one host, which a greeting is.
    ToHost(Id, Host),
    /// This caller is done.
    Close(Id),
}

// SPDX-License-Identifier: ISC

//! Core data types for the BPQ Chat system.

use std::collections::BTreeMap;
use std::num::NonZeroU32;

use tokio::time::Instant;

use urf::types::netrom;

use urf::types::station;

use urf::chat::message::Topic;

/// Unique identifier for a chat link to a remote node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct LinkId(pub u32);

/// A user connected to the chat system (local or remote).
#[derive(Debug, Clone)]
pub(crate) struct User {
    /// Station ID.
    pub id: station::Id,
    /// Friendly name.
    pub name: String,
    /// Location (QTH).
    pub qth: String,
    /// Node where this user resides.
    pub node: station::Id,
    /// Current topic.
    pub topic: Topic,
    pub via: Via,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Via {
    Local,
    Link(LinkId),
}

#[derive(Debug, Clone)]
pub(crate) struct Node {
    /// Node station ID.
    pub id: station::Id,
    /// Node alias.
    pub alias: Option<netrom::Alias>,
    /// The node's software version, if it has reported one.
    pub version: Option<String>,
    pub refs: BTreeMap<LinkId, NonZeroU32>,
}

impl Node {
    pub(crate) fn heard(
        id: station::Id,
        alias: Option<netrom::Alias>,
        version: Option<String>,
    ) -> Self {
        Self { id, alias, version, refs: BTreeMap::new() }
    }

    pub(crate) fn known_on(&self, link: LinkId) -> bool {
        self.refs.contains_key(&link)
    }

    pub(crate) fn other_link(&self, than: LinkId) -> Option<LinkId> {
        self.refs.keys().copied().find(|link| *link != than)
    }

    pub(crate) fn refer(&mut self, link: LinkId) {
        self.refs.entry(link).and_modify(|n| *n = n.saturating_add(1)).or_insert(NonZeroU32::MIN);
    }

    pub(crate) fn unrefer(&mut self, link: LinkId) {
        let Some(n) = self.refs.remove(&link) else { return };
        if let Some(fewer) = NonZeroU32::new(n.get() - 1) {
            self.refs.insert(link, fewer);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Life {
    Idle,
    Connecting,
    Greeting,
    Linked,
    Answering,
}

impl Life {
    pub(crate) fn is_linked(self) -> bool {
        matches!(self, Self::Linked)
    }

    pub(crate) fn is_idle(self) -> bool {
        matches!(self, Self::Idle)
    }

    pub(crate) fn is_answering(self) -> bool {
        matches!(self, Self::Answering)
    }

    pub(crate) fn answered(self) -> Self {
        match self {
            Self::Connecting | Self::Greeting | Self::Answering => Self::Linked,
            Self::Idle | Self::Linked => self,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::Connecting => "Connecting",
            Self::Greeting => "Greeting",
            Self::Linked => "Linked",
            Self::Answering => "Answering",
        }
    }
}

#[derive(Debug)]
pub(crate) struct Link {
    pub id: LinkId,
    pub config_index: usize,
    pub life: Life,
    pub last_heard: Instant,
    pub told: Told,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Told {
    pub nodes: BTreeMap<station::Id, Option<netrom::Alias>>,
    pub users: BTreeMap<(station::Id, station::Id), Joined>,
}

impl Told {
    pub(crate) fn apply(&mut self, change: Change) {
        match change {
            Change::Link(node, alias) => {
                self.nodes.insert(node, alias);
            }
            Change::Unlink(node) => {
                self.nodes.remove(&node);
            }
            Change::Join(user, joined) => {
                self.users.insert(user, joined);
            }
            Change::Leave(user) => {
                self.users.remove(&user);
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Change {
    Link(station::Id, Option<netrom::Alias>),
    Unlink(station::Id),
    Join((station::Id, station::Id), Joined),
    Leave((station::Id, station::Id)),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Joined {
    pub name: String,
    pub qth: String,
    pub topic: Topic,
}

impl From<&User> for Joined {
    fn from(user: &User) -> Self {
        Self { name: user.name.clone(), qth: user.qth.clone(), topic: user.topic.clone() }
    }
}

#[cfg(test)]
mod tests;

// SPDX-License-Identifier: ISC

//! Core data types for the BPQ Chat system.

use std::collections::BTreeMap;
use std::num::NonZeroU32;

use tokio::time::Instant;

use urf::types::netrom;

use urf::types::station;

use crate::chat::message::Topic;

/// Unique identifier for a local chat user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct UserId(pub u32);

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
    /// User preference flags.
    pub prefs: Preferences,
    /// When the user connected.
    pub time_connected: Instant,
    pub via: Via,
}

impl User {
    pub(crate) fn local(&self) -> Option<UserId> {
        match self.via {
            Via::Local(id) => Some(id),
            Via::Link(_) => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Via {
    Local(UserId),
    Link(LinkId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Preferences {
    pub echo: bool,
    pub bells: bool,
    pub names: bool,
    pub times: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self { echo: false, bells: false, names: true, times: true }
    }
}

/// A remote chat node known to this system.
#[derive(Debug, Clone)]
pub(crate) struct Node {
    /// Node station ID.
    pub id: station::Id,
    /// Node alias.
    pub alias: Option<netrom::Alias>,
    /// Node software version (if reported).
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
pub(crate) struct Idle;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Connecting;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Greeting;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Linked;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Answering;

impl Idle {
    pub(crate) fn connect(self) -> Connecting {
        Connecting
    }

    pub(crate) fn answer(self) -> Answering {
        Answering
    }
}

impl Connecting {
    pub(crate) fn session_up(self) -> Greeting {
        Greeting
    }

    pub(crate) fn failed(self) -> Idle {
        Idle
    }

    pub(crate) fn answered(self) -> Linked {
        Linked
    }
}

impl Greeting {
    pub(crate) fn answered(self) -> Linked {
        Linked
    }

    pub(crate) fn lost(self) -> Idle {
        Idle
    }
}

impl Answering {
    pub(crate) fn answered(self) -> Linked {
        Linked
    }

    pub(crate) fn lost(self) -> Idle {
        Idle
    }
}

impl Linked {
    pub(crate) fn lost(self) -> Idle {
        Idle
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Life {
    Idle(Idle),
    Connecting(Connecting),
    Greeting(Greeting),
    Linked(Linked),
    Answering(Answering),
}

impl Life {
    pub(crate) fn idle() -> Self {
        Self::Idle(Idle)
    }

    pub(crate) fn is_linked(self) -> bool {
        matches!(self, Self::Linked(_))
    }

    pub(crate) fn is_idle(self) -> bool {
        matches!(self, Self::Idle(_))
    }

    pub(crate) fn is_answering(self) -> bool {
        matches!(self, Self::Answering(_))
    }

    pub(crate) fn answering(self) -> Self {
        match self {
            Self::Idle(idle) => Self::Answering(idle.answer()),
            other => other,
        }
    }

    pub(crate) fn connecting(self) -> Self {
        match self {
            Self::Idle(idle) => Self::Connecting(idle.connect()),
            other => other,
        }
    }

    /// The link task's session is up, whatever the engine thought:
    /// a task that reconnected after a drop the engine saw is
    /// greeting again.
    pub(crate) fn session_up(self) -> Self {
        match self {
            Self::Connecting(connecting) => Self::Greeting(connecting.session_up()),
            Self::Idle(idle) => Self::Greeting(idle.connect().session_up()),
            Self::Greeting(greeting) => Self::Greeting(greeting),
            Self::Linked(linked) => Self::Greeting(linked.lost().connect().session_up()),
            Self::Answering(answering) => Self::Greeting(answering.lost().connect().session_up()),
        }
    }

    pub(crate) fn answered(self) -> Self {
        match self {
            Self::Connecting(connecting) => Self::Linked(connecting.answered()),
            Self::Greeting(greeting) => Self::Linked(greeting.answered()),
            Self::Answering(answering) => Self::Linked(answering.answered()),
            other => other,
        }
    }

    pub(crate) fn lost(self) -> Self {
        match self {
            Self::Connecting(connecting) => Self::Idle(connecting.failed()),
            Self::Greeting(greeting) => Self::Idle(greeting.lost()),
            Self::Linked(linked) => Self::Idle(linked.lost()),
            Self::Answering(answering) => Self::Idle(answering.lost()),
            Self::Idle(idle) => Self::Idle(idle),
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Idle(_) => "Idle",
            Self::Connecting(_) => "Connecting",
            Self::Greeting(_) => "Greeting",
            Self::Linked(_) => "Linked",
            Self::Answering(_) => "Answering",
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

/// A historical chat message for replay.
#[derive(Debug, Clone)]
pub(crate) struct HistoryRecord {
    /// When this message was recorded.
    pub time: Instant,
    /// The topic this message was in.
    pub topic: Topic,
    /// Pre-formatted display string.
    pub formatted: String,
}

// SPDX-License-Identifier: MIT

//! Core data types for the BPQ Chat system.

use tokio::time::Instant;

use crate::types::station;

use crate::chat::message::Topic;

/// Unique identifier for a local chat user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct UserId(pub u32);

/// Unique identifier for a chat link to a remote node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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
    /// Set if this is a local user (has a UserId and output channel).
    pub local: Option<UserId>,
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
    pub alias: String,
    /// Node software version (if reported).
    pub version: Option<String>,
    /// Reference count — how many links report this node.
    pub links_reporting: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Idle;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Connecting;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Greeting;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Linked;

impl Idle {
    pub(crate) fn connect(self) -> Connecting {
        Connecting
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

    pub(crate) fn has_greeted(self) -> bool {
        matches!(self, Self::Greeting(_) | Self::Linked(_))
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
        }
    }

    pub(crate) fn answered(self) -> Self {
        match self {
            Self::Connecting(connecting) => Self::Linked(connecting.answered()),
            Self::Greeting(greeting) => Self::Linked(greeting.answered()),
            other => other,
        }
    }

    pub(crate) fn lost(self) -> Self {
        match self {
            Self::Connecting(connecting) => Self::Idle(connecting.failed()),
            Self::Greeting(greeting) => Self::Idle(greeting.lost()),
            Self::Linked(linked) => Self::Idle(linked.lost()),
            Self::Idle(idle) => Self::Idle(idle),
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Idle(_) => "Idle",
            Self::Connecting(_) => "Connecting",
            Self::Greeting(_) => "Greeting",
            Self::Linked(_) => "Linked",
        }
    }
}

#[derive(Debug)]
pub(crate) struct Link {
    pub id: LinkId,
    pub config_index: usize,
    pub life: Life,
    pub last_heard: Instant,
    pub rtt: Option<u32>,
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

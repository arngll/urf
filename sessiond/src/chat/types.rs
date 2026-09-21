// SPDX-License-Identifier: MIT

//! Core data types for the BPQ Chat system.

use std::time::Instant;

use crate::types::station;

use crate::chat::message::Topic;

/// Unique identifier for a local chat user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct UserId(pub u32);

/// Unique identifier for a chat link to a remote node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LinkId(pub u32);

/// A user connected to the chat system (local or remote).
#[derive(Debug, Clone)]
pub struct User {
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
    /// Current room (default "Main").
    pub room: String,
    /// User preference flags.
    pub prefs: Preferences,
    /// When the user connected.
    pub time_connected: Instant,
    /// Set if this is a local user (has a UserId and output channel).
    pub local: Option<UserId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Preferences {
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
pub struct Node {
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
pub struct Idle {
    pub tries: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Connecting {
    tries: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Greeting;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Linked;

impl Idle {
    pub fn connect(self) -> Connecting {
        Connecting { tries: self.tries }
    }
}

impl Connecting {
    pub fn session_up(self) -> Greeting {
        Greeting
    }

    pub fn failed(self) -> Idle {
        Idle { tries: self.tries.saturating_add(1) }
    }

    pub fn answered(self) -> Linked {
        Linked
    }
}

impl Greeting {
    pub fn answered(self) -> Linked {
        Linked
    }

    pub fn lost(self) -> Idle {
        Idle { tries: 1 }
    }
}

impl Linked {
    pub fn lost(self) -> Idle {
        Idle { tries: 1 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Life {
    Idle(Idle),
    Connecting(Connecting),
    Greeting(Greeting),
    Linked(Linked),
}

impl Life {
    pub fn idle() -> Self {
        Self::Idle(Idle { tries: 0 })
    }

    pub fn is_linked(self) -> bool {
        matches!(self, Self::Linked(_))
    }

    pub fn is_idle(self) -> bool {
        matches!(self, Self::Idle(_))
    }

    pub fn has_greeted(self) -> bool {
        matches!(self, Self::Greeting(_) | Self::Linked(_))
    }

    pub fn tries(self) -> u8 {
        match self {
            Self::Idle(idle) => idle.tries,
            Self::Connecting(connecting) => connecting.tries,
            Self::Greeting(_) | Self::Linked(_) => 0,
        }
    }

    pub fn connecting(self) -> Self {
        match self {
            Self::Idle(idle) => Self::Connecting(idle.connect()),
            other => other,
        }
    }

    pub fn session_up(self) -> Self {
        match self {
            Self::Connecting(connecting) => Self::Greeting(connecting.session_up()),
            other => other,
        }
    }

    pub fn answered(self) -> Self {
        match self {
            Self::Connecting(connecting) => Self::Linked(connecting.answered()),
            Self::Greeting(greeting) => Self::Linked(greeting.answered()),
            other => other,
        }
    }

    pub fn lost(self) -> Self {
        match self {
            Self::Connecting(connecting) => Self::Idle(connecting.failed()),
            Self::Greeting(greeting) => Self::Idle(greeting.lost()),
            Self::Linked(linked) => Self::Idle(linked.lost()),
            Self::Idle(idle) => Self::Idle(Idle { tries: idle.tries.saturating_add(1) }),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Idle(Idle { tries: 0 }) => "Idle",
            Self::Idle(_) => "Retrying",
            Self::Connecting(_) => "Connecting",
            Self::Greeting(_) => "Greeting",
            Self::Linked(_) => "Linked",
        }
    }
}

#[derive(Debug)]
pub struct Link {
    pub id: LinkId,
    pub config_index: usize,
    pub life: Life,
    pub last_sent: Instant,
    pub last_heard: Instant,
    pub rtt: Option<u32>,
}

/// Request from the engine to retry a link connection after a delay.
///
/// Returned by [`Engine::link_connect_failed`](crate::chat::engine::Engine::link_connect_failed) and
/// [`Engine::link_disconnected`](crate::chat::engine::Engine::link_disconnected) so the task can schedule an async
/// retry without polling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetryRequest {
    /// Which link to reconnect.
    pub link_id: LinkId,
    /// Remote node to connect to.
    pub dst: station::Id,
    /// How long to wait before attempting the connection.
    pub delay: std::time::Duration,
}

/// A historical chat message for replay.
#[derive(Debug, Clone)]
pub struct HistoryRecord {
    /// When this message was recorded.
    pub time: Instant,
    /// The topic this message was in.
    pub topic: Topic,
    /// Pre-formatted display string.
    pub formatted: String,
}

// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! Core data types for the BPQ Chat system.

use std::time::Instant;

use crate::types::station;
use bitflags::bitflags;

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
    pub flags: UserFlags,
    /// When the user connected.
    pub time_connected: Instant,
    /// Set if this is a local user (has a UserId and output channel).
    pub local: Option<UserId>,
}

bitflags! {
    /// User preference flags.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct UserFlags: u16 {
        /// Echo user's own messages back to them.
        const ECHO       = 0x0002;
        /// Include bell character on messages.
        const BELLS      = 0x0004;
        /// Show real names alongside callsigns.
        const SHOW_NAMES = 0x0020;
        /// Show timestamps on messages.
        const SHOW_TIME  = 0x0040;
    }
}

impl Default for UserFlags {
    fn default() -> Self {
        UserFlags::SHOW_NAMES | UserFlags::SHOW_TIME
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
    pub refcnt: u32,
}

/// State of a chat link to a remote node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkState {
    /// Not connected, waiting for retry or initial connect.
    Idle,
    /// L4 connect in progress.
    Connecting,
    /// Connected, waiting for RTL handshake response.
    WaitingRTL,
    /// Fully linked and exchanging data.
    Linked,
}

/// A chat link to a remote node (parallel to config.links).
#[derive(Debug)]
pub struct Link {
    /// Link ID.
    pub id: LinkId,
    /// Index into `Config::links`.
    pub config_index: usize,
    /// Current link state.
    pub state: LinkState,
    /// Consecutive failure count for exponential backoff.
    pub retry_count: u8,
    /// Whether we've sent our RTL handshake.
    pub rtl_sent: bool,
    /// Last time we sent a message on this link.
    pub last_msg_sent: Instant,
    /// Last time we received a message on this link.
    pub last_msg_received: Instant,
    /// Measured round-trip time in timer ticks (if available).
    pub rtt: Option<u32>,
}

/// Request from the engine to retry a link connection after a delay.
///
/// Returned by [`Engine::link_connect_failed`] and
/// [`Engine::link_disconnected`] so the task can schedule an async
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

// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! Chat system for ubpq.
//!
//! Multi-user chat with inter-node linking via NETROM L4,
//! gossip-protocol message relay, and duplicate suppression.

pub mod engine;
pub mod message;
pub mod protocol;
pub mod types;

pub use engine::{Config, Engine, LinkCfg, backoff_delay};
pub use message::{Message, MessageBody, Topic};
pub use protocol::LinkMessage;
pub use types::{HistoryRecord, Link, LinkId, LinkState, Node, RetryRequest, User, UserId};

// SPDX-License-Identifier: MIT

//! Chat system for noded.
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

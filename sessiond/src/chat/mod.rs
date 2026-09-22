// SPDX-License-Identifier: MIT

//! Chat system for noded.
//!
//! Multi-user chat with inter-node linking via NETROM L4,
//! gossip-protocol message relay, and duplicate suppression.

pub mod engine;
pub(crate) mod message;
pub mod protocol;
pub mod types;

pub use engine::{Config, Engine, LinkCfg};
pub(crate) use protocol::LinkMessage;
pub(crate) use types::{HistoryRecord, Life, LinkId, Node, User, UserId};

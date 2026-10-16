// SPDX-License-Identifier: ISC

//! Chat system for ubbnode.
//!
//! Multi-user chat with inter-node linking via NETROM L4,
//! gossip-protocol message relay, and duplicate suppression.

pub(crate) mod engine;
pub(crate) mod roster;
pub(crate) mod types;

pub use engine::Config;
pub(crate) use engine::Engine;
pub(crate) use types::{HistoryRecord, Life, LinkId, User, UserId};
pub(crate) use urf::chat::{Ending, LinkMessage, Outbound};

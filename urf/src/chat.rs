// SPDX-License-Identifier: ISC

//! Chat system for ubbnode.
//!
//! Multi-user chat with inter-node linking via NETROM L4,
//! gossip-protocol message relay, and duplicate suppression.

pub mod message;
pub mod protocol;

pub use protocol::{Ending, LinkMessage, Outbound};

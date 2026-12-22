// SPDX-License-Identifier: ISC

//! The chat system's message types and wire protocol.
//!
//! Chat is multi-user, with links between nodes over NET/ROM,
//! gossip-protocol message relay, and duplicate suppression.

pub mod message;
pub mod protocol;

pub use protocol::{Ending, LinkMessage, Outbound};

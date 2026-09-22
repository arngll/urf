// SPDX-License-Identifier: MIT

//! What a ttylinkd is told.
//!
//! Design: [keyboard-to-keyboard](/docs/design/keyboard-to-keyboard.md)

use std::net::SocketAddr;
use std::num::NonZeroUsize;

use super::services::Address;
use super::tnc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub daemon: tnc::Address,
    pub talk: Talk,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Talk {
    /// Where callers reach the talk service.
    pub addresses: Vec<Address>,
    /// Where an operator attaches their terminal.
    pub operator: SocketAddr,
    /// How many conversations this station holds at once.
    pub at_once: NonZeroUsize,
    /// What a caller is told when every operator is in a conversation.
    pub busy: String,
    /// What a caller is told when no operator is attached at all.
    pub away: String,
    /// What an operator is asked when a call arrives.
    pub offer: String,
}

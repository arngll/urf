// SPDX-License-Identifier: ISC

//! What a ttylinkd is told.
//!
//! Design: [keyboard-to-keyboard](/docs/stationd/design/keyboard-to-keyboard.md)

use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::path::PathBuf;

use super::services::Address;
use super::tnc;
use crate::types::station;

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
    pub operator: Operator,
    /// How many conversations this station holds at once.
    pub at_once: NonZeroUsize,
    /// What a caller is told when every operator is in a conversation.
    pub busy: String,
    /// What a caller is told when no operator is attached at all.
    pub away: String,
    /// What an operator is asked when a call arrives.
    pub offer: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Operator {
    pub address: SocketAddr,
    pub callsigns: Vec<station::Callsign>,
    pub identity: PathBuf,
}

pub fn summary(config: &Config) -> Vec<String> {
    let talk = &config.talk;
    let operator = &talk.operator;
    vec![
        format!("daemon: {}", config.daemon),
        format!("talk: {}, {} at once", listed(&talk.addresses), talk.at_once),
        format!("operator: tcp {} for {}", operator.address, listed(&operator.callsigns)),
    ]
}

fn listed(items: &[impl std::fmt::Display]) -> String {
    items.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ")
}

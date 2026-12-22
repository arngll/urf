// SPDX-License-Identifier: ISC

use winnow::combinator::repeat;
use winnow::error::{FromExternalError, ParserError};
use winnow::prelude::*;
use winnow::{binary, token};

use super::header::NodeAddress;
use crate::codec::station::DecodeError;
use crate::codec::wire::{self, Input};
use crate::types::netrom::routing::Quality;
use crate::types::netrom::{Alias, InvalidAlias};
use crate::types::station;

/// A NODES broadcast entry: destination, alias, next hop, quality.
const ENTRY_LEN: usize = 21;

/// What a NODES broadcast starts with: the signature and the alias.
const NODES_PREFIX_LEN: usize = 7;

/// The byte that says a PID 0xCF UI frame is a NODES broadcast.
const NODES_SIGNATURE: u8 = 0xFF;

/// One destination advertised in a NODES broadcast.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NodesEntry {
    /// The node advertised.
    pub destination: station::Id,
    /// Its alias.
    pub alias: Alias,
    /// The sender's next hop to the destination.
    pub best_neighbor: station::Id,
    /// The sender's quality to the destination; `None` withdraws it.
    pub quality: Option<Quality>,
}

/// A NODES broadcast: the sender's alias and what it can reach.  The
/// sender's callsign is the UI frame's source, not part of the body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Nodes {
    /// The sender's alias.
    pub alias: Alias,
    /// What the sender can reach.
    pub entries: Vec<NodesEntry>,
}

/// Why bytes are not a NODES broadcast.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum NodesError {
    /// Too short even for the signature and the alias.
    #[error("NODES broadcast too short: {0} bytes")]
    TooShort(usize),
    /// The first byte is not 0xFF.
    #[error("not a NODES broadcast: first byte 0x{0:02X}")]
    NotNodes(u8),
    /// The sender's alias is not a valid alias.
    #[error("NODES broadcast alias is not an alias")]
    Alias,
}

impl<'a> FromExternalError<Input<'a>, NodesError> for NodesError {
    fn from_external_error(_: &Input<'a>, error: NodesError) -> Self {
        error
    }
}

/// The sender's alias, if the first byte marks a NODES broadcast.
fn header((signature, alias): (u8, [u8; 6])) -> Result<Alias, NodesError> {
    if signature != NODES_SIGNATURE {
        return Err(NodesError::NotNodes(signature));
    }
    Alias::try_from(alias).map_err(|InvalidAlias| NodesError::Alias)
}

impl<'a> ParserError<Input<'a>> for NodesError {
    type Inner = Self;

    /// Reached only when a byte of the broadcast is needed and none is
    /// left, so the whole input is the length to report.
    fn from_input(input: &Input<'a>) -> Self {
        Self::TooShort(wire::whole(input))
    }

    fn into_inner(self) -> Result<Self, Self> {
        Ok(self)
    }
}

/// Seven bytes as a node, if they decode as one.
/// An entry's alias, or `None` for six bytes that are not one.
fn alias(input: &mut Input<'_>) -> Result<Option<Alias>, NodesError> {
    wire::array::<6, _>.map(|bytes| Alias::try_from(bytes).ok()).parse_next(input)
}

fn node(input: &mut Input<'_>) -> Result<Option<station::Id>, NodesError> {
    token::take(7usize)
        .map(|bytes| {
            NodeAddress::parser::<DecodeError>(&mut Input::new(bytes)).ok().map(|node| node.id())
        })
        .parse_next(input)
}

impl Nodes {
    /// Parse the body of a PID 0xCF UI frame as a NODES broadcast.  An
    /// entry whose callsigns do not decode is skipped, and bytes that
    /// are not a whole entry are ignored, as LinBPQ does.
    pub fn parse(payload: &[u8]) -> Result<Self, NodesError> {
        Self::parser(&mut Input::new(payload))
    }

    /// The signature, the alias, then whole entries while they last.
    fn parser(input: &mut Input<'_>) -> Result<Self, NodesError> {
        (
            (binary::u8, wire::array::<6, _>).try_map(header),
            repeat(0.., NodesEntry::parser).fold(Vec::new, |mut entries, entry| {
                entries.extend(entry);
                entries
            }),
        )
            .map(|(alias, entries)| Self { alias, entries })
            .parse_next(input)
    }

    /// Encode the broadcast as the body of a PID 0xCF UI frame.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(NODES_PREFIX_LEN + self.entries.len() * ENTRY_LEN);
        out.push(NODES_SIGNATURE);
        out.extend_from_slice(&self.alias.bytes());
        for entry in &self.entries {
            out.extend_from_slice(&entry.encode());
        }
        out
    }

    /// The broadcast as UI frame bodies no longer than `paclen`.  There is
    /// always at least one, because a broadcast with nothing to advertise
    /// still says that the node is alive.
    pub fn fragments(&self, paclen: usize) -> Vec<Vec<u8>> {
        let per_frame = (paclen.saturating_sub(NODES_PREFIX_LEN) / ENTRY_LEN).max(1);
        if self.entries.is_empty() {
            return vec![self.encode()];
        }
        self.entries
            .chunks(per_frame)
            .map(|entries| Self { alias: self.alias, entries: entries.to_vec() }.encode())
            .collect()
    }
}

impl NodesEntry {
    /// One entry: the node, its alias, the best neighbor to it, and the
    /// quality.  An entry whose callsigns or alias do not decode is read
    /// and returned as `None`.
    fn parser(input: &mut Input<'_>) -> Result<Option<Self>, NodesError> {
        (node, alias, node, binary::u8).map(Self::from_parts).parse_next(input)
    }

    /// An entry from what was read, or `None` when a callsign or the
    /// alias did not decode.
    fn from_parts(
        (destination, alias, best_neighbor, quality): (
            Option<station::Id>,
            Option<Alias>,
            Option<station::Id>,
            u8,
        ),
    ) -> Option<Self> {
        Some(Self {
            destination: destination?,
            alias: alias?,
            best_neighbor: best_neighbor?,
            quality: Quality::new(quality),
        })
    }

    fn encode(&self) -> [u8; ENTRY_LEN] {
        let mut out = [0u8; ENTRY_LEN];
        out[0..7].copy_from_slice(&NodeAddress::from(self.destination).encode());
        out[7..13].copy_from_slice(&self.alias.bytes());
        out[13..20].copy_from_slice(&NodeAddress::from(self.best_neighbor).encode());
        out[20] = self.quality.map_or(0, Quality::get);
        out
    }
}

#[cfg(test)]
mod tests;

// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! BID deduplication types.
//!
//! A BID (Bulletin Identifier) uniquely identifies a bulletin message
//! across the packet radio network.  The [`Entry`] type records a
//! known BID along with its creation time and optional message ID.

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::types::message;

/// An entry in the BID deduplication store.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    /// The BID string (e.g. "12345_VK2RZA").
    pub bid: String,
    /// Associated message ID, if the message was accepted.
    pub msg_id: Option<message::Id>,
    /// When this BID was first seen.
    pub created: Timestamp,
    /// Whether this is a temporary BID entry.
    pub temporary: bool,
}

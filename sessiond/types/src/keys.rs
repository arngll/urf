// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! Slotmap key types for session-server tables.

use slotmap::new_key_type;

new_key_type! {
    /// Key for session table entries (replaces TRANSPORTENTRY pointers).
    pub struct SessionKey;
}

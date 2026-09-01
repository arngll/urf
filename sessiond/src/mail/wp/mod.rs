// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! White Pages (WP) — distributed callsign → home BBS directory.
//!
//! Domain logic (dual-copy update, promotion, broadcast generation) is
//! in [`logic`] as free functions.  The [`wp::Store`](crate::store::wp::Store)
//! trait and its SQLite implementation live in `usrv-store`.
//! Data types live in `crate::types::wp`.

pub mod logic;
pub mod message;

pub use logic::validate_wp_call;

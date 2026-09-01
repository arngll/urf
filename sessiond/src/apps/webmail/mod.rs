// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! WebMail system for ubpq.
//!
//! Provides a browser-based mail client with session authentication,
//! paginated message listing, reading, composing, and attachment support.

pub mod pages;
pub mod routes;
pub mod session;

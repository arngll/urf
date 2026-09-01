// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! Web-based configuration interface for ubpq.
//!
//! Provides HTML forms for editing node, port, BBS, and chat configuration.
//! All routes require sysop authentication (Basic auth checked against
//! the node's sysop password).

pub mod pages;
pub mod routes;

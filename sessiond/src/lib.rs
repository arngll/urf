// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! usrv — a standalone packet-radio session server.
//!
//! Extracted from ubpq-rs (see `docs/design/extraction.md`).  The
//! session server owns everything user-facing — the TTY model,
//! session modes, node commands, BBS, mail, chat, web — and speaks
//! to a protocol engine (ukza) across the gRPC seam in
//! [`core::transport`].
//!
//! - [`types`] — foundational types (station identity, messages,
//!   users, config).
//! - [`protocol`] — session-side protocols: the transport seam,
//!   DIDADIT, ABTP.
//! - [`config`] — KDL configuration parsing.
//! - [`store`] — SQLite-backed stores.
//! - [`mail`] — FBB forwarding engine and codecs.
//! - [`chat`] — chat engine.
//! - [`aprs`] — APRS engine and parsers.
//! - [`core`] — session registry, monitor, service tasks, and the
//!   engine seam.
//! - [`apps`] — the applications: session modes, TTY, node
//!   commands, BBS, and every server front end.

pub mod aprs;
// pub mod apps; // plugged back in by the apps extraction commit
pub mod chat;
pub mod config;
pub mod core;
pub mod mail;
pub mod protocol;
pub mod store;
pub mod types;

#[cfg(test)]
pub(crate) mod test_util;

// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! usrv — the packet-radio session daemon and its applications.
//!
//! Extracted from ubpq-rs (see `docs/design/extraction.md`); split
//! per `docs/design/session-daemon.md`.  This library backs two
//! binaries: `usrv`, the session daemon (the protocol-engine
//! interface in [`core::transport`], the TNC emulators, and — from
//! phase 4 — the listeners and per-service attachment), and `noded`,
//! the node/BBS/mail application (the TTY model, session modes, node
//! commands, BBS, mail, chat, web, and every server front end).
//!
//! - [`types`] — foundational types (station identity, messages,
//!   users, config).
//! - [`protocol`] — session-side protocols: the transport
//!   `Adapter`, DIDADIT, ABTP.
//! - [`config`] — KDL configuration parsing.
//! - [`store`] — SQLite-backed stores.
//! - [`mail`] — FBB forwarding engine and codecs.
//! - [`chat`] — chat engine.
//! - [`aprs`] — APRS engine and parsers.
//! - [`core`] — session registry, monitor, service tasks, and the
//!   engine interface.
//! - [`apps`] — the applications: session modes, TTY, node
//!   commands, BBS, and every server front end.
//! - [`telemetry`] — tracing/OTLP initialization shared by the
//!   usrv and noded binaries.

pub mod apps;
pub mod aprs;
pub mod chat;
pub mod config;
pub mod core;
pub mod identity;
pub mod mail;
pub mod protocol;
pub mod store;
pub mod telemetry;
pub mod types;

#[cfg(test)]
pub(crate) mod test_util;

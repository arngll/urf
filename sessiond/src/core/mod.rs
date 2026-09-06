// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors

//! Session-server core: registries, engine interfaces, and service
//! tasks.
//!
//! Design: [extraction](/docs/design/extraction.md)
//!
//! - [`transport`] — the control-plane interface to the protocol engine
//!   ([`transport::Connector`], with [`transport::Unattached`] as
//!   the null backend).
//! - [`engine`] — that interface spoken to ukza over gRPC.
//! - [`sessions`] — the session registry.
//! - [`session`] — routing for incoming engine sessions.
//! - [`monitor`] — frame monitor: decode-to-text, ring buffer, log.
//! - [`services`] — chat, APRS, mail forwarding, mail maintenance.
//! - [`events`] — shared event vocabulary.

pub mod engine;
pub mod events;
pub mod monitor;
pub mod services;
pub mod session;
pub mod sessions;
pub mod transport;

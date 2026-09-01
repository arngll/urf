// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors

//! Session-server core: registries, seams, and service tasks.
//!
//! Design: [extraction](/docs/design/extraction.md)
//!
//! - [`transport`] — the control-plane seam to the protocol engine
//!   ([`transport::Connector`], with [`transport::Unattached`] as
//!   the null backend).
//! - [`sessions`] — the session registry.
//! - [`policy`] — routing for incoming engine sessions.
//! - [`monitor`] — frame monitor: decode-to-text, ring buffer, log.
//! - [`services`] — chat, APRS, mail forwarding, mail maintenance.
//! - [`events`] — shared event vocabulary.

pub mod events;
pub mod monitor;
pub mod policy;
pub mod services;
pub mod sessions;
pub mod transport;

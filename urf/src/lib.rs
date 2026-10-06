// SPDX-License-Identifier: ISC

//! urf — what every urf program shares.
//!
//! Layering: [the crate layering](/docs/design/layering.md).
//!
//! - [`types`] — the domain's types.
//! - [`config`] — the station configuration and its KDL parser.
//! - [`circuit`] — a circuit as a program holds it.
//! - [`transport`] — the session interface's terms.
//! - [`session`], [`sessions`] — routing a circuit to a session, and
//!   the table of live sessions.
//! - [`engine`] — the attachment to a packet engine.
//! - [`monitor`] — decoding and keeping monitored frames.
//! - [`tty`] — the terminal line discipline.
//! - [`identity`], [`auth`] — who a caller is, and logging them in.
//! - [`store`] — the SQLite actor every store runs on.
//! - [`serve`], [`tls`] — the TCP accept loop and TLS.
//! - [`telemetry`], [`shutdown`] — tracing and signals.

#![allow(rustdoc::private_intra_doc_links)]

pub mod auth;
pub mod backoff;
pub mod circuit;
pub mod config;
pub mod engine;
pub mod events;
pub mod identity;
pub mod monitor;
pub mod serve;
pub mod session;
pub mod sessions;
pub mod shutdown;
pub mod store;
pub mod telemetry;
pub mod tls;
pub mod transport;
pub mod tty;
pub mod types;

#[cfg(any(test, feature = "test-util"))]
pub mod test_util;

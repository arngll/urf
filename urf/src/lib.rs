// SPDX-License-Identifier: ISC

//! urf — what every urf program shares.
//!
//! Layering: [the crate layering](/docs/design/layering.md).  Its
//! modules form no cycle; from the bottom:
//!
//! - [`types`] — the domain's types.
//! - [`kdl`], [`listen`], [`dial`], [`retry`], [`telemetry`],
//!   [`shutdown`] — KDL helpers, serving and dialling a tonic service,
//!   the wait before trying again, tracing and signals.
//! - [`config`] — the station configuration and its KDL parser.
//! - [`store`] — the SQLite actor every store runs on.
//! - [`identity`], [`auth`] — who a caller is, and logging them in.
//! - [`serve`], [`tls`] — the TCP accept loop and TLS.
//! - [`circuit`] — a circuit as a program holds it.
//! - [`transport`] — the session interface's terms.
//! - [`events`] — shared types for event and monitor subsystems.
//! - [`session`], [`sessions`] — routing a circuit to a session, and
//!   the table of live sessions.
//! - [`monitor`] — decoding and keeping monitored frames.
//! - [`tty`] — the terminal line discipline.

#![allow(rustdoc::private_intra_doc_links)]

pub mod types;

#[cfg(feature = "dial")]
pub mod dial;
#[cfg(feature = "kdl")]
pub mod kdl;
#[cfg(feature = "listen")]
pub mod listen;
#[cfg(feature = "packet-api")]
pub mod packet;
#[cfg(feature = "retry")]
pub mod retry;
#[cfg(feature = "shutdown")]
pub mod shutdown;
#[cfg(feature = "full")]
mod sync;
#[cfg(feature = "telemetry")]
pub mod telemetry;

#[cfg(feature = "full")]
pub mod config;

#[cfg(feature = "full")]
pub mod auth;
#[cfg(feature = "full")]
pub mod identity;
#[cfg(feature = "full")]
pub mod serve;
#[cfg(feature = "full")]
pub mod store;
#[cfg(feature = "full")]
pub mod tls;

#[cfg(feature = "full")]
pub mod circuit;
#[cfg(feature = "full")]
pub mod events;
#[cfg(feature = "full")]
pub mod monitor;
#[cfg(feature = "full")]
pub mod session;
#[cfg(feature = "full")]
pub mod sessions;
#[cfg(feature = "full")]
pub mod transport;
#[cfg(feature = "full")]
pub mod tty;

#[cfg(feature = "full")]
pub mod aprs;
#[cfg(feature = "full")]
pub mod chat;
#[cfg(feature = "full")]
pub mod convers;
#[cfg(feature = "full")]
pub mod mail;
#[cfg(feature = "full")]
pub mod packetd;

#[cfg(feature = "full")]
pub mod station;

#[cfg(all(feature = "full", any(test, feature = "test-util")))]
pub mod test_util;

#[cfg(feature = "fuzz")]
pub mod fuzz;

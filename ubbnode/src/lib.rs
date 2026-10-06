// SPDX-License-Identifier: ISC

//! usrv — the packet-radio session daemon and its applications.
//!
//! Split per `docs/design/session-daemon.md`.  This library backs two
//! binaries: `usrv`, the session daemon (the protocol-engine
//! interface in [`core::transport`] and — from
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
//! - [`core`] — session registry, monitor, service tasks, and the
//!   engine interface.
//! - [`apps`] — the applications: session modes, TTY, node
//!   commands, BBS, and every server front end.
//! - [`telemetry`] — tracing/OTLP initialization shared by the
//!   usrv and noded binaries.

#![allow(rustdoc::private_intra_doc_links)]

pub mod apps;
pub mod chat;
pub use urf::config;
pub mod convers;
pub mod core;
pub use urf::identity;
pub mod mail;
pub mod protocol;
pub use urf::shutdown;
pub mod store;
pub use urf::telemetry;
pub mod types;

#[cfg(test)]
pub(crate) use urf::test_util;

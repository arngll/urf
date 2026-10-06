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

pub mod chat;
pub mod convers;
pub mod mail;
pub mod protocol;
pub mod services;
pub mod store;
pub mod types;
pub mod wiring;

pub(crate) mod bbs;
pub mod command;
pub(crate) mod commands;
pub mod finger;
pub mod forward;
pub mod ftp;
pub mod http;
pub mod imap;
pub mod isp;
pub mod nntp;
pub(crate) mod node;
pub mod pop3;
pub(crate) mod radio;
pub mod relay;
pub(crate) mod rhp;
pub mod router;
pub mod session;
pub mod smtp;
pub(crate) mod ssh;
pub mod upnp;

#[cfg(test)]
pub(crate) mod test_helpers;

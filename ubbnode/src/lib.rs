// SPDX-License-Identifier: ISC

//! ubbnode — the node, BBS, mail and chat application, and every server
//! in front of its stores.
//!
//! It runs on [`urf`], which holds what every urf program shares, and
//! takes its circuits from a packet engine and from the station daemon
//! over the session interface.  Layering:
//! [the crate layering](/docs/design/layering.md).  Its modules form no
//! cycle; from the bottom:
//!
//! - [`types`], [`store`], [`protocol`], [`definitions`] — the node's
//!   own types, its SQLite stores, the ABTP and DIDADIT protocols, and
//!   the command definitions and reader the command language and the
//!   chat engine share.
//! - [`mail`], [`forward`], [`chat`], [`convers`] — the mail engine and
//!   FBB/ABTP forwarding, and the chat and CONVERS engines.
//! - [`session`], [`command`], [`radio`], [`router`] — the session
//!   modes, the command language they read, the bridge from a circuit
//!   to a TTY, and routing an arriving circuit to its service.
//! - [`node`], [`bbs`] — the applications, and [`services`], the
//!   tasks that run alongside them.
//! - [`http`] and the protocol servers — the web UI, SMTP, POP3, IMAP,
//!   NNTP, FTP, finger, the PAT relay, RHP and SFTP.
//! - [`wiring`] — the registry of application modes the servers
//!   share.

#![allow(rustdoc::private_intra_doc_links)]

// The node's own types, its stores, and the ABTP and DIDADIT protocols.
pub mod aprs;
pub(crate) mod definitions;
pub mod protocol;
pub mod store;
pub mod types;

// The engines: mail and its forwarding, chat and CONVERS.
pub mod chat;
pub mod convers;
pub mod forward;
pub mod mail;

// Sessions: the modes, the command language they read, the bridge from a circuit to a TTY, and routing arrivals to a service.
pub mod command;
pub(crate) mod commands;
pub(crate) mod radio;
pub mod router;
pub mod session;

// The applications, and the services that run alongside them.
pub(crate) mod bbs;
pub(crate) mod node;
pub mod services;

// The servers in front of the stores.
pub mod finger;
pub mod ftp;
pub mod http;
pub mod imap;
pub mod isp;
pub mod nntp;
pub mod pop3;
pub mod relay;
pub(crate) mod rhp;
pub mod smtp;
pub(crate) mod ssh;
pub mod upnp;

// The registry of application modes the servers share.
pub mod wiring;

mod sync;

#[cfg(feature = "fuzz")]
pub mod fuzz;

#[cfg(test)]
mod sim_tests;
#[cfg(test)]
pub(crate) mod test_helpers;

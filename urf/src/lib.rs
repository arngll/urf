// SPDX-License-Identifier: ISC

//! urf — what every urf program shares.
//!
//! Layering: [the crate layering](/docs/design/layering.md).  Its
//! modules form no cycle, and this file declares them one level to a
//! group; from the bottom:
//!
//! - [`types`] — the domain's types.
//! - [`kdl`], [`listen`], [`dial`], [`packet`], [`retry`],
//!   [`telemetry`], [`shutdown`] — KDL helpers, serving and dialling a
//!   tonic service, the packet.v1 client, the wait before trying
//!   again, tracing and signals.
//! - [`config`] — the station configuration and its KDL parser.
//! - [`store`], [`identity`], [`auth`], [`tls`], [`serve`] — the
//!   SQLite actor with the message, profile, WP, HADR and MHEARD
//!   stores; who a caller is, and logging them in; TLS and the TCP
//!   accept loop.
//! - [`circuit`], [`transport`], [`events`], [`session`], [`sessions`],
//!   [`monitor`], [`tty`] — a circuit as a program holds it, the
//!   session interface's terms, a frame's direction, routing a circuit
//!   to a session, the table of live sessions, decoding and keeping
//!   monitored frames, and the terminal line discipline.
//! - [`chat`], [`convers`], [`aprs`], [`mail`], [`packetd`] — the chat
//!   and CONVERS wire formats; the client of aprsd; mail delivery and
//!   filters, the BBS, and the FBB, B1/B2, ABTP and DIDADIT protocols;
//!   and the station's attachment to packetd.
//! - [`station`] — the client of the station socket stationd gives
//!   each program it spawns.
//! - `test_util` — fixtures for tests in any crate (feature
//!   `test-util`), and `fuzz` above it, the fuzz targets' entry points
//!   (feature `fuzz`).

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

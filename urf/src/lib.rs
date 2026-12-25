// SPDX-License-Identifier: ISC

//! urf is the library that every urf program shares.
//!
//! Layering: [the crate layering](/docs/design/layering.md).  This
//! file declares the modules in groups:
//!
//! - [`station`], [`port`], [`interface`], [`ax25`], [`netrom`], [`rose`],
//!   [`arngll`], [`ip`], [`arp`], [`time`], [`duration`], [`crypto`],
//!   [`types`]: the domain's types.
//! - [`kdl`], [`listen`], [`dial`], [`transport`], [`packet`],
//!   [`retry`], [`telemetry`], [`shutdown`]: KDL helpers, serving and
//!   dialing a tonic service, the session interface's terms, the
//!   packet.v1 client, the wait before trying again, tracing, and
//!   signals.
//! - [`config`]: the station configuration and its KDL parser.
//! - [`store`]: the SQLite actor and what every store shares, with the
//!   MHEARD store.
//! - [`circuit`], [`session`], [`monitor`]: a program's end of
//!   a circuit, routing a circuit to a session, and showing and keeping
//!   monitored frames.
//! - [`aprs`], [`mail`], [`packetd`]: the client of aprsd; mail
//!   delivery and filters, and the FBB, B1/B2, ABTP and DIDADIT
//!   protocols; and the station's attachment to packetd.
//! - [`stationd`]: the client of the station socket that stationd gives
//!   each program it spawns.
//! - [`service`]: what every service that stationd runs does the same way.
//! - [`calls`]: a service's client's calls, made from a thread of its own.
//! - `fuzz`: the fuzz targets' entry points (feature `fuzz`).

#![allow(rustdoc::private_intra_doc_links)]

pub mod arngll;
pub mod arp;
pub mod ax25;
#[cfg(feature = "full")]
pub mod crypto;
#[cfg(feature = "full")]
pub mod duration;
pub mod interface;
pub mod ip;
pub mod netrom;
pub mod port;
pub mod rose;
pub mod station;
#[cfg(any(feature = "full", feature = "packet-api"))]
pub mod time;
pub mod types;

pub mod codec;
#[cfg(feature = "dial")]
pub mod dial;
#[cfg(feature = "packet-api")]
pub mod handover;
#[cfg(feature = "kdl")]
pub mod kdl;
#[cfg(feature = "listen")]
pub mod listen;
#[cfg(feature = "packet-api")]
pub mod packet;
#[cfg(feature = "port-file")]
pub mod port_file;
#[cfg(feature = "retry")]
pub mod retry;
#[cfg(feature = "shutdown")]
pub mod shutdown;
#[cfg(feature = "full")]
mod sync;
#[cfg(feature = "telemetry")]
pub mod telemetry;
#[cfg(feature = "packet-api")]
pub mod transport;
#[cfg(feature = "packet-api")]
pub mod wire;

#[cfg(feature = "full")]
pub mod config;

#[cfg(feature = "full")]
pub mod store;

#[cfg(feature = "full")]
pub mod calls;

#[cfg(feature = "full")]
pub mod child;
#[cfg(feature = "circuit")]
pub mod circuit;
#[cfg(feature = "full")]
pub mod monitor;
#[cfg(feature = "full")]
pub mod session;

#[cfg(feature = "full")]
pub mod aprs;
#[cfg(feature = "full")]
pub mod mail;
#[cfg(feature = "full")]
pub mod packetd;

#[cfg(feature = "full")]
pub mod stationd;

#[cfg(feature = "full")]
pub mod service;

#[cfg(feature = "fuzz")]
pub mod fuzz;

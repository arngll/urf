// SPDX-License-Identifier: ISC

//! ubbnode — the node and BBS program stationd spawns once per
//! session.
//!
//! stationd starts it with the session on standard input and output,
//! its station socket on descriptor 3 and the caller in the
//! environment ([session-manager](/docs/stationd/design/session-manager.md)
//! 4.2).  It runs that one session in the mode stationd names: node,
//! BBS, chat, CONVERS, ABTP or gateway.  It opens the stores itself;
//! places its calls, takes part on the bus and reaches forwarding and
//! the session table through the station socket; reads the monitor
//! and routing tables from packetd; and exits when the session ends.
//! It runs on [`urf`].  Layering:
//! [the crate layering](/docs/design/layering.md).  Its modules:
//!
//! - [`definitions`] — the command definitions and their reader, which
//!   the command language and chat mode share.
//! - [`command`], [`commands`], [`session`] — the command language,
//!   the node shell's command implementations, and the session and
//!   its modes.
//! - [`node`], [`bbs`] — the node and the BBS.
//! - [`program`], [`wiring`] — the program stationd runs, and the
//!   handles and application modes a session is given.

#![allow(rustdoc::private_intra_doc_links)]

// The node's own types, its stores, and the ABTP and DIDADIT protocols.
pub(crate) mod definitions;

// Sessions: the modes, the command language they read, the bridge from a circuit to a TTY, and routing arrivals to a service.
pub mod command;
pub(crate) mod commands;
pub mod session;

// The applications, and the services that run alongside them.
pub(crate) mod bbs;
pub(crate) mod node;

// The registry of application modes the servers share.
pub mod program;
pub mod wiring;

mod sync;

#[cfg(test)]
pub(crate) mod test_helpers;

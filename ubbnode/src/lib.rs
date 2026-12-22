// SPDX-License-Identifier: ISC

//! ubbnode is the node and BBS program.  stationd starts one process for
//! each session.
//!
//! stationd starts it with the session on standard input and output,
//! its station socket on descriptor 3 and the caller in the
//! environment ([session-manager](/docs/stationd/design/session-manager.md)
//! 4.2).  It runs that one session in the mode stationd names: node,
//! BBS, chat, CONVERS, ABTP or gateway.  It opens the stores itself and
//! reads the monitor and routing tables from packetd.  It uses the
//! station socket to place calls, to take part in the conferences, and
//! to reach forwarding and the session table.  It exits when the session
//! ends.  It is built on [`urf`].  Layering:
//! [the crate layering](/docs/design/layering.md).  Its modules:
//!
//! - [`definitions`] — the command definitions and their reader, which
//!   the command language and chat mode share.
//! - [`command`], [`commands`], [`session`] — the command language,
//!   the node shell's command implementations, and the session and
//!   its modes.
//! - [`node`], [`bbs`] — the node and the BBS.
//! - [`program`], [`wiring`] — the program stationd runs, and the
//!   application modes a session is given.

#![allow(rustdoc::private_intra_doc_links)]

pub(crate) mod definitions;
mod sync;

pub mod command;
pub(crate) mod commands;
pub mod session;

pub(crate) mod bbs;
pub(crate) mod node;

pub mod program;
pub mod wiring;

#[cfg(test)]
pub(crate) mod test_util;

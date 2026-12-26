// SPDX-License-Identifier: ISC

//! ubbnode is the node and BBS program.  stationd starts one process of it
//! for each session, with the station socket on descriptor 3 and the caller
//! in the environment (section 4.2 of
//! [session-manager](/docs/stationd/design/session-manager.md)).  A call off
//! the air is a connection to packetd on standard input; any other session
//! is on standard input and output
//! ([rf-calls](/docs/ubbnode/design/rf-calls.md)).
//!
//! The process runs that one session in the mode that stationd names (node,
//! BBS, chat, CONVERS, ABTP or gateway), and exits when the session ends.
//! It asks userd who the caller is, messagesd for the mail and stationd
//! for the heard list, and reads the monitor and routing tables from
//! packetd, through which it also places calls.  It uses the station
//! socket to find userd, messagesd and packetd, to take part in the
//! conferences, and to reach forwarding.
//!
//! ubbnode is built on [`urf`].  The
//! [layering document](/docs/design/layering.md) says how the crates depend
//! on each other.  The modules here are:
//!
//! - [`definitions`] — the command definitions and their reader, which the
//!   command language, chat mode and CONVERS mode share.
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
pub(crate) mod calls;
pub(crate) mod capture;
pub(crate) mod mail;
pub(crate) mod node;
pub(crate) mod terminal;

pub mod program;
pub(crate) mod wiring;

#[cfg(test)]
mod sim_tests;
#[cfg(test)]
pub(crate) mod test_util;

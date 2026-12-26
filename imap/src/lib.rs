// SPDX-License-Identifier: ISC

//! IMAP4rev1 server for BBS message store access.
//!
//! Provides IMAP access to a user's own area (INBOX) and bulletin categories
//! (`#bbs/<CATEGORY>`).  A client can mark messages read or deleted
//! but cannot add any.  Message UIDs are the store's
//! `message::Number` values.
//!
//! Protocol handling uses the `imap-next` crate; this module provides
//! the application-level session state and message store wiring.

mod mailbox;
mod search;
pub mod server;
mod session;

#[cfg(feature = "fuzz")]
pub mod fuzz;

// SPDX-License-Identifier: ISC

//! IMAP4rev1 server for BBS message store access.
//!
//! Provides IMAP access to personal mail (INBOX) and bulletin categories
//! (`Bulletins/<CATEGORY>`).  A client can mark messages read or deleted
//! but cannot add any.  Message UIDs map directly to the store's
//! `message::Id` values.
//!
//! Protocol handling uses the `imap-next` crate; this module provides
//! the application-level session state and message store wiring.

mod search;
pub mod server;
mod session;

#[cfg(feature = "fuzz")]
pub mod fuzz;

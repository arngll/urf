// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors

//! IMAP4rev1 server for BBS message store access.
//!
//! Provides read-only IMAP access to personal mail (INBOX) and
//! bulletin categories (Bulletins/<CATEGORY>).  Message UIDs map
//! directly to the store's `message::Id` values.
//!
//! Protocol handling uses the `imap-next` crate; this module provides
//! the application-level session state and message store wiring.

pub mod server;
mod session;

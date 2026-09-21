// SPDX-License-Identifier: MIT

//! White Pages (WP) — distributed callsign → home BBS directory.
//!
//! Domain logic (dual-copy update, promotion, broadcast generation) is
//! in [`logic`] as free functions.  The [`wp::Handle`](crate::store::wp::Handle)
//! trait and its SQLite implementation live in `usrv-store`.
//! Data types live in `crate::types::wp`.

pub mod logic;
pub mod message;

pub use logic::validate_wp_call;

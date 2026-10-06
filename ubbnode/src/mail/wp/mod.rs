// SPDX-License-Identifier: ISC

//! White Pages (WP) — distributed callsign → home BBS directory.
//!
//! Domain logic (dual-copy update, promotion, broadcast generation) is
//! in [`logic`] as free functions.  The SQLite store is
//! [`wp::Handle`](crate::store::wp::Handle) in `crate::store`.
//! Data types live in `crate::types::wp`.

pub mod logic;
pub(crate) mod message;

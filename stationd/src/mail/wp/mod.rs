// SPDX-License-Identifier: ISC

//! White Pages (WP): a distributed directory that gives the home BBS of a
//! callsign.
//!
//! Domain logic (dual-copy update, promotion, broadcast generation) is
//! in [`logic`](urf::store::wp::logic) as free functions.  The SQLite store is
//! [`wp::Handle`](urf::store::wp::Handle) in `urf::store`.
//! Data types live in `urf::types::wp`.

pub mod message;

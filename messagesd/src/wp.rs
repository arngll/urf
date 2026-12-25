// SPDX-License-Identifier: ISC

//! White Pages (WP): a distributed directory that gives the home BBS of a
//! callsign.
//!
//! The records are kept by `userd`, which updates and promotes them, and
//! are asked for through [`wp::Handle`](userd_client::wp::Handle).  What a
//! broadcast contains is in [`broadcast`], and a received one is parsed in
//! [`message`].  Data types live in `userd_client::wp`.

pub mod broadcast;
pub mod message;

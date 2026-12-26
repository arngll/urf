// SPDX-License-Identifier: ISC

//! Message store.
//!
//! [`Handle`] is the SQLite-backed implementation, using a channel-based
//! actor on a dedicated OS thread.

pub mod handle;
mod permission;
mod selection;
mod traffic;

pub use handle::{Handle, Lifetimes, Marking};

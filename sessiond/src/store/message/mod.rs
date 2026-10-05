// SPDX-License-Identifier: MIT

//! Message store — the SQLite-backed [`Handle`].
//!
//! [`Handle`] is the SQLite-backed implementation using a
//! channel-based actor on a dedicated OS thread.

/// The most messages any listing hands a protocol at once.
pub(crate) const LIST_LIMIT: usize = 10_000;
pub mod handle;

pub(crate) use handle::Handle;

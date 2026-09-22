// SPDX-License-Identifier: MIT

//! Message store — the SQLite-backed [`Handle`].
//!
//! [`Handle`] is the SQLite-backed implementation using a
//! channel-based actor on a dedicated OS thread.

pub mod handle;

pub(crate) use handle::Handle;

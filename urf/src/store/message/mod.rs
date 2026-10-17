// SPDX-License-Identifier: ISC

//! Message store — the SQLite-backed [`Handle`].
//!
//! [`Handle`] is the SQLite-backed implementation using a
//! channel-based actor on a dedicated OS thread.

/// The most messages any listing hands a protocol at once.
pub const LIST_LIMIT: usize = 10_000;
pub mod handle;
mod selection;

pub use handle::{Category, Found, Handle, Lifetimes, Traffic};
pub use selection::Scope;

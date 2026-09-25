// SPDX-License-Identifier: MIT

//! The synchronization primitives shared state is built from: std's,
//! or loom's when the loom models run (`--cfg ukza_loom`,
//! tools/loom.sh), so that every interleaving of the threads they
//! model is explored.

#[cfg(ukza_loom)]
pub(crate) use loom::sync::{Mutex, MutexGuard, RwLock, atomic::AtomicU64};
#[cfg(not(ukza_loom))]
pub(crate) use std::sync::{Mutex, MutexGuard, RwLock, atomic::AtomicU64};

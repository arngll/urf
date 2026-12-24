// SPDX-License-Identifier: ISC

//! The synchronization primitives shared state is built from: std's,
//! or loom's when the loom models run (`--cfg packetd_loom`,
//! tools/loom.sh), so that every interleaving of the threads they
//! model is explored.

#[cfg(packetd_loom)]
pub(crate) use loom::sync::{
    Mutex, MutexGuard, RwLock,
    atomic::{AtomicBool, AtomicU64},
};
#[cfg(not(packetd_loom))]
pub(crate) use std::sync::{
    Mutex, MutexGuard, RwLock,
    atomic::{AtomicBool, AtomicU64},
};

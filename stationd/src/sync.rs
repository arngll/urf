// SPDX-License-Identifier: ISC

#[cfg(stationd_loom)]
pub(crate) use loom::sync::{Mutex, MutexGuard, atomic::AtomicU64};
#[cfg(not(stationd_loom))]
pub(crate) use std::sync::{Mutex, MutexGuard, atomic::AtomicU64};

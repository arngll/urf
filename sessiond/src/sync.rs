// SPDX-License-Identifier: ISC

#[cfg(sessiond_loom)]
pub(crate) use loom::sync::{Mutex, MutexGuard, atomic::AtomicU64};
#[cfg(not(sessiond_loom))]
pub(crate) use std::sync::{Mutex, MutexGuard, atomic::AtomicU64};

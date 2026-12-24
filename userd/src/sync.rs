// SPDX-License-Identifier: ISC

#[cfg(userd_loom)]
pub(crate) use loom::sync::{Mutex, MutexGuard};
#[cfg(not(userd_loom))]
pub(crate) use std::sync::{Mutex, MutexGuard};

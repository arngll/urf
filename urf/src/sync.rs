// SPDX-License-Identifier: ISC

#[cfg(urf_loom)]
pub(crate) use loom::sync::{Mutex, RwLock};
#[cfg(not(urf_loom))]
pub(crate) use std::sync::{Mutex, RwLock};

// SPDX-License-Identifier: ISC

#[cfg(ubbnode_loom)]
pub(crate) use loom::sync::{Mutex, atomic::AtomicU16};
#[cfg(not(ubbnode_loom))]
pub(crate) use std::sync::{Mutex, atomic::AtomicU16};

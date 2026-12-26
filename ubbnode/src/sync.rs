// SPDX-License-Identifier: ISC

#[cfg(ubbnode_loom)]
pub(crate) use loom::sync::atomic::AtomicU16;
#[cfg(not(ubbnode_loom))]
pub(crate) use std::sync::atomic::AtomicU16;

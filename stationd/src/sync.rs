// SPDX-License-Identifier: ISC

#[cfg(stationd_loom)]
pub(crate) use loom::sync::Mutex;
#[cfg(not(stationd_loom))]
pub(crate) use std::sync::Mutex;

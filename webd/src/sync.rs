// SPDX-License-Identifier: ISC

#[cfg(webd_loom)]
pub(crate) use loom::sync::Mutex;
#[cfg(not(webd_loom))]
pub(crate) use std::sync::Mutex;

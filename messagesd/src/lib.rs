// SPDX-License-Identifier: ISC

pub mod config;
pub mod store;

mod service;

#[cfg(any(test, feature = "test-util"))]
pub mod test_util;

pub use service::router;

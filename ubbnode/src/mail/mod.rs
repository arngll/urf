// SPDX-License-Identifier: ISC

//! Mail system for ubbnode.
//!
//! Provides the BBS engine (session tracking, command dispatch) and mail
//! commands. The message store itself lives in `crate::store`.
//! The BBS interactive UI lives in `crate::bbs`.

pub(crate) mod engine;
pub(crate) mod housekeeping;
pub mod ui_beacon;

pub use engine::ForwardEngine;
pub use housekeeping::HousekeepingConfig;

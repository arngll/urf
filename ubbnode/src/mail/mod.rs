// SPDX-License-Identifier: ISC

//! Mail system for ubbnode.
//!
//! Provides the BBS engine (session tracking, command dispatch) and mail
//! commands. The message store itself lives in `crate::store`.
//! The BBS interactive UI lives in `crate::bbs`.

pub(crate) mod engine;
pub(crate) mod housekeeping;
pub(crate) mod script;
pub mod ui_beacon;

pub use engine::ForwardEngine;
pub(crate) use engine::Rejection;
pub use housekeeping::HousekeepingConfig;
pub(crate) use housekeeping::HousekeepingResult;

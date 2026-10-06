// SPDX-License-Identifier: ISC

//! Mail system for noded.
//!
//! Provides the BBS engine (session tracking, command dispatch) and mail
//! commands. The message store itself lives in `crate::store`.
//! The BBS interactive UI lives in `crate::apps::bbs`.

pub(crate) mod abtp;
pub(crate) mod bbs_config;
pub(crate) mod delivery;
pub(crate) mod engine;
pub mod fbb;
pub(crate) mod filters;
pub use urf::types::ha;
pub(crate) mod housekeeping;
pub(crate) mod r_line;
pub(crate) mod rfc822;
pub(crate) mod routing;
pub(crate) mod script;
pub(crate) mod session;
pub(crate) mod sysop;
pub mod ui_beacon;
pub(crate) mod wire;
pub(crate) mod wp;

pub use bbs_config::BbsConfig;
pub(crate) use delivery::Attachment;
pub(crate) use delivery::Delivery;
pub use engine::ForwardEngine;
pub(crate) use engine::Rejection;
pub use housekeeping::HousekeepingConfig;
pub(crate) use housekeeping::HousekeepingResult;

// SPDX-License-Identifier: MIT

//! Mail system for noded.
//!
//! Provides the BBS engine (session tracking, command dispatch) and mail
//! commands. The message store itself lives in `usrv-store`.
//! The BBS interactive UI lives in `crate::apps::bbs`.

pub(crate) mod abtp;
pub(crate) mod bbs_config;
pub(crate) mod delivery;
pub(crate) mod engine;
pub mod fbb;
pub(crate) mod filters;
pub(crate) mod ha;
pub mod housekeeping;
pub(crate) mod rfc822;
pub(crate) mod routing;
pub(crate) mod script;
pub(crate) mod session;
pub(crate) mod sysop;
pub mod ui_beacon;
pub(crate) mod wire;
pub mod wp;

pub use bbs_config::BbsConfig;
pub use delivery::Attachment;
pub use delivery::Delivery;
pub use engine::ForwardEngine;
pub use engine::Rejection;
pub use housekeeping::HousekeepingConfig;
pub use housekeeping::HousekeepingResult;

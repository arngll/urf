// SPDX-License-Identifier: MIT

//! Mail system for noded.
//!
//! Provides the BBS engine (session tracking, command dispatch) and mail
//! commands. The message store itself lives in `usrv-store`.
//! The BBS interactive UI lives in `crate::apps::bbs`.

pub mod abtp;
pub mod bbs_config;
pub mod engine;
pub mod fbb;
pub mod filters;
pub mod ha;
pub mod housekeeping;
pub mod routing;
pub mod script;
pub mod session;
pub mod sysop;
pub mod ui_beacon;
pub mod wire;
pub mod wp;

pub use crate::types::config::LifetimeOverride;
pub use bbs_config::BbsConfig;
pub use engine::{ForwardEngine, Rejection};
pub use filters::{FilterConfig, FilterResult};
pub use housekeeping::{HousekeepingConfig, HousekeepingResult};
pub use session::AwaitingSid;

// Re-export store types for convenience.
pub use crate::store::StoreError;
pub use crate::types::message::{Attachment, Header as MessageHeader, Status as MessageStatus};

// SPDX-License-Identifier: ISC

//! Mail system for ubbnode.
//!
//! Provides the BBS engine (session tracking, command dispatch) and mail
//! commands. The message store itself lives in `crate::store`.
//! The BBS interactive UI lives in `crate::bbs`.

pub mod abtp;
pub mod bbs;
pub mod bbs_config;
pub mod delivery;
pub mod fbb;
pub mod file;
pub mod filters;
pub mod forward;
pub mod protocol;
pub mod session;
pub mod sysop;

pub use bbs_config::BbsConfig;
pub use delivery::Attachment;
pub use delivery::Delivery;

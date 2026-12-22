// SPDX-License-Identifier: ISC

//! The mail system.
//!
//! Provides the BBS (session tracking, command dispatch) and mail
//! commands.  The message store itself is in `crate::store`, and the
//! interactive BBS interface is in ubbnode's `bbs` module.

pub mod abtp;
pub mod bbs;
pub mod bbs_config;
pub mod delivery;
pub mod didadit;
pub mod fbb;
pub mod file;
pub mod filters;
pub mod forward;
pub mod session;
pub mod sysop;

pub use bbs_config::BbsConfig;
pub use delivery::Attachment;
pub use delivery::Delivery;

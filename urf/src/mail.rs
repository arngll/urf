// SPDX-License-Identifier: ISC

//! The mail system.
//!
//! The message store itself is messagesd's, the BBS (session tracking,
//! command dispatch) is in `messagesd-client`, and the interactive BBS
//! interface is in ubbnode's `bbs` module.

pub mod abtp;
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

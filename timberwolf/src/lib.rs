// SPDX-License-Identifier: ISC

//! The daemon's configuration, as a library.  The daemon uses it to parse
//! its KDL file, and the fuzz target for the configuration uses it to parse
//! arbitrary text.
//!
//! Design: [Fuzz check](/docs/timberwolf/design/fuzz-check.md)

pub mod channel_access;
pub mod config;

// SPDX-License-Identifier: ISC

//! The daemon's configuration as a library: the daemon parses its KDL
//! file with it, and the fuzz gate parses arbitrary text with it.
//!
//! Design: [Fuzz gate](/docs/timberwolf/design/fuzz-gate.md)

pub mod channel_access;
pub mod config;

// SPDX-License-Identifier: ISC

//! APRS: the igate that hears, gates and beacons, sans
//! I/O.
//!
//! The daemon (`src/main.rs`) runs the igate on packetd's session
//! interface; ubbnode reaches the daemon through `ubbnode::aprs::Client`,
//! shaped like the handle the igate's task answers to.

pub mod beacon;
pub mod config;
pub mod dupe;
pub mod error;
pub mod gate;
pub mod gps;
pub mod igate;
pub mod killed;
pub mod message_handler;
pub mod parse;
pub mod station;
pub mod types;
pub mod weather;

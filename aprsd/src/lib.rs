// SPDX-License-Identifier: ISC

//! APRS: the engine that hears, gates and beacons, sans
//! I/O.
//!
//! The daemon (`src/main.rs`) runs the engine on packetd's session
//! interface; ubbnode reaches the daemon through `ubbnode::aprs::Client`,
//! shaped like the handle the engine's task answers to.

pub mod beacon;
pub mod config;
pub mod dupe;
pub mod engine;
pub mod error;
pub mod gate;
pub mod gps;
pub mod killed;
pub mod message_handler;
pub mod parse;
pub mod station;
pub mod types;
pub mod weather;

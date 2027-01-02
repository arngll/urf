// SPDX-License-Identifier: ISC

//! The parts of APRS that do no network I/O: parsing and formatting
//! packets, and the igate that receives, gates and beacons them.
//!
//! The daemon (`src/main.rs`) runs the igate on packetd's session
//! interface.  ubbnode reaches the daemon through `aprsd_client::Client`.

pub mod beacon;
pub mod config;
pub mod dupe;
pub mod error;
pub mod gate;
pub mod gps;
pub mod igate;
pub mod killed;
pub mod messaging;
pub mod parse;
pub mod station;
pub mod types;
pub mod weather;

#[cfg(test)]
mod strategy;

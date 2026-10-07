// SPDX-License-Identifier: ISC

//! APRS: the engine that hears, digipeats, gates and beacons, sans
//! I/O, and what a client of the daemon needs to reach it.
//!
//! The daemon (`src/main.rs`) runs the engine on ukza's session
//! interface; noded reaches the daemon through [`client::Client`],
//! shaped like the handle the engine's task answers to.

pub mod beacon;
pub mod client;
pub mod config;
pub mod digi;
pub mod dupe;
pub mod engine;
pub mod error;
pub mod gate;
pub mod geo;
pub mod gps;
pub mod killed;
pub mod message_handler;
pub mod parse;
pub mod station;
pub mod symbol;
pub mod types;
pub mod weather;
pub mod wire;

pub mod pb {
    #![allow(clippy::result_large_err)]
    tonic::include_proto!("aprs");
}

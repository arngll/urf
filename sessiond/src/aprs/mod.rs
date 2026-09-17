// SPDX-License-Identifier: MIT

//! APRS system for noded.
//!
//! Pure-library APRS implementation: parsing, station tracking,
//! digipeating, messaging, APRS-IS gateway, and beaconing.

pub mod beacon;
pub mod config;
pub mod digi;
pub mod dupe;
pub mod engine;
pub mod error;
pub mod gate;
pub mod geo;
pub mod gps;
pub mod is_client;
pub mod message_handler;
pub mod parse;
pub mod station;
pub mod symbol;
pub mod types;
pub mod weather;

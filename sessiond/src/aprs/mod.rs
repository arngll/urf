// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! APRS system for ubpq.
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

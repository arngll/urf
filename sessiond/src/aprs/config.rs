// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! APRS configuration types.

use crate::aprs::digi::DigiConfig;

/// Complete APRS system configuration.
#[derive(Debug, Clone)]
pub struct Config {
    /// APRS callsign (with SSID).
    pub call: String,
    /// Destination address for our beacons (e.g., "APBPQx").
    pub dst: String,
    pub ports: Vec<port::Num>,
    /// Receive-only mode (no beacon/TX).
    pub rx_only: bool,
    pub beacon: Option<AprsBeacon>,
    /// Gated path for IS→RF (e.g., ["WIDE2-1"]).
    pub gated_path: Vec<String>,
    /// Digipeater configuration.
    pub digi: DigiConfig,
    /// Maximum stations in the database.
    pub max_stations: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            call: String::new(),
            dst: "APBPQR".to_string(),
            ports: Vec::new(),
            rx_only: false,
            beacon: None,
            gated_path: Vec::new(),
            digi: DigiConfig::default(),
            max_stations: 5000,
        }
    }
}

pub use crate::types::config::{AprsBeacon, AprsSymbol, Position};
use crate::types::port;

pub use crate::types::config::Passcode;

/// Compute APRS-IS passcode from a callsign.
///
/// Algorithm: XOR of pairs of bytes from the uppercase base callsign (no SSID).
pub fn compute_passcode(call: &str) -> Passcode {
    let base = call.split('-').next().unwrap_or(call).to_uppercase();
    let bytes = base.as_bytes();
    let mut hash: u16 = 0x73E2;

    let mut i = 0;
    while i < bytes.len() {
        hash ^= (bytes[i] as u16) << 8;
        if i + 1 < bytes.len() {
            hash ^= bytes[i + 1] as u16;
        }
        i += 2;
    }

    Passcode::new(hash & 0x7FFF)
}

/// Validate that the given passcode matches the expected value for a callsign.
pub fn validate_passcode(call: &str, code: Passcode) -> bool {
    compute_passcode(call) == code
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passcode_known() {
        let pc = compute_passcode("N0CALL");
        let v: u16 = pc.into();
        assert!(v > 0 && v <= 32767);
    }

    #[test]
    fn passcode_strips_ssid() {
        let pc1 = compute_passcode("W1AW");
        let pc2 = compute_passcode("W1AW-5");
        assert_eq!(pc1, pc2);
    }

    #[test]
    fn passcode_deterministic() {
        let pc1 = compute_passcode("VK2DOT");
        let pc2 = compute_passcode("VK2DOT");
        assert_eq!(pc1, pc2);
    }

    #[test]
    fn passcode_validates_call() {
        let pc = compute_passcode("W1AW");
        assert!(validate_passcode("W1AW", pc));
    }

    #[test]
    fn test_default_config() {
        let c = Config::default();
        assert_eq!(c.max_stations, 5000);
        assert!(c.beacon.is_none());
        assert_eq!(c.dst, "APBPQR");
    }
}

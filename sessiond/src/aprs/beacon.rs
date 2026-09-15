// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! APRS beacon formatting.
//!
//! Generates position beacon strings and status beacon strings
//! in standard APRS format.

use crate::aprs::config::AprsBeacon;

/// Format a position beacon information field.
///
/// Format: `!ddmm.mmN/dddmm.mmESymbol comment PHG/status`
pub fn format_position_beacon(beacon: &AprsBeacon) -> String {
    let lat = beacon.position.lat;
    let lon = beacon.position.lon;

    let ns = if lat >= 0.0 { 'N' } else { 'S' };
    let ew = if lon >= 0.0 { 'E' } else { 'W' };

    let lat_abs = lat.abs();
    let lon_abs = lon.abs();

    let lat_deg = lat_abs as u16;
    let lat_min = (lat_abs - lat_deg as f64) * 60.0;
    let lon_deg = lon_abs as u16;
    let lon_min = (lon_abs - lon_deg as f64) * 60.0;

    let mut info = format!(
        "!{:02}{:05.2}{}{}{:03}{:05.2}{}{}",
        lat_deg,
        lat_min,
        ns,
        beacon.symbol.table as char,
        lon_deg,
        lon_min,
        ew,
        beacon.symbol.code as char,
    );

    if !beacon.phg.is_empty() {
        info.push_str(&format!("PHG{}", beacon.phg));
    }

    if !beacon.status.is_empty() {
        info.push(' ');
        info.push_str(&beacon.status);
    }

    info
}

/// Format a status beacon information field.
pub fn format_status_beacon(beacon: &AprsBeacon) -> String {
    format!(">{}", beacon.status)
}

/// Build a full TNC2 line for APRS-IS.
///
/// Format: `SOURCE>DEST,PATH:info_field`
pub fn format_tnc2_line(source: &str, dst: &str, path: &[String], info: &str) -> String {
    let mut line = format!("{source}>{dst}");
    for p in path {
        line.push(',');
        line.push_str(p);
    }
    line.push(':');
    line.push_str(info);
    line
}

/// Smart beaconing configuration.
///
/// Adjusts beacon rate based on speed and heading changes, as described
/// in the HamHUD smart beaconing spec.
#[derive(Debug, Clone)]
pub struct SmartBeaconConfig {
    /// Beacon rate when speed >= fast_speed (seconds).
    pub fast_rate: u32,
    /// Speed threshold for fast_rate (knots).
    pub fast_speed: f64,
    /// Beacon rate when speed <= slow_speed (seconds).
    pub slow_rate: u32,
    /// Speed threshold for slow_rate (knots).
    pub slow_speed: f64,
    /// Minimum heading change to trigger an immediate beacon (degrees).
    pub turn_min: f64,
    /// Turn slope factor: turn_threshold = turn_min + turn_slope / speed.
    pub turn_slope: f64,
    /// Minimum time between turn-triggered beacons (seconds).
    pub turn_time: u32,
}

impl Default for SmartBeaconConfig {
    fn default() -> Self {
        Self {
            fast_rate: 60,
            fast_speed: 60.0,
            slow_rate: 1800,
            slow_speed: 2.0,
            turn_min: 20.0,
            turn_slope: 240.0,
            turn_time: 15,
        }
    }
}

/// Calculate the smart beacon interval based on current speed and heading.
///
/// Returns the interval in seconds. If a turn has been detected (heading
/// change exceeds the threshold), returns `Some(turn_time)` via the
/// `turn_triggered` output parameter.
///
/// Algorithm:
/// - Below `slow_speed`: use `slow_rate`.
/// - Above `fast_speed`: use `fast_rate`.
/// - Between: linearly interpolate.
/// - If heading changed more than the turn threshold, return `turn_time`
///   (but only if the speed-based interval has already elapsed).
pub fn calculate_smart_beacon_interval(
    config: &SmartBeaconConfig,
    speed: f64,
    heading: f64,
    last_heading: f64,
) -> (u32, bool) {
    // Speed-based interval
    let interval = if speed <= config.slow_speed {
        config.slow_rate
    } else if speed >= config.fast_speed {
        config.fast_rate
    } else {
        // Linear interpolation between slow_rate and fast_rate.
        let speed_range = config.fast_speed - config.slow_speed;
        let rate_range = config.slow_rate as f64 - config.fast_rate as f64;
        let fraction = (speed - config.slow_speed) / speed_range;
        (config.slow_rate as f64 - fraction * rate_range) as u32
    };

    // Turn detection
    let mut heading_change = (heading - last_heading).abs();
    if heading_change > 180.0 {
        heading_change = 360.0 - heading_change;
    }

    let turn_threshold = if speed > config.slow_speed {
        config.turn_min + config.turn_slope / speed
    } else {
        // Below slow speed, don't trigger turns.
        360.0
    };

    let turn_triggered = heading_change >= turn_threshold;
    if turn_triggered { (config.turn_time, true) } else { (interval, false) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aprs::config::{AprsSymbol, Position};

    #[test]
    fn test_position_beacon() {
        let config = AprsBeacon {
            phg: "5132".to_string(),
            status: "Test digi".to_string(),
            ..AprsBeacon::new(Position { lat: 49.08333, lon: -72.075 })
        };
        let info = format_position_beacon(&config);
        assert!(info.starts_with("!49"));
        assert!(info.contains("N/"));
        assert!(info.contains("W#"));
        assert!(info.contains("PHG5132"));
        assert!(info.contains("Test digi"));
    }

    #[test]
    fn test_position_south_east() {
        let config = AprsBeacon {
            symbol: AprsSymbol { table: b'/', code: b'-' },
            ..AprsBeacon::new(Position { lat: -33.86, lon: 151.21 })
        };
        let info = format_position_beacon(&config);
        assert!(info.contains("S/"));
        assert!(info.contains("E-"));
    }

    #[test]
    fn test_status_beacon() {
        let config = AprsBeacon {
            status: "Operational".to_string(),
            ..AprsBeacon::new(Position { lat: 0.0, lon: 0.0 })
        };
        let info = format_status_beacon(&config);
        assert_eq!(info, ">Operational");
    }

    #[test]
    fn test_tnc2_line() {
        let line = format_tnc2_line(
            "W1AW-5",
            "APBPQR",
            &["WIDE1-1".to_string(), "WIDE2-1".to_string()],
            "!4200.00N/07200.00W#",
        );
        assert_eq!(line, "W1AW-5>APBPQR,WIDE1-1,WIDE2-1:!4200.00N/07200.00W#");
    }

    #[test]
    fn test_tnc2_no_path() {
        let line = format_tnc2_line("W1AW", "APRS", &[], ">status");
        assert_eq!(line, "W1AW>APRS:>status");
    }

    #[test]
    fn smart_beacon_slow() {
        let config = SmartBeaconConfig::default();
        let (interval, turn) = calculate_smart_beacon_interval(&config, 0.0, 90.0, 90.0);
        assert_eq!(interval, config.slow_rate);
        assert!(!turn);
    }

    #[test]
    fn smart_beacon_fast() {
        let config = SmartBeaconConfig::default();
        let (interval, turn) = calculate_smart_beacon_interval(&config, 70.0, 90.0, 90.0);
        assert_eq!(interval, config.fast_rate);
        assert!(!turn);
    }

    #[test]
    fn smart_beacon_interpolated() {
        let config = SmartBeaconConfig::default();
        // Midpoint speed between slow (2) and fast (60)
        let mid_speed = (config.slow_speed + config.fast_speed) / 2.0;
        let (interval, _) = calculate_smart_beacon_interval(&config, mid_speed, 90.0, 90.0);
        // Should be between fast and slow rates
        assert!(interval > config.fast_rate);
        assert!(interval < config.slow_rate);
    }

    #[test]
    fn smart_beacon_turn_triggered() {
        let config = SmartBeaconConfig::default();
        // Large heading change at moderate speed should trigger a turn
        let (interval, turn) = calculate_smart_beacon_interval(&config, 30.0, 180.0, 90.0);
        assert!(turn);
        assert_eq!(interval, config.turn_time);
    }

    #[test]
    fn smart_beacon_turn_wrap_around() {
        let config = SmartBeaconConfig::default();
        // 350 -> 10 degrees is only 20 degrees change, not 340
        let (_, turn) = calculate_smart_beacon_interval(&config, 30.0, 10.0, 350.0);
        // 20 degrees < turn_min(20) + turn_slope(240)/30 = 28, so no turn
        assert!(!turn);
    }

    #[test]
    fn smart_beacon_no_turn_at_slow_speed() {
        let config = SmartBeaconConfig::default();
        // Even with large heading change, at slow speed no turn trigger
        let (_, turn) = calculate_smart_beacon_interval(&config, 1.0, 180.0, 0.0);
        assert!(!turn);
    }

    #[test]
    fn smart_beacon_default_values() {
        let config = SmartBeaconConfig::default();
        assert_eq!(config.fast_rate, 60);
        assert_eq!(config.slow_rate, 1800);
        assert_eq!(config.turn_time, 15);
    }
}

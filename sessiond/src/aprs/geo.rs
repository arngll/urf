// SPDX-License-Identifier: MIT

//! Geographic calculations: distance, bearing, Maidenhead grid locator.
//!
//! Maidenhead conversion delegates to the [`maidenhead`] crate.
//! All public functions use (latitude, longitude) parameter order.

use crate::aprs::types::Position;

const EARTH_RADIUS_KM: f64 = 6371.0;
const KM_PER_MI: f64 = 1.609_344;

/// Calculate great-circle distance between two points in kilometers.
pub fn distance_km(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    haversine(lat1, lon1, lat2, lon2) * EARTH_RADIUS_KM
}

/// Calculate great-circle distance between two points in miles.
pub fn distance_mi(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    distance_km(lat1, lon1, lat2, lon2) / KM_PER_MI
}

/// Haversine formula — returns the central angle in radians.
fn haversine(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let lat1 = lat1.to_radians();
    let lat2 = lat2.to_radians();
    let dlat = (lat2 - lat1) / 2.0;
    let dlon = (lon2.to_radians() - lon1.to_radians()) / 2.0;

    let a = dlat.sin().powi(2) + lat1.cos() * lat2.cos() * dlon.sin().powi(2);
    2.0 * a.sqrt().asin()
}

/// Calculate initial bearing from point 1 to point 2 in degrees (0-360).
pub fn bearing(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let lat1 = lat1.to_radians();
    let lat2 = lat2.to_radians();
    let dlon = (lon2 - lon1).to_radians();

    let x = dlon.sin() * lat2.cos();
    let y = lat1.cos() * lat2.sin() - lat1.sin() * lat2.cos() * dlon.cos();

    let brng = x.atan2(y).to_degrees();
    (brng + 360.0) % 360.0
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Range {
    pub km: f64,
    pub bearing: f64,
}

pub fn range(from: &Position, to: &Position) -> Range {
    Range {
        km: distance_km(from.lat, from.lon, to.lat, to.lon),
        bearing: bearing(from.lat, from.lon, to.lat, to.lon),
    }
}

/// Encode a position as a 6-character Maidenhead grid locator.
///
/// Returns `None` if the position is out of range.
pub fn to_maidenhead(lat: f64, lon: f64) -> Option<String> {
    maidenhead::longlat_to_grid(lon, lat, 6).ok()
}

/// Decode a Maidenhead grid locator (4, 6, 8, or 10 chars) to the center of
/// the grid square as (latitude, longitude).
///
/// Returns `None` if the locator is invalid.
pub fn from_maidenhead(grid: &str) -> Option<(f64, f64)> {
    let (lon, lat) = maidenhead::grid_to_longlat(grid).ok()?;
    Some((lat, lon))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_distance_same_point() {
        let d = distance_km(40.0, -74.0, 40.0, -74.0);
        assert!(d.abs() < 0.001);
    }

    #[test]
    fn test_distance_known() {
        // New York to London ~5570 km
        let d = distance_km(40.7128, -74.0060, 51.5074, -0.1278);
        assert!((d - 5570.0).abs() < 50.0);
    }

    #[test]
    fn test_bearing_north() {
        let b = bearing(0.0, 0.0, 10.0, 0.0);
        assert!((b - 0.0).abs() < 1.0);
    }

    #[test]
    fn test_bearing_east() {
        let b = bearing(0.0, 0.0, 0.0, 10.0);
        assert!((b - 90.0).abs() < 1.0);
    }

    #[test]
    fn test_maidenhead_encode() {
        // Washington DC: 38.9072 N, 77.0369 W -> FM18lw
        assert_eq!(to_maidenhead(42.0, -72.0).as_deref(), Some("FN42aa"));
        let grid = to_maidenhead(38.9072, -77.0369).unwrap();
        assert_eq!(&grid[..4], "FM18");
    }

    #[test]
    fn test_maidenhead_decode_4char() {
        let (lat, lon) = from_maidenhead("FM18").unwrap();
        assert!((lat - 38.5).abs() < 1.0);
        assert!((lon - (-77.0)).abs() < 2.0);
    }

    #[test]
    fn test_maidenhead_roundtrip() {
        let lat = 49.0;
        let lon = -72.0;
        let grid = to_maidenhead(lat, lon).unwrap();
        let (lat2, lon2) = from_maidenhead(&grid).unwrap();
        // Should be close (within subsquare resolution).
        assert!((lat - lat2).abs() < 0.1);
        assert!((lon - lon2).abs() < 0.2);
    }

    #[test]
    fn test_maidenhead_invalid() {
        assert!(from_maidenhead("XX").is_none());
        assert!(to_maidenhead(91.0, 0.0).is_none());
    }

    #[test]
    fn a_range_is_the_distance_and_the_initial_bearing() {
        let hartford = Position::new(41.71, -72.73);
        let phoenix = Position::new(33.42733, -112.129);
        let there = range(&hartford, &phoenix);
        assert_eq!(
            ((there.km * 10.0).round() / 10.0, (there.bearing * 10.0).round() / 10.0),
            (3559.0, 268.1)
        );
    }

    #[test]
    fn test_distance_miles() {
        let d = distance_mi(40.7128, -74.0060, 51.5074, -0.1278);
        assert!((d - 3461.0).abs() < 30.0);
    }
}

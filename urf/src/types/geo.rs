// SPDX-License-Identifier: ISC

//! Positions on the Earth.

use std::fmt;

/// A geographic position in decimal degrees.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Position {
    pub lat: f64,
    pub lon: f64,
    /// Number of ambiguous digits (0–4).
    pub ambiguity: u8,
}

impl Position {
    pub fn new(lat: f64, lon: f64) -> Self {
        Self { lat, lon, ambiguity: 0 }
    }
}

impl fmt::Display for Position {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ns = if self.lat >= 0.0 { 'N' } else { 'S' };
        let ew = if self.lon >= 0.0 { 'E' } else { 'W' };
        write!(f, "{:.4}{} {:.4}{}", self.lat.abs(), ns, self.lon.abs(), ew)
    }
}

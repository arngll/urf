// SPDX-License-Identifier: ISC

//! Positions on the Earth.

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

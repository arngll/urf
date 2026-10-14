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

#[cfg(test)]
mod tests {
    use super::{Ambiguity, Position, TooAmbiguous};

    #[test]
    fn a_position_is_ambiguous_by_0_to_4_digits() {
        for digits in 0..=4u8 {
            assert_eq!(Ambiguity::try_from(u32::from(digits)).map(Ambiguity::digits), Ok(digits));
        }
        assert_eq!(Ambiguity::try_from(0), Ok(Ambiguity::NONE));
        assert_eq!(Ambiguity::try_from(5), Err(TooAmbiguous(5)));
        assert_eq!(TooAmbiguous(5).to_string(), "position ambiguity 5 is over 4");
        assert_eq!(Position::new(42.0, -72.0).ambiguity, Ambiguity::NONE);
    }
}

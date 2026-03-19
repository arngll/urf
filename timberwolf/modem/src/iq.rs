//! Complex I/Q sample type.
//!
//! The fundamental sample type for PSK and other complex-baseband modems.
//! All PSK DSP operates on `IqSample`; conversion to/from real audio
//! happens at the system boundary via the audio crate's I/Q adapter.

use std::ops::{Add, Mul, Sub};

/// A complex baseband sample (in-phase and quadrature).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct IqSample {
    pub i: f32,
    pub q: f32,
}

impl IqSample {
    pub const ZERO: Self = Self { i: 0.0, q: 0.0 };

    pub fn new(i: f32, q: f32) -> Self {
        Self { i, q }
    }

    /// Magnitude squared (avoids sqrt).
    pub fn norm_sq(self) -> f32 {
        self.i * self.i + self.q * self.q
    }

    /// Magnitude.
    pub fn norm(self) -> f32 {
        self.norm_sq().sqrt()
    }

    /// Phase angle in radians.
    pub fn phase(self) -> f32 {
        self.q.atan2(self.i)
    }

    /// Complex conjugate.
    pub fn conj(self) -> Self {
        Self {
            i: self.i,
            q: -self.q,
        }
    }

    /// Rotate by angle (radians).
    pub fn rotate(self, angle: f32) -> Self {
        let (sin, cos) = angle.sin_cos();
        Self {
            i: self.i * cos - self.q * sin,
            q: self.i * sin + self.q * cos,
        }
    }

    /// From polar coordinates.
    pub fn from_polar(magnitude: f32, phase: f32) -> Self {
        let (sin, cos) = phase.sin_cos();
        Self {
            i: magnitude * cos,
            q: magnitude * sin,
        }
    }
}

impl Add for IqSample {
    type Output = Self;
    fn add(self, rhs: Self) -> Self {
        Self {
            i: self.i + rhs.i,
            q: self.q + rhs.q,
        }
    }
}

impl Sub for IqSample {
    type Output = Self;
    fn sub(self, rhs: Self) -> Self {
        Self {
            i: self.i - rhs.i,
            q: self.q - rhs.q,
        }
    }
}

/// Complex multiplication.
impl Mul for IqSample {
    type Output = Self;
    fn mul(self, rhs: Self) -> Self {
        Self {
            i: self.i * rhs.i - self.q * rhs.q,
            q: self.i * rhs.q + self.q * rhs.i,
        }
    }
}

/// Scalar multiplication.
impl Mul<f32> for IqSample {
    type Output = Self;
    fn mul(self, rhs: f32) -> Self {
        Self {
            i: self.i * rhs,
            q: self.q * rhs,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    #[test]
    fn complex_multiply() {
        // (1+j) * (1+j) = 2j
        let a = IqSample::new(1.0, 1.0);
        let result = a * a;
        assert!((result.i - 0.0).abs() < 1e-6, "i={}", result.i);
        assert!((result.q - 2.0).abs() < 1e-6, "q={}", result.q);
    }

    #[test]
    fn rotate_90() {
        let s = IqSample::new(1.0, 0.0);
        let r = s.rotate(PI / 2.0);
        assert!((r.i - 0.0).abs() < 1e-5, "i={}", r.i);
        assert!((r.q - 1.0).abs() < 1e-5, "q={}", r.q);
    }

    #[test]
    fn from_polar_round_trip() {
        let s = IqSample::new(3.0, 4.0);
        let mag = s.norm();
        let phase = s.phase();
        let reconstructed = IqSample::from_polar(mag, phase);
        assert!((reconstructed.i - 3.0).abs() < 1e-5);
        assert!((reconstructed.q - 4.0).abs() < 1e-5);
    }

    #[test]
    fn conjugate_multiply_gives_norm_sq() {
        let s = IqSample::new(3.0, 4.0);
        let result = s * s.conj();
        assert!((result.i - 25.0).abs() < 1e-5);
        assert!((result.q - 0.0).abs() < 1e-5);
    }

    #[test]
    fn norm_of_3_4() {
        let s = IqSample::new(3.0, 4.0);
        assert!((s.norm() - 5.0).abs() < 1e-6);
    }
}

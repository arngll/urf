//! Complex I/Q sample type.
//!
//! Re-exports `num_complex::Complex32` as `Iq` for use throughout the
//! modem.  All PSK DSP operates on `Iq`; conversion to/from real audio
//! happens at the system boundary via the audio crate's I/Q adapter.
//!
//! Using `num-complex` gives us the standard Rust complex type with full
//! arithmetic, interop with `rustfft`, and a well-tested implementation.

/// Complex baseband sample: `re` = in-phase (I), `im` = quadrature (Q).
pub type Iq = num_complex::Complex32;

/// Convenience constructor: `iq(i, q)` instead of `Complex32::new(i, q)`.
pub fn iq(i: f32, q: f32) -> Iq {
    Iq::new(i, q)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    #[test]
    fn complex_multiply() {
        // (1+j) * (1+j) = 2j
        let a = iq(1.0, 1.0);
        let result = a * a;
        assert!((result.re - 0.0).abs() < 1e-6, "re={}", result.re);
        assert!((result.im - 2.0).abs() < 1e-6, "im={}", result.im);
    }

    #[test]
    fn rotate_90() {
        let s = iq(1.0, 0.0);
        // Multiply by e^{jπ/2} = j
        let rot = iq(0.0, 1.0);
        let r = s * rot;
        assert!((r.re - 0.0).abs() < 1e-5, "re={}", r.re);
        assert!((r.im - 1.0).abs() < 1e-5, "im={}", r.im);
    }

    #[test]
    fn from_polar_round_trip() {
        let s = iq(3.0, 4.0);
        let mag = s.norm();
        let phase = s.arg();
        let reconstructed = Iq::from_polar(mag, phase);
        assert!((reconstructed.re - 3.0).abs() < 1e-5);
        assert!((reconstructed.im - 4.0).abs() < 1e-5);
    }

    #[test]
    fn conjugate_multiply_gives_norm_sq() {
        let s = iq(3.0, 4.0);
        let result = s * s.conj();
        assert!((result.re - 25.0).abs() < 1e-5);
        assert!((result.im - 0.0).abs() < 1e-5);
    }

    #[test]
    fn norm_of_3_4() {
        let s = iq(3.0, 4.0);
        assert!((s.norm() - 5.0).abs() < 1e-6);
    }

    #[test]
    fn scalar_multiply() {
        let s = iq(2.0, 3.0) * 2.0;
        assert_eq!(s, iq(4.0, 6.0));
    }

    #[test]
    fn zero() {
        assert_eq!(Iq::default(), iq(0.0, 0.0));
    }

    #[test]
    fn nco_rotation() {
        // Simulate NCO: rotate by π/4 increments.
        let mut acc = iq(1.0, 0.0);
        let step = Iq::from_polar(1.0, PI / 4.0);
        for _ in 0..4 {
            acc = acc * step;
        }
        // After 4 steps of π/4, should be at π (i.e., -1 + 0j).
        assert!((acc.re - (-1.0)).abs() < 1e-4, "re={}", acc.re);
        assert!(acc.im.abs() < 1e-4, "im={}", acc.im);
    }
}

//! SIMD-accelerated primitives shared across demodulators.
//!
//! Uses `pulp` for portable runtime SIMD dispatch — the same binary
//! auto-detects AVX2+FMA on x86, NEON on ARM, scalar fallback elsewhere.

use pulp::Arch;

/// Compute dot product of two f32 slices.
///
/// Uses the best available SIMD instructions (detected at runtime).
pub(crate) fn dot_product(a: &[f32], b: &[f32]) -> f32 {
    let arch = Arch::new();
    arch.dispatch(DotProduct { a, b })
}

struct DotProduct<'a> {
    a: &'a [f32],
    b: &'a [f32],
}

impl pulp::WithSimd for DotProduct<'_> {
    type Output = f32;

    fn with_simd<S: pulp::Simd>(self, simd: S) -> f32 {
        let (a_head, a_tail) = S::as_simd_f32s(self.a);
        let (b_head, b_tail) = S::as_simd_f32s(self.b);

        let mut acc = simd.splat_f32s(0.0);
        for (&a, &b) in a_head.iter().zip(b_head) {
            acc = simd.mul_add_f32s(a, b, acc);
        }

        let mut sum = simd.reduce_sum_f32s(acc);

        for (&a, &b) in a_tail.iter().zip(b_tail) {
            sum += a * b;
        }

        sum
    }
}

#[cfg(test)]
mod properties {
    use proptest::prelude::*;

    use super::*;
    use crate::strategy::{self, gamma, samples};

    fn pairs() -> impl Strategy<Value = (Vec<f32>, Vec<f32>)> {
        (0usize..=300).prop_flat_map(|n| (samples(n), samples(n)))
    }

    fn exact(a: &[f32], b: &[f32]) -> (f64, f64) {
        a.iter()
            .zip(b)
            .map(|(&a, &b)| f64::from(a) * f64::from(b))
            .fold((0.0, 0.0), |(sum, magnitude), product| {
                (sum + product, magnitude + product.abs())
            })
    }

    #[test]
    fn an_empty_product_is_zero_and_one_pair_is_its_product() {
        assert_eq!(dot_product(&[], &[]), 0.0);
        assert_eq!(dot_product(&[0.75], &[-0.5]), -0.375);
        let mut a = [0.0f32; 37];
        let mut b = [0.0f32; 37];
        a[35] = 0.3;
        b[35] = 0.7;
        assert_eq!(dot_product(&a, &b), 0.3f32 * 0.7f32);
    }

    proptest! {
        #![proptest_config(strategy::config())]

        #[test]
        fn the_dispatched_product_is_within_gamma_n_of_the_exact_sum((a, b) in pairs()) {
            let (sum, magnitude) = exact(&a, &b);
            let error = (f64::from(dot_product(&a, &b)) - sum).abs();
            prop_assert!(error <= gamma(a.len()) * magnitude,
                "error {error} over bound {}", gamma(a.len()) * magnitude);
        }

        #[test]
        fn the_scalar_product_is_within_gamma_n_of_the_exact_sum((a, b) in pairs()) {
            let (sum, magnitude) = exact(&a, &b);
            let scalar = pulp::WithSimd::with_simd(DotProduct { a: &a, b: &b }, pulp::Scalar);
            let error = (f64::from(scalar) - sum).abs();
            prop_assert!(error <= gamma(a.len()) * magnitude,
                "error {error} over bound {}", gamma(a.len()) * magnitude);
        }
    }
}

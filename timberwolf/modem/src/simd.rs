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

// SPDX-License-Identifier: ISC

//! The shared configuration, inputs and f64 references of the DSP
//! property tests.
//!
//! Every property runs `CASES` cases from the fixed seed `SEED`, so a run
//! is repeatable.  The references compute in f64 from the textbook
//! definitions, never through the code under test.
//!
//! Design: [DSP properties](../../docs/design/dsp-properties.md)

use proptest::collection::SizeRange;
use proptest::prelude::*;
use proptest::test_runner::{Config, RngSeed};

/// Proptest's case count for every DSP property.
pub(crate) const CASES: u32 = 256;

/// The seed every DSP property draws its cases from.
pub(crate) const SEED: u64 = 0x7477_6473_7031;

/// The configuration every DSP property runs under.
pub(crate) fn config() -> Config {
    Config {
        cases: CASES,
        rng_seed: RngSeed::Fixed(SEED),
        ..Config::default()
    }
}

/// Samples in [-1, 1], as audio arrives normalized.
pub(crate) fn samples(len: impl Into<SizeRange>) -> impl Strategy<Value = Vec<f32>> {
    prop::collection::vec(-1.0f32..=1.0, len)
}

/// The unit roundoff of f32, 2^-24.
pub(crate) const UNIT_ROUNDOFF: f64 = f32::EPSILON as f64 / 2.0;

/// Higham's γ_n = n·u / (1 - n·u): a sum of n rounded f32 products is
/// within γ_n·Σ|a_i b_i| of the exact sum, in any order of summation.
pub(crate) fn gamma(n: usize) -> f64 {
    let nu = n as f64 * UNIT_ROUNDOFF;
    nu / (1.0 - nu)
}

/// The FIR filter y[n] = Σ_k h[k]·x[n-k], starting from rest.
pub(crate) fn convolve(h: &[f64], x: &[f32]) -> Vec<f64> {
    (0..x.len())
        .map(|n| {
            h.iter()
                .take(n + 1)
                .enumerate()
                .map(|(k, &tap)| tap * f64::from(x[n - k]))
                .sum()
        })
        .collect()
}

/// The magnitude bound Σ_k |h[k]|·|x[n-k]| of each output of `convolve`.
pub(crate) fn convolve_magnitude(h: &[f64], x: &[f32]) -> Vec<f64> {
    let magnitudes: Vec<f64> = h.iter().map(|tap| tap.abs()).collect();
    let rectified: Vec<f32> = x.iter().map(|sample| sample.abs()).collect();
    convolve(&magnitudes, &rectified)
}

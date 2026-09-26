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

/// The configuration every DSP property runs under.  A fixed seed
/// reproduces a failure without a regression file, so none is written.
pub(crate) fn config() -> Config {
    Config {
        cases: CASES,
        rng_seed: RngSeed::Fixed(SEED),
        failure_persistence: None,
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

/// Two input sequences of one length.
pub(crate) fn sample_pair(
    len: impl Into<SizeRange>,
) -> impl Strategy<Value = (Vec<f32>, Vec<f32>)> {
    prop::collection::vec((-1.0f32..=1.0, -1.0f32..=1.0), len)
        .prop_map(|pairs| pairs.into_iter().unzip())
}

/// The largest difference between a filter's response to a·x + b·z and
/// a·(its response to x) + b·(its response to z).
pub(crate) fn superposition_error(
    run: impl Fn(&[f32]) -> Vec<f32>,
    (x, z): (&[f32], &[f32]),
    (a, b): (f32, f32),
) -> f64 {
    let combined: Vec<f32> = x.iter().zip(z).map(|(&x, &z)| a * x + b * z).collect();
    let superposed = run(x)
        .into_iter()
        .zip(run(z))
        .map(|(x, z)| f64::from(a) * f64::from(x) + f64::from(b) * f64::from(z));
    largest_difference(run(&combined).into_iter().map(f64::from), superposed)
}

/// The largest difference between a filter's response to x delayed by d
/// samples and its response to x, delayed by d samples.
pub(crate) fn shift_error(run: impl Fn(&[f32]) -> Vec<f32>, x: &[f32], d: usize) -> f64 {
    let mut delayed = vec![0.0; d];
    delayed.extend_from_slice(x);
    let expected = std::iter::repeat_n(0.0, d).chain(run(x).into_iter().map(f64::from));
    largest_difference(run(&delayed).into_iter().map(f64::from), expected)
}

/// The largest difference between two sequences, pairwise.
pub(crate) fn largest_difference(
    a: impl IntoIterator<Item = f64>,
    b: impl IntoIterator<Item = f64>,
) -> f64 {
    a.into_iter()
        .zip(b)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f64::max)
}

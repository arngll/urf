// SPDX-License-Identifier: ISC

//! The shared configuration, inputs and f64 references of the DSP
//! property tests.
//!
//! Every property runs `CASES` cases from the fixed seed `SEED`, so a run
//! is repeatable.  The references compute in f64 from the textbook
//! definitions, never through the code under test.
//!
//! Design: [DSP properties](/docs/timberwolf/design/dsp-properties.md)

use proptest::collection::SizeRange;
use proptest::prelude::*;
use proptest::test_runner::{Config, RngSeed};

/// The number of cases that proptest runs for each DSP property.
pub(crate) const CASES: u32 = 256;

/// The seed from which the cases of every DSP property are generated.
pub(crate) const SEED: u64 = 0x7477_6473_7031;

/// The proptest configuration of every DSP property.  The fixed seed makes
/// a failure reproducible without a regression file, so none is written.
pub(crate) fn config() -> Config {
    Config {
        cases: CASES,
        rng_seed: RngSeed::Fixed(SEED),
        failure_persistence: None,
        ..Config::default()
    }
}

/// Generates samples in [-1, 1], the range of normalized audio.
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
        .map(|n| h.iter().take(n + 1).enumerate().map(|(k, &tap)| tap * f64::from(x[n - k])).sum())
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
    a.into_iter().zip(b).map(|(a, b)| (a - b).abs()).fold(0.0, f64::max)
}

/// Generates a symbol stream that a clock can be recovered from.  It has
/// `preamble` alternating symbols, starting with a one, and then data with
/// no run longer than `longest_run`.
pub(crate) fn clocked_bits(
    preamble: usize,
    longest_run: usize,
    len: impl Into<SizeRange>,
) -> impl Strategy<Value = Vec<bool>> {
    prop::collection::vec(any::<bool>(), len).prop_map(move |data| {
        let mut bits: Vec<bool> = (0..preamble).map(|i| i % 2 == 0).collect();
        let mut run = 1;
        for bit in data {
            let last = bits.last().copied().unwrap_or(false);
            let bit = if run == longest_run { !last } else { bit };
            run = if bit == last { run + 1 } else { 1 };
            bits.push(bit);
        }
        bits
    })
}

/// The symbol timing of a stream.  `phase` is the offset of the start, in
/// symbols, and `rate_error` is the relative error in the length of each
/// symbol.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Clock {
    pub(crate) samples_per_symbol: f64,
    pub(crate) phase: f64,
    pub(crate) rate_error: f64,
}

impl Clock {
    /// Returns the samples of `levels` shaped by raised-cosine pulses with
    /// a roll-off of `rolloff`.  Each pulse is centered on its symbol and
    /// cut off eight symbols to either side.  This is the signal that a
    /// timing loop receives from a matched filter.
    pub(crate) fn raised_cosine(self, levels: &[f32], rolloff: f64) -> Vec<f32> {
        let period = self.samples_per_symbol * (1.0 + self.rate_error);
        (0..)
            .map(|n| (f64::from(n) + self.phase * period) / period)
            .take_while(|&t| t < levels.len() as f64)
            .map(|t| {
                let nearest = t as isize;
                (nearest - 8..=nearest + 8)
                    .filter_map(|k| {
                        usize::try_from(k).ok().and_then(|k| levels.get(k).map(|&a| (k, a)))
                    })
                    .map(|(k, a)| f64::from(a) * raised_cosine_pulse(t - k as f64 - 0.5, rolloff))
                    .sum::<f64>() as f32
            })
            .collect()
    }
}

/// The raised-cosine pulse at t symbols from its center, in f64.
fn raised_cosine_pulse(t: f64, rolloff: f64) -> f64 {
    use std::f64::consts::PI;
    let sinc = if t == 0.0 { 1.0 } else { (PI * t).sin() / (PI * t) };
    let edge = 2.0 * rolloff * t;
    if (edge.abs() - 1.0).abs() < 1e-9 {
        PI / 4.0 * sinc
    } else {
        sinc * (PI * rolloff * t).cos() / (1.0 - edge * edge)
    }
}

/// Checks that `recovered` matches `sent` from symbol `lock` on, under a
/// single alignment j, so that recovered[i] = sent[i + j].  The alignment
/// is found from the 32 symbols that start at `lock`.  The match must
/// continue until `TAIL` symbols before the end of `sent`, because a
/// demodulator's delay holds the last symbols back.
pub(crate) fn locked<T: PartialEq>(recovered: &[T], sent: &[T], lock: usize) -> Result<(), String> {
    const WINDOW: usize = 32;
    const TAIL: isize = 8;
    let agrees = |i: usize, j: isize| {
        usize::try_from(i as isize + j)
            .ok()
            .and_then(|k| sent.get(k))
            .is_some_and(|symbol| recovered.get(i) == Some(symbol))
    };
    let j = (0..=8isize)
        .flat_map(|m| [m, -m])
        .find(|&j| (lock..lock + WINDOW).all(|i| agrees(i, j)))
        .ok_or_else(|| format!("no alignment of the {WINDOW} symbols from {lock}"))?;
    let last = usize::try_from(sent.len() as isize - TAIL - j).unwrap_or(0);
    match (lock..last).find(|&i| !agrees(i, j)) {
        Some(i) if i >= recovered.len() => Err(format!("{i} symbols recovered of {last}")),
        Some(i) => Err(format!("aligned at {j}, first disagreement at symbol {i} of {last}")),
        None => Ok(()),
    }
}

pub(crate) fn hamming_sinc(len: usize, band: (f64, f64), sample_rate: f64) -> Vec<f64> {
    use std::f64::consts::PI;
    let sinc = |x: f64| {
        if x == 0.0 { 1.0 } else { (PI * x).sin() / (PI * x) }
    };
    let nyquist = sample_rate / 2.0;
    let (low, high) = (band.0 / nyquist, band.1 / nyquist);
    let middle = (len as f64 - 1.0) / 2.0;
    let window = |k: usize| {
        if len == 1 { 1.0 } else { 0.54 - 0.46 * (2.0 * PI * k as f64 / (len as f64 - 1.0)).cos() }
    };
    let taps: Vec<f64> = (0..len)
        .map(|k| {
            let m = k as f64 - middle;
            (high * sinc(high * m) - low * sinc(low * m)) * window(k)
        })
        .collect();
    let center = (low + high) / 2.0;
    let gain: f64 = taps
        .iter()
        .enumerate()
        .map(|(k, tap)| {
            tap * (PI * (k as f64 - middle) * if low == 0.0 { 0.0 } else { center }).cos()
        })
        .sum();
    taps.iter().map(|tap| tap / gain).collect()
}

pub(crate) fn tone(
    frequency: f32,
    sample_rate: f32,
    amplitude: f32,
    phase: f32,
    n: usize,
) -> Vec<f32> {
    (0..n)
        .map(|t| {
            amplitude
                * (2.0 * std::f32::consts::PI * frequency * t as f32 / sample_rate + phase).sin()
        })
        .collect()
}

pub(crate) fn sine(frequency: f32, sample_rate: f32, n: usize) -> Vec<f32> {
    tone(frequency, sample_rate, 1.0, 0.0, n)
}

pub(crate) fn descramble_nrzi(symbols: &[bool]) -> Vec<bool> {
    let mut nrzi = crate::nrzi::NrziDecoder::new();
    let mut descrambler = crate::g3ruh::descrambler::G3ruhDescrambler::new();
    symbols
        .iter()
        .map(|&s| {
            let descrambled = descrambler.descramble_bit(s);
            nrzi.decode(descrambled)
        })
        .collect()
}

// SPDX-License-Identifier: ISC

use rand_chacha::{
    ChaCha8Rng,
    rand_core::{RngCore, SeedableRng},
};
use rand_distr::{Distribution, StandardNormal};
use rustfft::FftPlanner;
use twmodem::iq::Iq;

pub(crate) fn phases(seed: u64, count: usize) -> Vec<f64> {
    let mut rng = ChaCha8Rng::seed_from_u64(seed);
    rng.set_stream(1);
    (0..count)
        .map(|_| (rng.next_u64() >> 11) as f64 / (1u64 << 53) as f64 * std::f64::consts::TAU)
        .collect()
}

pub(crate) fn turn(samples: &[Iq], phase: f64) -> Vec<Iq> {
    let by = Iq::from_polar(1.0, phase as f32);
    samples.iter().map(|sample| sample * by).collect()
}

pub(crate) fn frequency(samples: &[Iq], hz: f64, sample_rate: f64) -> Vec<Iq> {
    let step = std::f64::consts::TAU * hz / sample_rate;
    samples
        .iter()
        .enumerate()
        .map(|(index, sample)| {
            let (im, re) = (step * index as f64).sin_cos();
            sample * Iq::new(re as f32, im as f32)
        })
        .collect()
}

pub(crate) fn analytic(samples: &[f32]) -> Vec<Iq> {
    let mut spectrum: Vec<_> = samples.iter().map(|&re| Iq::new(re, 0.0)).collect();
    if samples.is_empty() {
        return spectrum;
    }
    let len = samples.len();
    let mut planner = FftPlanner::new();
    planner.plan_fft_forward(len).process(&mut spectrum);
    for (index, sample) in spectrum.iter_mut().enumerate().skip(1) {
        if index < len.div_ceil(2) {
            *sample *= 2.0;
        } else if index > len / 2 {
            *sample = Iq::new(0.0, 0.0);
        }
    }
    planner.plan_fft_inverse(len).process(&mut spectrum);
    spectrum.iter_mut().for_each(|sample| *sample /= len as f32);
    spectrum
}

pub(crate) fn drift(samples: &[Iq], ppm: f64) -> Vec<Iq> {
    if samples.is_empty() || ppm == 0.0 {
        return samples.to_vec();
    }
    let ratio = 1.0 + ppm / 1_000_000.0;
    let last = samples.len() - 1;
    let count = (last as f64 / ratio).floor() as usize + 1;
    (0..count)
        .map(|index| {
            let position = index as f64 * ratio;
            let start = (position.floor() as usize).min(last);
            let end = (start + 1).min(last);
            samples[start] + (samples[end] - samples[start]) * (position.fract() as f32)
        })
        .collect()
}

pub(crate) fn deemphasis(samples: &[Iq], pole: f64) -> Vec<Iq> {
    let mut previous = Iq::new(0.0, 0.0);
    samples
        .iter()
        .map(|sample| {
            previous = sample * (1.0 - pole) as f32 + previous * pole as f32;
            previous
        })
        .collect()
}

pub(crate) fn noise(samples: &[Iq], snr_db: f64, complex: bool, seed: u64) -> Vec<Iq> {
    if samples.is_empty() {
        return Vec::new();
    }
    let power = samples.iter().map(|s| f64::from(s.norm_sqr())).sum::<f64>() / samples.len() as f64;
    let components = if complex { 2.0 } else { 1.0 };
    let sigma = (power / (10.0_f64.powf(snr_db / 10.0) * components)).sqrt() as f32;
    let mut rng = ChaCha8Rng::seed_from_u64(seed);
    samples
        .iter()
        .map(|sample| {
            let re: f32 = StandardNormal.sample(&mut rng);
            let im: f32 = if complex {
                StandardNormal.sample(&mut rng)
            } else {
                0.0
            };
            sample + Iq::new(re, im) * sigma
        })
        .collect()
}

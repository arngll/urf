// SPDX-License-Identifier: ISC

use std::f64::consts::PI;
use std::num::NonZeroUsize;

use num_traits::Float;

use crate::delay_line::DelayLine;
use crate::simd::dot_product;

#[derive(Clone, Copy)]
pub(crate) enum Window {
    Hamming,
    Blackman,
}

impl Window {
    fn at(self, k: usize, len: usize) -> f64 {
        if len == 1 {
            return 1.0;
        }
        let phase = 2.0 * PI * k as f64 / (len as f64 - 1.0);
        match self {
            Self::Hamming => 0.54 - 0.46 * phase.cos(),
            Self::Blackman => 0.42 - 0.5 * phase.cos() + 0.08 * (2.0 * phase).cos(),
        }
    }
}

pub(crate) fn lowpass(
    len: NonZeroUsize,
    cutoff_hz: f32,
    sample_rate: f32,
    window: Window,
) -> Vec<f32> {
    windowed_sinc(len, 0.0, cutoff_hz, sample_rate, window)
}

pub(crate) fn bandpass(
    len: NonZeroUsize,
    low_hz: f32,
    high_hz: f32,
    sample_rate: f32,
    window: Window,
) -> Vec<f32> {
    windowed_sinc(len, low_hz, high_hz, sample_rate, window)
}

fn windowed_sinc(
    len: NonZeroUsize,
    low_hz: f32,
    high_hz: f32,
    sample_rate: f32,
    window: Window,
) -> Vec<f32> {
    let len = len.get();
    let nyquist = f64::from(sample_rate) / 2.0;
    let (low, high) = (f64::from(low_hz) / nyquist, f64::from(high_hz) / nyquist);
    let middle = (len as f64 - 1.0) / 2.0;
    let taps: Vec<f64> = (0..len)
        .map(|k| {
            let m = k as f64 - middle;
            (high * sinc(high * m) - low * sinc(low * m)) * window.at(k, len)
        })
        .collect();
    let center = if low == 0.0 { 0.0 } else { (low + high) / 2.0 };
    let gain: f64 = taps
        .iter()
        .enumerate()
        .map(|(k, tap)| tap * (PI * (k as f64 - middle) * center).cos())
        .sum();
    taps.iter().map(|tap| (tap / gain) as f32).collect()
}

fn sinc(x: f64) -> f64 {
    if x == 0.0 { 1.0 } else { (PI * x).sin() / (PI * x) }
}

/// Root raised cosine (RRC) FIR filter.
///
/// Used as a matched filter in G3RUH 9600 baud demodulation and as a
/// pulse-shaping filter on the TX side. When an RRC filter is applied
/// at both transmitter and receiver, the combined response is a raised
/// cosine — which satisfies the Nyquist ISI criterion (zero inter-symbol
/// interference at the sampling instants).
///
/// Coefficients are computed analytically at construction time from the
/// roll-off factor (alpha), baud rate, sample rate, and number of taps.
///
/// Compute RRC filter coefficients using the analytical formula.
///
/// The impulse response of a root raised cosine filter is:
///
/// h(t) = (sin(pi*t/T*(1-alpha)) + 4*alpha*t/T*cos(pi*t/T*(1+alpha)))
///        / (pi*t/T * (1 - (4*alpha*t/T)^2))
///
/// with special cases at t=0 and t=+/-T/(4*alpha).
pub fn rrc(alpha: f32, baud_rate: f32, sample_rate: f32, num_taps: usize) -> Vec<f32> {
    let samples_per_symbol = sample_rate / baud_rate;
    let center = (num_taps - 1) as f32 / 2.0;

    let mut coeffs: Vec<f32> = (0..num_taps)
        .map(|i| {
            let t_norm = (i as f32 - center) / samples_per_symbol;
            rrc_sample(t_norm, alpha)
        })
        .collect();

    // Normalize so the filter has unity energy (sum of squares = 1).
    let energy: f32 = coeffs.iter().map(|&c| c * c).sum();
    if energy > 0.0 {
        let norm = 1.0 / energy.sqrt();
        for c in &mut coeffs {
            *c *= norm;
        }
    }

    coeffs
}

/// Evaluate the RRC impulse response at normalized time t (in symbol periods).
fn rrc_sample(t: f32, alpha: f32) -> f32 {
    use std::f32::consts::PI;

    // Special case: t = 0.
    if t.abs() < 1e-7 {
        return 1.0 - alpha + 4.0 * alpha / PI;
    }

    // Special case: t = +/- 1/(4*alpha), where denominator goes to zero.
    if alpha > 0.0 {
        let critical = 1.0 / (4.0 * alpha);
        if (t.abs() - critical).abs() < 1e-7 {
            let sqrt2 = std::f32::consts::SQRT_2;
            return alpha / sqrt2
                * ((1.0 + 2.0 / PI) * (PI / (4.0 * alpha)).sin()
                    + (1.0 - 2.0 / PI) * (PI / (4.0 * alpha)).cos());
        }
    }

    // General case.
    let pi_t = PI * t;
    let four_alpha_t = 4.0 * alpha * t;

    let numerator = (pi_t * (1.0 - alpha)).sin() + four_alpha_t * (pi_t * (1.0 + alpha)).cos();
    let denominator = pi_t * (1.0 - four_alpha_t * four_alpha_t);

    numerator / denominator
}

pub struct Fir {
    reversed: Vec<f32>,
    delay: DelayLine,
}

impl Fir {
    pub fn new(taps: &[f32]) -> Self {
        let len = NonZeroUsize::new(taps.len()).expect("a filter has a tap");
        Self { reversed: taps.iter().rev().copied().collect(), delay: DelayLine::new(len) }
    }

    pub fn push(&mut self, sample: f32) {
        self.delay.push(sample);
    }

    pub fn output(&self) -> f32 {
        let (head, tail) = self.delay.oldest_first();
        let (first, second) = self.reversed.split_at(head.len());
        dot_product(head, first) + dot_product(tail, second)
    }

    pub fn process(&mut self, sample: f32) -> f32 {
        self.push(sample);
        self.output()
    }
}

pub struct Envelope<T> {
    pub attack: T,
    pub release: T,
    pub level: T,
}

impl<T: Float> Envelope<T> {
    pub fn push(&mut self, sample: T) -> T {
        let magnitude = sample.abs();
        let coefficient = if magnitude > self.level { self.attack } else { self.release };
        self.level = self.level + coefficient * (magnitude - self.level);
        self.level
    }
}

#[cfg(test)]
mod tests;

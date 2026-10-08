// SPDX-License-Identifier: ISC

use std::f64::consts::PI;
use std::num::NonZeroUsize;

use crate::delay_line::DelayLine;
use crate::simd::dot_product;

pub(crate) fn lowpass(len: NonZeroUsize, cutoff_hz: f32, sample_rate: f32) -> Vec<f32> {
    hamming_sinc(len, 0.0, cutoff_hz, sample_rate)
}

pub(crate) fn bandpass(len: NonZeroUsize, low_hz: f32, high_hz: f32, sample_rate: f32) -> Vec<f32> {
    hamming_sinc(len, low_hz, high_hz, sample_rate)
}

fn hamming_sinc(len: NonZeroUsize, low_hz: f32, high_hz: f32, sample_rate: f32) -> Vec<f32> {
    let len = len.get();
    let nyquist = f64::from(sample_rate) / 2.0;
    let (low, high) = (f64::from(low_hz) / nyquist, f64::from(high_hz) / nyquist);
    let middle = (len as f64 - 1.0) / 2.0;
    let taps: Vec<f64> = (0..len)
        .map(|k| {
            let m = k as f64 - middle;
            (high * sinc(high * m) - low * sinc(low * m)) * hamming(k, len)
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
    if x == 0.0 {
        1.0
    } else {
        (PI * x).sin() / (PI * x)
    }
}

fn hamming(k: usize, len: usize) -> f64 {
    if len == 1 {
        1.0
    } else {
        0.54 - 0.46 * (2.0 * PI * k as f64 / (len as f64 - 1.0)).cos()
    }
}

pub(crate) struct Fir {
    reversed: Vec<f32>,
    delay: DelayLine,
}

impl Fir {
    pub(crate) fn new(taps: &[f32]) -> Self {
        let len = NonZeroUsize::new(taps.len()).expect("a filter has a tap");
        Self {
            reversed: taps.iter().rev().copied().collect(),
            delay: DelayLine::new(len),
        }
    }

    pub(crate) fn push(&mut self, sample: f32) {
        self.delay.push(sample);
    }

    pub(crate) fn output(&self) -> f32 {
        let (head, tail) = self.delay.oldest_first();
        let (first, second) = self.reversed.split_at(head.len());
        dot_product(head, first) + dot_product(tail, second)
    }

    pub(crate) fn process(&mut self, sample: f32) -> f32 {
        self.push(sample);
        self.output()
    }
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;

    use super::*;

    fn taps(len: usize) -> NonZeroUsize {
        NonZeroUsize::new(len).unwrap()
    }

    fn assert_taps(got: &[f32], expected: &[f64]) {
        assert_eq!(got.len(), expected.len());
        for (k, (g, e)) in got.iter().zip(expected).enumerate() {
            assert!(
                (f64::from(*g) - e).abs() <= 1e-7,
                "tap {k}: {g} against {e}"
            );
        }
    }

    #[test]
    fn a_lowpass_is_the_hamming_windowed_sinc_with_unit_gain_at_dc() {
        assert_taps(
            &lowpass(taps(7), 1400.0, 9600.0),
            &[
                0.004151859,
                0.060912961,
                0.248537323,
                0.372795712,
                0.248537323,
                0.060912961,
                0.004151859,
            ],
        );
    }

    #[test]
    fn a_bandpass_is_the_hamming_windowed_sinc_difference_with_unit_gain_at_its_center() {
        assert_taps(
            &bandpass(taps(9), 900.0, 2500.0, 7200.0),
            &[
                0.005172395,
                -0.012909943,
                -0.210712787,
                0.039006674,
                0.561773914,
                0.039006674,
                -0.210712787,
                -0.012909943,
                0.005172395,
            ],
        );
    }

    #[test]
    fn a_filter_answers_an_impulse_with_its_taps() {
        let mut fir = Fir::new(&[0.5, -0.25, 2.0]);
        let response: Vec<f32> = [1.0, 0.0, 0.0, 0.0, 0.0]
            .iter()
            .map(|&x| fir.process(x))
            .collect();
        assert_eq!(response, [0.5, -0.25, 2.0, 0.0, 0.0]);
    }

    #[test]
    fn a_filter_holds_what_it_is_pushed_until_its_output_is_read() {
        let mut fir = Fir::new(&[1.0, 10.0]);
        fir.push(3.0);
        fir.push(4.0);
        assert_eq!(fir.output(), 34.0);
    }
}

#[cfg(test)]
mod properties {
    use std::num::NonZeroUsize;

    use proptest::prelude::*;

    use super::*;
    use crate::strategy::{self, UNIT_ROUNDOFF, convolve, convolve_magnitude, gamma, samples};

    fn sample_rate() -> impl Strategy<Value = f32> {
        prop::sample::select(vec![7200.0f32, 9600.0, 11025.0, 22050.0, 44100.0, 48000.0])
    }

    fn assert_design(got: &[f32], reference: &[f64]) -> Result<(), TestCaseError> {
        prop_assert_eq!(got.len(), reference.len());
        for (k, (&g, &r)) in got.iter().zip(reference).enumerate() {
            prop_assert!(
                (f64::from(g) - r).abs() <= 1e-6 * (1.0 + r.abs()),
                "tap {}: {} against {}",
                k,
                g,
                r
            );
        }
        Ok(())
    }

    proptest! {
        #![proptest_config(strategy::config())]

        #[test]
        fn a_lowpass_is_the_textbook_design(
            sample_rate in sample_rate(),
            len in 1usize..=200,
            cutoff in 0.05f32..0.45,
        ) {
            let cutoff = cutoff * sample_rate;
            let reference = strategy::hamming_sinc(len, (0.0, f64::from(cutoff)), f64::from(sample_rate));
            assert_design(&lowpass(NonZeroUsize::new(len).unwrap(), cutoff, sample_rate), &reference)?;
        }

        #[test]
        fn a_bandpass_is_the_textbook_design(
            sample_rate in sample_rate(),
            len in 8usize..=200,
            low in 0.05f32..0.2,
            width in 0.05f32..0.25,
        ) {
            let (low, high) = (low * sample_rate, (low + width) * sample_rate);
            let reference = strategy::hamming_sinc(len, (f64::from(low), f64::from(high)), f64::from(sample_rate));
            assert_design(&bandpass(NonZeroUsize::new(len).unwrap(), low, high, sample_rate), &reference)?;
        }

        #[test]
        fn the_output_is_the_convolution_of_the_input_with_the_taps(
            taps in samples(1..=64),
            x in samples(0..=256),
        ) {
            let mut fir = Fir::new(&taps);
            let h: Vec<f64> = taps.iter().map(|&tap| f64::from(tap)).collect();
            let exact = convolve(&h, &x);
            let bound = convolve_magnitude(&h, &x);
            for (n, &sample) in x.iter().enumerate() {
                let output = f64::from(fir.process(sample));
                prop_assert!(
                    (output - exact[n]).abs() <= gamma(taps.len()) * bound[n] + UNIT_ROUNDOFF * exact[n].abs(),
                    "sample {}: {} against {}",
                    n,
                    output,
                    exact[n]
                );
            }
        }
    }
}

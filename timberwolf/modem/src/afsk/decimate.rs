// SPDX-License-Identifier: ISC

use std::num::NonZeroUsize;

use super::BAUD_RATE;
use crate::filter::{Fir, Window, bandpass};

const MINIMUM_RATE: f32 = 9600.0;

pub(crate) const INPUT_BAND: (f32, f32) = (900.0, 2500.0);

const INPUT_SPAN: f32 = 3.7;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Decimation {
    factor: NonZeroUsize,
    rate: f32,
}

impl Decimation {
    pub fn for_rate(sample_rate: f32) -> Self {
        let factor =
            NonZeroUsize::new((sample_rate / MINIMUM_RATE) as usize).unwrap_or(NonZeroUsize::MIN);
        Self { factor, rate: sample_rate / factor.get() as f32 }
    }

    pub fn factor(&self) -> NonZeroUsize {
        self.factor
    }

    pub fn rate(&self) -> f32 {
        self.rate
    }
}

pub(crate) fn input_taps(sample_rate: f32) -> NonZeroUsize {
    NonZeroUsize::new((INPUT_SPAN * sample_rate / BAUD_RATE).round() as usize)
        .unwrap_or(NonZeroUsize::MIN)
}

pub(crate) struct Decimator {
    bandpass: Fir,
    factor: NonZeroUsize,
    pending: usize,
}

impl Decimator {
    pub(crate) fn new(sample_rate: f32) -> Self {
        let (low, high) = INPUT_BAND;
        Self {
            bandpass: Fir::new(&bandpass(
                input_taps(sample_rate),
                low,
                high,
                sample_rate,
                Window::Hamming,
            )),
            factor: Decimation::for_rate(sample_rate).factor(),
            pending: 0,
        }
    }

    pub(crate) fn push(&mut self, sample: f32) -> Option<f32> {
        self.bandpass.push(sample);
        self.pending += 1;
        (self.pending == self.factor.get()).then(|| {
            self.pending = 0;
            self.bandpass.output()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_decimation_is_the_largest_factor_that_keeps_9600_samples_a_second() {
        let decimations: Vec<(usize, f32)> =
            [96000.0, 48000.0, 44100.0, 22050.0, 12000.0, 9600.0, 7200.0]
                .into_iter()
                .map(|rate| {
                    let decimation = Decimation::for_rate(rate);
                    (decimation.factor().get(), decimation.rate())
                })
                .collect();
        assert_eq!(
            decimations,
            [
                (10, 9600.0),
                (5, 9600.0),
                (4, 11025.0),
                (2, 11025.0),
                (1, 12000.0),
                (1, 9600.0),
                (1, 7200.0),
            ]
        );
    }

    #[test]
    fn the_input_band_spans_3_7_symbols_from_900_to_2500_hz() {
        assert_eq!(INPUT_BAND, (900.0, 2500.0));
        assert_eq!(input_taps(48000.0).get(), 148);
        assert_eq!(input_taps(44100.0).get(), 136);
        assert_eq!(input_taps(7200.0).get(), 22);
    }
}

#[cfg(test)]
mod properties {
    use proptest::prelude::*;

    use super::*;
    use crate::strategy::{self, UNIT_ROUNDOFF, convolve, convolve_magnitude, gamma, samples};

    proptest! {
        #![proptest_config(strategy::config())]

        #[test]
        fn the_output_is_every_factorth_sample_of_the_bandpassed_input(
            sample_rate in prop::sample::select(vec![7200.0f32, 22050.0, 44100.0, 48000.0]),
            x in samples(0..=1024),
        ) {
            let factor = Decimation::for_rate(sample_rate).factor().get();
            let len = input_taps(sample_rate).get();
            let h = strategy::hamming_sinc(len, (f64::from(INPUT_BAND.0), f64::from(INPUT_BAND.1)), f64::from(sample_rate));
            let exact = convolve(&h, &x);
            let bound = convolve_magnitude(&h, &x);
            let mut decimator = Decimator::new(sample_rate);
            let output: Vec<f32> = x.iter().filter_map(|&sample| decimator.push(sample)).collect();
            prop_assert_eq!(output.len(), x.len() / factor);
            for (m, &y) in output.iter().enumerate() {
                let n = (m + 1) * factor - 1;
                prop_assert!(
                    (f64::from(y) - exact[n]).abs() <= (gamma(len) + 2e-6) * bound[n] + UNIT_ROUNDOFF * exact[n].abs(),
                    "output {}: {} against {}",
                    m,
                    y,
                    exact[n]
                );
            }
        }
    }
}

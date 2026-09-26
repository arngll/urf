#![allow(clippy::needless_range_loop)]
//! Polyphase FIR interpolator.
//!
//! Upsamples by factor L using a polyphase decomposition of a prototype
//! lowpass FIR filter. Each input sample produces L output samples, each
//! computed with a different sub-filter. This is mathematically equivalent
//! to zero-insertion followed by FIR filtering, but far more efficient.
//!
//! The prototype filter is a Blackman-windowed sinc lowpass designed at
//! the upsampled rate, with its cutoff at the original sample rate: 1/L
//! of the upsampled rate, twice the original Nyquist frequency.  Its DC
//! gain is 1, and each output takes one tap in L, so a constant input
//! comes out scaled by 1/L.

use std::f32::consts::PI;

use crate::simd::dot_product;

/// Polyphase FIR interpolator.
pub(crate) struct PolyphaseInterpolator {
    /// Number of output samples per input sample (upsampling factor).
    factor: usize,
    /// Sub-filter coefficients: factor sub-filters, each of length sub_len.
    /// Layout: sub_filters[phase][tap].
    sub_filters: Vec<Vec<f32>>,
    /// Delay line of input samples (length = sub_len).
    delay: Vec<f32>,
    /// Write position in the delay line.
    pos: usize,
    /// Sub-filter length.
    sub_len: usize,
}

impl PolyphaseInterpolator {
    /// Create a new polyphase interpolator.
    ///
    /// - `factor`: upsampling factor (L)
    /// - `num_taps`: total prototype filter length (should be a multiple of factor)
    /// - `sample_rate`: original (input) sample rate
    pub fn new(factor: usize, num_taps: usize, sample_rate: f32) -> Self {
        // Round up to a multiple of factor.
        let num_taps = num_taps.div_ceil(factor) * factor;
        let sub_len = num_taps / factor;

        // Design the prototype lowpass filter at the upsampled rate.
        // Cutoff frequency = sample_rate, 1/factor of the upsampled rate.
        let upsampled_rate = sample_rate * factor as f32;
        let cutoff_normalized = sample_rate / upsampled_rate; // = 1/factor

        let prototype = windowed_sinc_lowpass(num_taps, cutoff_normalized);

        // Polyphase decomposition: sub-filter k gets every L-th coefficient
        // starting at offset k. Coefficients are reversed so that a forward
        // dot product with an oldest-first delay line is correct.
        let mut sub_filters = Vec::with_capacity(factor);
        for phase in 0..factor {
            let mut sub: Vec<f32> = (0..sub_len)
                .map(|n| prototype[phase + n * factor])
                .collect();
            sub.reverse();
            sub_filters.push(sub);
        }

        Self {
            factor,
            sub_filters,
            delay: vec![0.0; sub_len],
            pos: 0,
            sub_len,
        }
    }

    /// Feed one input sample, produce `factor` output samples.
    pub fn interpolate(&mut self, sample: f32, output: &mut [f32]) {
        debug_assert!(output.len() >= self.factor);

        // Push sample into delay line.
        self.delay[self.pos] = sample;

        // Advance write position (before computing, so pos points past newest).
        self.pos = (self.pos + 1) % self.sub_len;

        // Split delay into two contiguous slices for vectorizable dot products.
        // After incrementing pos, delay[pos..] is oldest, delay[..pos] is newest.
        // Original code paired sub[0] with newest (delay[pos-1]),
        // sub[sub_len-1] with oldest (delay[pos]).
        // We read oldest-first: head=delay[pos..], tail=delay[..pos].
        // So we pair sub in REVERSE with oldest-first data.
        // delay[pos..] = oldest samples, delay[..pos] = newest.
        // Sub-filters are pre-reversed: sub[0] pairs with oldest.
        let (tail, head) = self.delay.split_at(self.pos);
        let head_len = head.len();

        for phase in 0..self.factor {
            let sub = &self.sub_filters[phase];
            let acc = dot_product(&sub[..head_len], head) + dot_product(&sub[head_len..], tail);
            output[phase] = acc;
        }
    }
}

/// Design a windowed-sinc lowpass FIR filter.
///
/// `cutoff_normalized` is the cutoff frequency as a fraction of the
/// sample rate (0.0 to 0.5). Uses a Blackman window for good sidelobe
/// suppression.
fn windowed_sinc_lowpass(num_taps: usize, cutoff_normalized: f32) -> Vec<f32> {
    let center = (num_taps - 1) as f32 / 2.0;
    let omega_c = 2.0 * PI * cutoff_normalized;

    (0..num_taps)
        .map(|i| {
            let n = i as f32 - center;
            // Sinc function.
            let sinc = if n.abs() < 1e-7 {
                omega_c / PI
            } else {
                (omega_c * n).sin() / (PI * n)
            };
            // Blackman window.
            let w = 0.42 - 0.5 * (2.0 * PI * i as f32 / (num_taps - 1) as f32).cos()
                + 0.08 * (4.0 * PI * i as f32 / (num_taps - 1) as f32).cos();
            sinc * w
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_count_matches_factor() {
        let mut interp = PolyphaseInterpolator::new(3, 30, 48000.0);
        let mut out = [0.0f32; 3];
        interp.interpolate(1.0, &mut out);
        // Just verify it produces 3 outputs without panic.
        assert_eq!(out.len(), 3);
    }

    #[test]
    fn dc_input_produces_nonzero_output() {
        let mut interp = PolyphaseInterpolator::new(3, 60, 48000.0);
        let mut out = [0.0f32; 3];

        for _ in 0..100 {
            interp.interpolate(1.0, &mut out);
        }

        // At least one output should be significantly positive.
        let max_out = out.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
        assert!(
            max_out > 0.1,
            "DC input should produce positive output, max={max_out}"
        );
    }

    #[test]
    fn zero_input_gives_zero_output() {
        let mut interp = PolyphaseInterpolator::new(3, 60, 48000.0);
        let mut out = [0.0f32; 3];
        for _ in 0..50 {
            interp.interpolate(0.0, &mut out);
        }
        for &v in &out {
            assert!(v.abs() < 1e-10);
        }
    }

    #[test]
    fn output_is_finite() {
        let mut interp = PolyphaseInterpolator::new(3, 60, 48000.0);
        let mut out = [0.0f32; 3];

        // Feed various signals and verify no NaN/inf.
        for i in 0..500 {
            let sample = (i as f32 * 0.1).sin() * 0.8;
            interp.interpolate(sample, &mut out);
            for &v in &out {
                assert!(v.is_finite(), "Non-finite output at sample {i}: {v}");
            }
        }
    }
}

#[cfg(test)]
mod properties {
    use std::f64::consts::PI;

    use proptest::prelude::*;

    use super::*;
    use crate::strategy::{self, convolve, convolve_magnitude, gamma, samples};

    const TAP_TOLERANCE: f64 = 1e-7;
    const DC_TOLERANCE: f64 = 1e-5;

    #[derive(Debug, Clone, Copy)]
    struct Design {
        factor: usize,
        taps: usize,
    }

    impl Design {
        fn interpolator(self) -> PolyphaseInterpolator {
            PolyphaseInterpolator::new(self.factor, self.taps, 48000.0)
        }

        /// The prototype length: the taps asked for, rounded up to a
        /// multiple of the factor.
        fn length(self) -> usize {
            self.taps.div_ceil(self.factor) * self.factor
        }

        fn run(self, x: &[f32]) -> Vec<f32> {
            let mut interpolator = self.interpolator();
            let mut output = vec![0.0f32; self.factor];
            x.iter()
                .flat_map(|&sample| {
                    interpolator.interpolate(sample, &mut output);
                    output.clone()
                })
                .collect()
        }
    }

    fn design() -> impl Strategy<Value = Design> {
        (2usize..=5, 12usize..=96).prop_map(|(factor, taps)| Design { factor, taps })
    }

    /// The Blackman-windowed sinc lowpass of `length` taps with its cutoff
    /// at 1/factor of the upsampled rate, in f64.
    fn prototype(design: Design) -> Vec<f64> {
        let length = design.length();
        let cutoff = 1.0 / design.factor as f64;
        let center = (length - 1) as f64 / 2.0;
        let span = (length - 1) as f64;
        (0..length)
            .map(|i| {
                let n = i as f64 - center;
                let sinc = if n == 0.0 {
                    2.0 * cutoff
                } else {
                    (2.0 * PI * cutoff * n).sin() / (PI * n)
                };
                let i = i as f64;
                let window =
                    0.42 - 0.5 * (2.0 * PI * i / span).cos() + 0.08 * (4.0 * PI * i / span).cos();
                sinc * window
            })
            .collect()
    }

    /// x with factor - 1 zeros after each sample.
    fn zero_stuffed(x: &[f32], factor: usize) -> Vec<f32> {
        x.iter()
            .flat_map(|&sample| std::iter::once(sample).chain(std::iter::repeat_n(0.0, factor - 1)))
            .collect()
    }

    proptest! {
        #![proptest_config(strategy::config())]

        #[test]
        fn the_output_is_zero_stuffing_then_the_prototype_filter(design in design(), x in samples(0..=256)) {
            let h = prototype(design);
            let stuffed = zero_stuffed(&x, design.factor);
            let rectified: Vec<f32> = stuffed.iter().map(|sample| sample.abs()).collect();
            let window = vec![1.0; h.len()];
            let bound = gamma(design.length() / design.factor);
            for (((output, exact), magnitude), input) in design
                .run(&x)
                .into_iter()
                .zip(convolve(&h, &stuffed))
                .zip(convolve_magnitude(&h, &stuffed))
                .zip(convolve(&window, &rectified))
            {
                let tolerance = bound * magnitude + TAP_TOLERANCE * input;
                prop_assert!((f64::from(output) - exact).abs() <= tolerance,
                    "{output} against {exact}");
            }
        }
    }

    #[test]
    fn a_settled_constant_comes_out_scaled_by_one_over_the_factor() {
        let design = Design {
            factor: 3,
            taps: 60,
        };
        let output = design.run(&[1.0; 40]);
        let settled = &output[output.len() - 3..];
        let mean = settled.iter().map(|&y| f64::from(y)).sum::<f64>() / 3.0;
        assert!((mean - 1.0 / 3.0).abs() <= DC_TOLERANCE, "mean {mean}");
    }
}

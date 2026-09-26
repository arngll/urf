//! Biquad bandpass filter (direct form II transposed).
//!
//! Coefficients are computed at construction from center frequency, Q factor,
//! and sample rate. Used to isolate mark (1200 Hz) and space (2200 Hz) tones
//! in the AFSK 1200 demodulator.

use std::f32::consts::PI;

/// Second-order IIR bandpass filter.
pub(crate) struct BiquadBandpass {
    // Normalized coefficients (a0 = 1).
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    // State variables (direct form II transposed).
    z1: f32,
    z2: f32,
}

impl BiquadBandpass {
    /// Create a new bandpass filter.
    ///
    /// - `center_hz`: center frequency in Hz
    /// - `q`: quality factor (bandwidth = center_hz / q)
    /// - `sample_rate`: sample rate in Hz
    pub fn new(center_hz: f32, q: f32, sample_rate: f32) -> Self {
        let omega = 2.0 * PI * center_hz / sample_rate;
        let sin_omega = omega.sin();
        let cos_omega = omega.cos();
        let alpha = sin_omega / (2.0 * q);

        // Bandpass filter coefficients (constant 0 dB peak gain).
        let b0 = alpha;
        let b1 = 0.0;
        let b2 = -alpha;
        let a0 = 1.0 + alpha;
        let a1 = -2.0 * cos_omega;
        let a2 = 1.0 - alpha;

        // Normalize by a0.
        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    /// Process a single sample through the filter.
    pub fn process(&mut self, sample: f32) -> f32 {
        let out = self.b0 * sample + self.z1;
        self.z1 = self.b1 * sample - self.a1 * out + self.z2;
        self.z2 = self.b2 * sample - self.a2 * out;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_RATE: f32 = 48000.0;
    const Q: f32 = 0.5;

    /// Generate a sine wave at a given frequency.
    fn sine_wave(freq_hz: f32, sample_rate: f32, num_samples: usize) -> Vec<f32> {
        (0..num_samples)
            .map(|i| (2.0 * PI * freq_hz * i as f32 / sample_rate).sin())
            .collect()
    }

    /// Compute RMS of a slice.
    fn rms(samples: &[f32]) -> f32 {
        let sum_sq: f32 = samples.iter().map(|&s| s * s).sum();
        (sum_sq / samples.len() as f32).sqrt()
    }

    #[test]
    fn passband_near_unity_gain() {
        let center_hz = 1200.0;
        let mut filter = BiquadBandpass::new(center_hz, Q, SAMPLE_RATE);

        let input = sine_wave(center_hz, SAMPLE_RATE, 4800);
        let output: Vec<f32> = input.iter().map(|&s| filter.process(s)).collect();

        // Skip the first 1000 samples to let transients settle.
        let input_rms = rms(&input[1000..]);
        let output_rms = rms(&output[1000..]);
        let gain = output_rms / input_rms;

        // At the center frequency, gain should be close to 1.0.
        assert!(
            (gain - 1.0).abs() < 0.1,
            "Expected gain near 1.0 at center frequency, got {gain}"
        );
    }

    #[test]
    fn stopband_significant_attenuation() {
        let center_hz = 1200.0;
        // Feed a tone far from center (8000 Hz) — well outside the wide Q=0.5 passband.
        let far_freq = 8000.0;
        let mut filter = BiquadBandpass::new(center_hz, Q, SAMPLE_RATE);

        let input = sine_wave(far_freq, SAMPLE_RATE, 4800);
        let output: Vec<f32> = input.iter().map(|&s| filter.process(s)).collect();

        let input_rms = rms(&input[1000..]);
        let output_rms = rms(&output[1000..]);
        let gain = output_rms / input_rms;

        // Q=0.5 is deliberately wide. At 8 kHz (>6x center), expect at least -6 dB.
        assert!(
            gain < 0.5,
            "Expected attenuation far from center, got gain {gain}"
        );
    }

    #[test]
    fn mark_and_space_filters_discriminate() {
        let mut mark_filter = BiquadBandpass::new(1200.0, Q, SAMPLE_RATE);
        let mut space_filter = BiquadBandpass::new(2200.0, Q, SAMPLE_RATE);

        // Feed a 1200 Hz tone through both.
        let mark_tone = sine_wave(1200.0, SAMPLE_RATE, 4800);
        let mark_through_mark: Vec<f32> =
            mark_tone.iter().map(|&s| mark_filter.process(s)).collect();
        let mark_through_space: Vec<f32> =
            mark_tone.iter().map(|&s| space_filter.process(s)).collect();

        let mark_gain = rms(&mark_through_mark[1000..]) / rms(&mark_tone[1000..]);
        let space_gain = rms(&mark_through_space[1000..]) / rms(&mark_tone[1000..]);

        // Q=0.5 filters are wide by design — mark and space are only an octave
        // apart. The mark filter should still pass 1200 Hz better than the space
        // filter, but the margin is modest.
        assert!(
            mark_gain > space_gain,
            "Mark filter gain ({mark_gain}) should exceed space filter gain ({space_gain}) for 1200 Hz"
        );
    }
}

#[cfg(test)]
mod properties {
    use std::f64::consts::PI;

    use num_complex::Complex64;
    use proptest::prelude::*;

    use super::*;
    use crate::strategy::{
        self, largest_difference, sample_pair, samples, shift_error, superposition_error,
    };

    const COEFFICIENT_TOLERANCE: f64 = 1e-6;
    const GAIN_TOLERANCE: f64 = 1e-5;
    const OUTPUT_TOLERANCE: f64 = 1e-5;
    const SUPERPOSITION_TOLERANCE: f64 = 1e-5;

    #[derive(Debug, Clone, Copy)]
    struct Design {
        center_hz: f32,
        q: f32,
        sample_rate: f32,
    }

    impl Design {
        fn run(self, x: &[f32]) -> Vec<f32> {
            let mut filter = BiquadBandpass::new(self.center_hz, self.q, self.sample_rate);
            x.iter().map(|&sample| filter.process(sample)).collect()
        }
    }

    /// Centers from 300 Hz to 0.4 of the sample rate, Q from 0.5 to 5.
    fn design() -> impl Strategy<Value = Design> {
        prop::sample::select(vec![9600.0f32, 22050.0, 44100.0, 48000.0])
            .prop_flat_map(|sample_rate| {
                (
                    300.0f32..=0.4 * sample_rate,
                    0.5f32..=5.0,
                    Just(sample_rate),
                )
            })
            .prop_map(|(center_hz, q, sample_rate)| Design {
                center_hz,
                q,
                sample_rate,
            })
    }

    /// The RBJ cookbook bandpass with 0 dB peak gain, divided by a0:
    /// [b0, b1, b2, a1, a2].
    fn cookbook(design: Design) -> [f64; 5] {
        let w0 = 2.0 * PI * f64::from(design.center_hz) / f64::from(design.sample_rate);
        let alpha = w0.sin() / (2.0 * f64::from(design.q));
        let a0 = 1.0 + alpha;
        [
            alpha / a0,
            0.0,
            -alpha / a0,
            -2.0 * w0.cos() / a0,
            (1.0 - alpha) / a0,
        ]
    }

    fn coefficients(filter: &BiquadBandpass) -> [f64; 5] {
        [filter.b0, filter.b1, filter.b2, filter.a1, filter.a2].map(f64::from)
    }

    /// H(e^{jw}) of the biquad [b0, b1, b2, a1, a2].
    fn response([b0, b1, b2, a1, a2]: [f64; 5], w: f64) -> Complex64 {
        let z1 = Complex64::from_polar(1.0, -w);
        let z2 = z1 * z1;
        (b0 + b1 * z1 + b2 * z2) / (1.0 + a1 * z1 + a2 * z2)
    }

    /// The biquad [b0, b1, b2, a1, a2] in direct form I, in f64.
    fn reference([b0, b1, b2, a1, a2]: [f64; 5], x: &[f32]) -> Vec<f64> {
        let (mut x1, mut x2, mut y1, mut y2) = (0.0, 0.0, 0.0, 0.0);
        x.iter()
            .map(|&sample| {
                let x0 = f64::from(sample);
                let y0 = b0 * x0 + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2;
                (x2, x1, y2, y1) = (x1, x0, y1, y0);
                y0
            })
            .collect()
    }

    proptest! {
        #![proptest_config(strategy::config())]

        #[test]
        fn the_coefficients_are_the_cookbook_bandpass(design in design()) {
            let filter = BiquadBandpass::new(design.center_hz, design.q, design.sample_rate);
            let error = largest_difference(coefficients(&filter), cookbook(design));
            prop_assert!(error <= COEFFICIENT_TOLERANCE, "coefficients differ by {error}");
        }

        #[test]
        fn the_gain_is_one_at_the_center_and_nothing_at_dc_and_nyquist(design in design()) {
            let filter = BiquadBandpass::new(design.center_hz, design.q, design.sample_rate);
            let [b0, b1, b2, ..] = coefficients(&filter);
            prop_assert_eq!(b0 + b1 + b2, 0.0);
            prop_assert_eq!(b0 - b1 + b2, 0.0);
            let w0 = 2.0 * PI * f64::from(design.center_hz) / f64::from(design.sample_rate);
            let gain = response(coefficients(&filter), w0).norm();
            prop_assert!((gain - 1.0).abs() <= GAIN_TOLERANCE, "gain {gain} at the center");
        }

        #[test]
        fn the_output_is_the_direct_form_i_filter(design in design(), x in samples(1024)) {
            let error = largest_difference(
                design.run(&x).into_iter().map(f64::from),
                reference(cookbook(design), &x),
            );
            prop_assert!(error <= OUTPUT_TOLERANCE, "output differs by {error}");
        }

        #[test]
        fn the_filter_is_linear(
            design in design(),
            (x, z) in sample_pair(1024),
            a in -2.0f32..=2.0,
            b in -2.0f32..=2.0,
        ) {
            let error = superposition_error(|x| design.run(x), (&x, &z), (a, b));
            prop_assert!(error <= SUPERPOSITION_TOLERANCE, "superposition differs by {error}");
        }

        #[test]
        fn the_filter_is_time_invariant_exactly(design in design(), x in samples(1024), d in 0usize..=256) {
            let error = shift_error(|x| design.run(x), &x, d);
            prop_assert_eq!(error, 0.0);
        }
    }
}

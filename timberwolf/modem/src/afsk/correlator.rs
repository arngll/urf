//! Correlation-based AFSK demodulator.
//!
//! Correlates the input signal with mark and space reference tones over
//! a sliding window of one symbol period. This is a matched-filter approach
//! and is significantly more robust than envelope detection on real signals.
//!
//! The correlation value for each tone is the sum of (signal * reference)
//! over the window. The tone with the higher correlation magnitude wins.

use std::f32::consts::PI;
use std::num::NonZeroUsize;

use crate::delay_line::DelayLine;
use crate::simd::dot_product;

use super::{BAUD_RATE, MARK_FREQ, SPACE_FREQ};

/// A correlator's reference tones, one coefficient per window sample.
pub struct Tones<'a> {
    pub mark_cos: &'a [f32],
    pub mark_sin: &'a [f32],
    pub space_cos: &'a [f32],
    pub space_sin: &'a [f32],
}

/// Correlation-based mark/space discriminator.
///
/// Maintains circular buffers of the input signal correlated against
/// mark and space reference tones using a sliding window.
pub struct Correlator {
    /// Precomputed mark reference (sin and cos at mark freq).
    mark_sin: Vec<f32>,
    mark_cos: Vec<f32>,
    /// Precomputed space reference (sin and cos at space freq).
    space_sin: Vec<f32>,
    space_cos: Vec<f32>,
    /// The latest window of input samples.
    window: DelayLine,
}

impl Correlator {
    /// Create a new correlator for the given sample rate.
    ///
    /// Uses a default window of one symbol period (sample_rate / baud_rate).
    pub fn new(sample_rate: f32) -> Self {
        let window_len = (sample_rate / BAUD_RATE) as usize;
        Self::with_window(sample_rate, window_len)
    }

    /// Create a correlator with a custom window length (in samples).
    pub fn with_window(sample_rate: f32, window_len: usize) -> Self {
        let mark_sin: Vec<f32> = (0..window_len)
            .map(|i| (2.0 * PI * MARK_FREQ * i as f32 / sample_rate).sin())
            .collect();
        let mark_cos: Vec<f32> = (0..window_len)
            .map(|i| (2.0 * PI * MARK_FREQ * i as f32 / sample_rate).cos())
            .collect();
        let space_sin: Vec<f32> = (0..window_len)
            .map(|i| (2.0 * PI * SPACE_FREQ * i as f32 / sample_rate).sin())
            .collect();
        let space_cos: Vec<f32> = (0..window_len)
            .map(|i| (2.0 * PI * SPACE_FREQ * i as f32 / sample_rate).cos())
            .collect();

        let window_len =
            NonZeroUsize::new(window_len).expect("a correlation window holds a sample");
        Self {
            mark_sin,
            mark_cos,
            space_sin,
            space_cos,
            window: DelayLine::new(window_len),
        }
    }

    /// The reference tones the window is correlated against, oldest
    /// sample first: what the GPU correlator (twgpu) is given.
    pub fn tones(&self) -> Tones<'_> {
        Tones {
            mark_cos: &self.mark_cos,
            mark_sin: &self.mark_sin,
            space_cos: &self.space_cos,
            space_sin: &self.space_sin,
        }
    }

    /// Feed one sample, return discriminator output.
    ///
    /// Positive = mark, negative = space.
    pub fn process(&mut self, sample: f32) -> f32 {
        self.window.push(sample);
        let (head, tail) = self.window.oldest_first();
        let h = head.len();

        // 4 dot products via pulp SIMD, each split across head + tail.
        let mark_i =
            dot_product(head, &self.mark_cos[..h]) + dot_product(tail, &self.mark_cos[h..]);
        let mark_q =
            dot_product(head, &self.mark_sin[..h]) + dot_product(tail, &self.mark_sin[h..]);
        let space_i =
            dot_product(head, &self.space_cos[..h]) + dot_product(tail, &self.space_cos[h..]);
        let space_q =
            dot_product(head, &self.space_sin[..h]) + dot_product(tail, &self.space_sin[h..]);

        let mark_mag = mark_i * mark_i + mark_q * mark_q;
        let space_mag = space_i * space_i + space_q * space_q;

        mark_mag - space_mag
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_RATE: f32 = 48000.0;

    fn sine_wave(freq: f32, sample_rate: f32, n: usize) -> Vec<f32> {
        (0..n)
            .map(|i| (2.0 * PI * freq * i as f32 / sample_rate).sin())
            .collect()
    }

    #[test]
    fn mark_tone_gives_positive() {
        let mut corr = Correlator::new(SAMPLE_RATE);
        let samples = sine_wave(1200.0, SAMPLE_RATE, 480);
        let mut last = 0.0;
        for &s in &samples {
            last = corr.process(s);
        }
        assert!(last > 0.0, "expected positive for mark, got {last}");
    }

    #[test]
    fn space_tone_gives_negative() {
        let mut corr = Correlator::new(SAMPLE_RATE);
        let samples = sine_wave(2200.0, SAMPLE_RATE, 480);
        let mut last = 0.0;
        for &s in &samples {
            last = corr.process(s);
        }
        assert!(last < 0.0, "expected negative for space, got {last}");
    }

    #[test]
    fn discriminates_mark_from_space() {
        let mut corr = Correlator::new(SAMPLE_RATE);
        // Feed mark tone, measure output.
        let mark = sine_wave(1200.0, SAMPLE_RATE, 480);
        let mut mark_val = 0.0;
        for &s in &mark {
            mark_val = corr.process(s);
        }

        // Reset and feed space tone.
        let mut corr2 = Correlator::new(SAMPLE_RATE);
        let space = sine_wave(2200.0, SAMPLE_RATE, 480);
        let mut space_val = 0.0;
        for &s in &space {
            space_val = corr2.process(s);
        }

        assert!(mark_val > 0.0);
        assert!(space_val < 0.0);
        // Mark magnitude should be comparable to space magnitude.
        assert!(
            mark_val.abs() > space_val.abs() * 0.3,
            "mark={mark_val}, space={space_val}"
        );
    }

    #[test]
    fn custom_window_discriminates() {
        // Half-symbol window — should still discriminate (less sharply).
        let window = (SAMPLE_RATE / 1200.0 / 2.0) as usize;
        let mut corr = Correlator::with_window(SAMPLE_RATE, window);

        let mark = sine_wave(1200.0, SAMPLE_RATE, 480);
        let mut mark_val = 0.0;
        for &s in &mark {
            mark_val = corr.process(s);
        }
        assert!(mark_val > 0.0, "expected positive for mark, got {mark_val}");
    }
}

#[cfg(test)]
mod properties {
    use std::f64::consts::PI;

    use proptest::prelude::*;

    use super::*;
    use crate::strategy::{self, samples};

    const RELATIVE_TOLERANCE: f64 = 1e-5;

    fn sample_rate() -> impl Strategy<Value = f32> {
        prop::sample::select(vec![7200.0f32, 9600.0, 11025.0, 22050.0, 44100.0, 48000.0])
    }

    fn run(mut correlator: Correlator, x: &[f32]) -> Vec<f32> {
        x.iter().map(|&sample| correlator.process(sample)).collect()
    }

    /// |Σ x·e^{j2πf_mark t}|² - |Σ x·e^{j2πf_space t}|² over the last
    /// `window` samples, the oldest at t = 0, in f64; and the scale
    /// (Σ|x|)² it is measured against.
    fn reference(
        sample_rate: f32,
        window: usize,
        (mark, space): (f32, f32),
        x: &[f32],
    ) -> Vec<(f64, f64)> {
        let power = |tone: f32, samples: &[f64]| {
            let w = 2.0 * PI * f64::from(tone) / f64::from(sample_rate);
            let (i, q) = samples
                .iter()
                .enumerate()
                .fold((0.0, 0.0), |(i, q), (t, &s)| {
                    (i + s * (w * t as f64).cos(), q + s * (w * t as f64).sin())
                });
            i * i + q * q
        };
        let mut padded = vec![0.0f64; window];
        padded.extend(x.iter().map(|&sample| f64::from(sample)));
        padded
            .windows(window)
            .skip(1)
            .map(|last| {
                let scale = last.iter().map(|s| s.abs()).sum::<f64>();
                (power(mark, last) - power(space, last), scale * scale)
            })
            .collect()
    }

    fn tone(frequency: f32, sample_rate: f32, amplitude: f32, phase: f32, n: usize) -> Vec<f32> {
        (0..n)
            .map(|t| {
                amplitude * (2.0 * PI as f32 * frequency * t as f32 / sample_rate + phase).sin()
            })
            .collect()
    }

    proptest! {
        #![proptest_config(strategy::config())]

        #[test]
        fn the_output_is_the_windowed_tone_power_difference(
            sample_rate in sample_rate(),
            window in 8usize..=80,
            x in samples(0..=512),
        ) {
            let y = run(Correlator::with_window(sample_rate, window), &x);
            for (n, (output, (exact, scale))) in y.into_iter().zip(reference(sample_rate, window, (MARK_FREQ, SPACE_FREQ), &x)).enumerate() {
                prop_assert!((f64::from(output) - exact).abs() <= RELATIVE_TOLERANCE * scale,
                    "sample {n}: {output} against {exact}");
            }
        }

        #[test]
        fn the_output_is_the_power_difference_of_the_tones_it_is_given(
            sample_rate in sample_rate(),
            window in 6usize..=80,
            mark in 900.0f32..=2500.0,
            space in 900.0f32..=2500.0,
            x in samples(0..=512),
        ) {
            let y = run(Correlator::with_tones(sample_rate, window, mark, space), &x);
            for (n, (output, (exact, scale))) in y.into_iter().zip(reference(sample_rate, window, (mark, space), &x)).enumerate() {
                prop_assert!((f64::from(output) - exact).abs() <= RELATIVE_TOLERANCE * scale,
                    "sample {n}: {output} against {exact}");
            }
        }

        #[test]
        fn a_mark_tone_is_positive_and_a_space_tone_negative_once_the_window_fills(
            sample_rate in sample_rate(),
            amplitude in 0.01f32..=1.0,
            phase in 0.0f32..std::f32::consts::TAU,
        ) {
            let window = (sample_rate / BAUD_RATE) as usize;
            let mark = run(Correlator::new(sample_rate), &tone(MARK_FREQ, sample_rate, amplitude, phase, 4 * window));
            let space = run(Correlator::new(sample_rate), &tone(SPACE_FREQ, sample_rate, amplitude, phase, 4 * window));
            for n in window..4 * window {
                prop_assert!(mark[n] > 0.0, "mark {} at sample {n}", mark[n]);
                prop_assert!(space[n] < 0.0, "space {} at sample {n}", space[n]);
            }
        }
    }
}

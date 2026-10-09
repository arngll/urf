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

use super::{BAUD_RATE, MARK_FREQ, SPACE_FREQ};

/// A correlator's reference tones, one coefficient per window sample.
pub struct Tones<'a> {
    pub mark_cos: &'a [f32],
    pub mark_sin: &'a [f32],
    pub space_cos: &'a [f32],
    pub space_sin: &'a [f32],
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Powers {
    pub mark: f32,
    pub space: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Detector {
    Power,
    Magnitude,
}

impl Detector {
    pub fn discriminate(self, powers: Powers, space_gain: f32) -> f32 {
        match self {
            Self::Power => powers.mark - space_gain * space_gain * powers.space,
            Self::Magnitude => powers.mark.sqrt() - space_gain * powers.space.sqrt(),
        }
    }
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
        Self::with_tones(sample_rate, window_len, MARK_FREQ, SPACE_FREQ)
    }

    pub fn with_tones(sample_rate: f32, window_len: usize, mark: f32, space: f32) -> Self {
        let tone = |frequency: f32, phase: fn(f32) -> f32| -> Vec<f32> {
            (0..window_len)
                .map(|i| phase(2.0 * PI * frequency * i as f32 / sample_rate))
                .collect()
        };
        let (mark_sin, mark_cos) = (tone(mark, f32::sin), tone(mark, f32::cos));
        let (space_sin, space_cos) = (tone(space, f32::sin), tone(space, f32::cos));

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
        let powers = self.powers(sample);
        powers.mark - powers.space
    }

    pub fn powers(&mut self, sample: f32) -> Powers {
        self.window.push(sample);
        let (head, tail) = self.window.oldest_first();
        let sums = self.accumulate([0.0; 4], head, 0);
        let [mark_i, mark_q, space_i, space_q] = self.accumulate(sums, tail, head.len());
        Powers {
            mark: mark_i * mark_i + mark_q * mark_q,
            space: space_i * space_i + space_q * space_q,
        }
    }

    fn accumulate(&self, sums: [f32; 4], samples: &[f32], from: usize) -> [f32; 4] {
        let to = from + samples.len();
        samples
            .iter()
            .zip(&self.mark_cos[from..to])
            .zip(&self.mark_sin[from..to])
            .zip(&self.space_cos[from..to])
            .zip(&self.space_sin[from..to])
            .fold(sums, |[mi, mq, si, sq], ((((&x, mc), ms), sc), ss)| {
                [mi + x * mc, mq + x * ms, si + x * sc, sq + x * ss]
            })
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
    fn the_power_detector_takes_the_gained_space_power_from_the_mark_power() {
        let powers = Powers {
            mark: 16.0,
            space: 4.0,
        };
        assert_eq!(Detector::Power.discriminate(powers, 1.5), 7.0);
    }

    #[test]
    fn the_magnitude_detector_takes_the_gained_space_magnitude_from_the_mark_magnitude() {
        let powers = Powers {
            mark: 16.0,
            space: 4.0,
        };
        assert_eq!(Detector::Magnitude.discriminate(powers, 1.5), 1.0);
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
    fn reference(sample_rate: f32, window: usize, tones: (f32, f32), x: &[f32]) -> Vec<(f64, f64)> {
        tone_powers(sample_rate, window, tones, x)
            .into_iter()
            .map(|(mark, space, scale)| (mark - space, scale))
            .collect()
    }

    fn tone_powers(
        sample_rate: f32,
        window: usize,
        (mark, space): (f32, f32),
        x: &[f32],
    ) -> Vec<(f64, f64, f64)> {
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
                (power(mark, last), power(space, last), scale * scale)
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
        fn the_powers_are_the_windowed_powers_of_each_tone(
            sample_rate in sample_rate(),
            window in 6usize..=80,
            mark in 900.0f32..=2500.0,
            space in 900.0f32..=2500.0,
            x in samples(0..=512),
        ) {
            let mut correlator = Correlator::with_tones(sample_rate, window, mark, space);
            let exact = tone_powers(sample_rate, window, (mark, space), &x);
            for (n, (&sample, (mark, space, scale))) in x.iter().zip(exact).enumerate() {
                let powers = correlator.powers(sample);
                prop_assert!((f64::from(powers.mark) - mark).abs() <= RELATIVE_TOLERANCE * scale,
                    "sample {n}: mark {} against {mark}", powers.mark);
                prop_assert!((f64::from(powers.space) - space).abs() <= RELATIVE_TOLERANCE * scale,
                    "sample {n}: space {} against {space}", powers.space);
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

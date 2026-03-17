//! Correlation-based AFSK demodulator.
//!
//! Correlates the input signal with mark and space reference tones over
//! a sliding window of one symbol period. This is a matched-filter approach
//! and is significantly more robust than envelope detection on real signals.
//!
//! The correlation value for each tone is the sum of (signal * reference)
//! over the window. The tone with the higher correlation magnitude wins.

use std::f32::consts::PI;

use pulp::Arch;

use super::{BAUD_RATE, MARK_FREQ, SPACE_FREQ};

/// Compute dot product of two f32 slices using pulp SIMD.
fn dot_product(a: &[f32], b: &[f32]) -> f32 {
    let arch = Arch::new();
    arch.dispatch(DotProduct { a, b })
}

/// pulp WithSimd implementation for dot product.
struct DotProduct<'a> {
    a: &'a [f32],
    b: &'a [f32],
}

impl pulp::WithSimd for DotProduct<'_> {
    type Output = f32;

    fn with_simd<S: pulp::Simd>(self, simd: S) -> f32 {
        let (a_head, a_tail) = S::as_simd_f32s(self.a);
        let (b_head, b_tail) = S::as_simd_f32s(self.b);

        // Vectorized accumulation.
        let mut acc = simd.splat_f32s(0.0);
        for (&a, &b) in a_head.iter().zip(b_head) {
            acc = simd.mul_add_f32s(a, b, acc);
        }

        // Reduce vector to scalar.
        let mut sum = simd.reduce_sum_f32s(acc);

        // Handle tail elements.
        for (&a, &b) in a_tail.iter().zip(b_tail) {
            sum += a * b;
        }

        sum
    }
}

/// Correlation-based mark/space discriminator.
///
/// Maintains circular buffers of the input signal correlated against
/// mark and space reference tones using a sliding window.
pub(crate) struct Correlator {
    /// Number of samples in the correlation window.
    window_len: usize,
    /// Precomputed mark reference (sin and cos at mark freq).
    mark_sin: Vec<f32>,
    mark_cos: Vec<f32>,
    /// Precomputed space reference (sin and cos at space freq).
    space_sin: Vec<f32>,
    space_cos: Vec<f32>,
    /// Circular buffer of input samples.
    buf: Vec<f32>,
    /// Write position in the circular buffer.
    pos: usize,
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

        Self {
            window_len,
            mark_sin,
            mark_cos,
            space_sin,
            space_cos,
            buf: vec![0.0; window_len],
            pos: 0,
        }
    }

    /// Feed one sample, return discriminator output.
    ///
    /// Positive = mark, negative = space.
    pub fn process(&mut self, sample: f32) -> f32 {
        self.buf[self.pos] = sample;
        self.pos = (self.pos + 1) % self.window_len;

        // Split circular buffer into two contiguous slices.
        let (tail, head) = self.buf.split_at(self.pos);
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

//! Root raised cosine (RRC) FIR filter.
//!
//! Used as a matched filter in G3RUH 9600 baud demodulation and as a
//! pulse-shaping filter on the TX side. When an RRC filter is applied
//! at both transmitter and receiver, the combined response is a raised
//! cosine — which satisfies the Nyquist ISI criterion (zero inter-symbol
//! interference at the sampling instants).
//!
//! Coefficients are computed analytically at construction time from the
//! roll-off factor (alpha), baud rate, sample rate, and number of taps.

use std::f32::consts::PI;

/// Default roll-off factor for G3RUH 9600.
pub(crate) const DEFAULT_ALPHA: f32 = 0.5;

/// Default number of FIR taps.
pub(crate) const DEFAULT_NUM_TAPS: usize = 63;

/// Root raised cosine FIR filter.
pub(crate) struct RrcFilter {
    /// FIR coefficients (length = num_taps).
    coeffs: Vec<f32>,
    /// Delay line (ring buffer of input samples).
    delay: Vec<f32>,
    /// Current write position in the delay line.
    pos: usize,
}

impl RrcFilter {
    /// Create a new RRC filter.
    ///
    /// - `alpha`: roll-off factor (0.0 to 1.0, typically 0.5)
    /// - `baud_rate`: symbol rate in Hz (9600 for G3RUH)
    /// - `sample_rate`: audio sample rate in Hz
    /// - `num_taps`: number of FIR taps (should be odd for symmetry)
    pub fn new(alpha: f32, baud_rate: f32, sample_rate: f32, num_taps: usize) -> Self {
        let coeffs = compute_rrc_coefficients(alpha, baud_rate, sample_rate, num_taps);
        Self {
            delay: vec![0.0; coeffs.len()],
            pos: 0,
            coeffs,
        }
    }

    /// Process one input sample through the filter.
    pub fn process(&mut self, sample: f32) -> f32 {
        // Write new sample into the delay line.
        self.delay[self.pos] = sample;

        // Convolve: sum of coefficients * delay line samples.
        let len = self.coeffs.len();
        let mut acc = 0.0_f32;
        for i in 0..len {
            // Read from the delay line in reverse order relative to the write
            // position so that coeffs[0] multiplies the oldest sample.
            let idx = (self.pos + 1 + i) % len;
            acc += self.coeffs[i] * self.delay[idx];
        }

        self.pos = (self.pos + 1) % len;
        acc
    }

    /// Return the filter coefficients (for inspection/testing).
    #[cfg(test)]
    fn coefficients(&self) -> &[f32] {
        &self.coeffs
    }
}

/// Compute RRC filter coefficients using the analytical formula.
///
/// The impulse response of a root raised cosine filter is:
///
/// h(t) = (sin(pi*t/T*(1-alpha)) + 4*alpha*t/T*cos(pi*t/T*(1+alpha)))
///        / (pi*t/T * (1 - (4*alpha*t/T)^2))
///
/// with special cases at t=0 and t=+/-T/(4*alpha).
fn compute_rrc_coefficients(
    alpha: f32,
    baud_rate: f32,
    sample_rate: f32,
    num_taps: usize,
) -> Vec<f32> {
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

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_RATE: f32 = 48000.0;
    const BAUD_RATE: f32 = 9600.0;

    #[test]
    fn coefficient_count_matches_num_taps() {
        let filter = RrcFilter::new(DEFAULT_ALPHA, BAUD_RATE, SAMPLE_RATE, DEFAULT_NUM_TAPS);
        assert_eq!(filter.coefficients().len(), DEFAULT_NUM_TAPS);
    }

    #[test]
    fn coefficients_are_symmetric() {
        let filter = RrcFilter::new(DEFAULT_ALPHA, BAUD_RATE, SAMPLE_RATE, DEFAULT_NUM_TAPS);
        let coeffs = filter.coefficients();
        let n = coeffs.len();

        for i in 0..n / 2 {
            let diff = (coeffs[i] - coeffs[n - 1 - i]).abs();
            assert!(
                diff < 1e-6,
                "Coefficient asymmetry at index {i}: {} vs {}",
                coeffs[i],
                coeffs[n - 1 - i]
            );
        }
    }

    #[test]
    fn coefficients_are_finite() {
        let filter = RrcFilter::new(DEFAULT_ALPHA, BAUD_RATE, SAMPLE_RATE, DEFAULT_NUM_TAPS);
        for (i, &c) in filter.coefficients().iter().enumerate() {
            assert!(c.is_finite(), "Coefficient {i} is not finite: {c}");
        }
    }

    #[test]
    fn impulse_response_peak_at_center() {
        let mut filter = RrcFilter::new(DEFAULT_ALPHA, BAUD_RATE, SAMPLE_RATE, DEFAULT_NUM_TAPS);

        // Feed an impulse (1.0 followed by zeros) and collect output.
        let total_samples = DEFAULT_NUM_TAPS * 2;
        let mut output = Vec::with_capacity(total_samples);
        for i in 0..total_samples {
            let sample = if i == 0 { 1.0 } else { 0.0 };
            output.push(filter.process(sample));
        }

        // Find the peak.
        let (peak_idx, peak_val) = output
            .iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| a.abs().partial_cmp(&b.abs()).unwrap())
            .unwrap();

        // The peak should occur at the group delay of the FIR filter,
        // which is (num_taps - 1) / 2 samples after the impulse.
        let expected_peak = (DEFAULT_NUM_TAPS - 1) / 2;
        let tolerance = 2;
        assert!(
            peak_idx.abs_diff(expected_peak) <= tolerance,
            "Peak at index {peak_idx}, expected near {expected_peak}"
        );
        assert!(peak_val.abs() > 0.1, "Peak value too small: {peak_val}");
    }

    #[test]
    fn impulse_response_is_symmetric() {
        let mut filter = RrcFilter::new(DEFAULT_ALPHA, BAUD_RATE, SAMPLE_RATE, DEFAULT_NUM_TAPS);

        // Feed an impulse and collect the full response.
        let total_samples = DEFAULT_NUM_TAPS * 2;
        let mut output = Vec::with_capacity(total_samples);
        for i in 0..total_samples {
            let sample = if i == 0 { 1.0 } else { 0.0 };
            output.push(filter.process(sample));
        }

        // The impulse response (which is the coefficients convolved with the
        // impulse) should be symmetric around the peak. Extract the response
        // window centered on the peak.
        let center = (DEFAULT_NUM_TAPS - 1) / 2;
        let half = center;

        // Verify symmetry around the peak, allowing for edge effects.
        let check_range = half.min(center).min(total_samples - 1 - center);
        for i in 1..check_range {
            let left = output[center - i];
            let right = output[center + i];
            let diff = (left - right).abs();
            let max_mag = left.abs().max(right.abs()).max(1e-10);
            assert!(
                diff / max_mag < 0.05,
                "Impulse response asymmetry at offset {i}: left={left}, right={right}"
            );
        }
    }

    #[test]
    fn different_alpha_changes_coefficients() {
        let filter1 = RrcFilter::new(0.2, BAUD_RATE, SAMPLE_RATE, DEFAULT_NUM_TAPS);
        let filter2 = RrcFilter::new(0.8, BAUD_RATE, SAMPLE_RATE, DEFAULT_NUM_TAPS);

        let c1 = filter1.coefficients();
        let c2 = filter2.coefficients();

        // The coefficients should be different for different alpha values.
        let diff: f32 = c1.iter().zip(c2.iter()).map(|(a, b)| (a - b).abs()).sum();

        assert!(
            diff > 0.1,
            "Expected different coefficients for alpha=0.2 vs 0.8, total diff={diff}"
        );
    }

    #[test]
    fn process_zeroes_gives_zero() {
        let mut filter = RrcFilter::new(DEFAULT_ALPHA, BAUD_RATE, SAMPLE_RATE, DEFAULT_NUM_TAPS);
        for _ in 0..100 {
            let out = filter.process(0.0);
            assert!(
                out.abs() < 1e-10,
                "Zero input should give zero output, got {out}"
            );
        }
    }

    #[test]
    fn custom_tap_count() {
        // Verify the filter works with a different (even) tap count.
        let filter = RrcFilter::new(DEFAULT_ALPHA, BAUD_RATE, SAMPLE_RATE, 32);
        assert_eq!(filter.coefficients().len(), 32);
        // Coefficients should still be finite.
        for &c in filter.coefficients() {
            assert!(c.is_finite());
        }
    }
}

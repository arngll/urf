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

use crate::simd::dot_product;

/// Default roll-off factor for G3RUH 9600.
pub(crate) const DEFAULT_ALPHA: f32 = 0.5;

/// Default number of FIR taps.
pub(crate) const DEFAULT_NUM_TAPS: usize = 63;

/// Root raised cosine FIR filter.
pub struct RrcFilter {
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
        self.delay[self.pos] = sample;
        self.pos = (self.pos + 1) % self.coeffs.len();

        let (tail, head) = self.delay.split_at(self.pos);
        let h = head.len();

        dot_product(&self.coeffs[..h], head) + dot_product(&self.coeffs[h..], tail)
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

#[cfg(test)]
mod properties {
    use std::f64::consts::PI;

    use proptest::prelude::*;

    use super::*;
    use crate::strategy::{self, convolve, convolve_magnitude, gamma, samples};

    const SAMPLE_RATE: f32 = 48000.0;

    #[derive(Debug, Clone, Copy)]
    struct Design {
        alpha: f32,
        baud_rate: f32,
        taps: usize,
    }

    impl Design {
        fn filter(self) -> RrcFilter {
            RrcFilter::new(self.alpha, self.baud_rate, SAMPLE_RATE, self.taps)
        }
    }

    fn design() -> impl Strategy<Value = Design> {
        (0.1f32..=1.0, 1000.0f32..=16000.0, 5usize..=64).prop_map(|(alpha, baud_rate, half)| {
            Design {
                alpha,
                baud_rate,
                taps: 2 * half + 1,
            }
        })
    }

    /// The RRC impulse response at t symbol periods, in f64.
    fn rrc(t: f64, alpha: f64) -> f64 {
        let critical = 1.0 / (4.0 * alpha);
        if t == 0.0 {
            1.0 - alpha + 4.0 * alpha / PI
        } else if (t.abs() - critical).abs() < 1e-9 {
            alpha / 2f64.sqrt()
                * ((1.0 + 2.0 / PI) * (PI / (4.0 * alpha)).sin()
                    + (1.0 - 2.0 / PI) * (PI / (4.0 * alpha)).cos())
        } else {
            ((PI * t * (1.0 - alpha)).sin() + 4.0 * alpha * t * (PI * t * (1.0 + alpha)).cos())
                / (PI * t * (1.0 - (4.0 * alpha * t).powi(2)))
        }
    }

    /// Unit-energy RRC taps, in f64.
    fn reference_taps(design: Design) -> Vec<f64> {
        let sps = f64::from(SAMPLE_RATE) / f64::from(design.baud_rate);
        let center = (design.taps - 1) as f64 / 2.0;
        let taps: Vec<f64> = (0..design.taps)
            .map(|i| rrc((i as f64 - center) / sps, f64::from(design.alpha)))
            .collect();
        let norm = taps.iter().map(|tap| tap * tap).sum::<f64>().sqrt();
        taps.iter().map(|tap| tap / norm).collect()
    }

    /// The filter's own taps as the h of y[n] = Σ h[k]·x[n-k].
    fn impulse_response(filter: &RrcFilter) -> Vec<f64> {
        filter.coeffs.iter().rev().map(|&c| f64::from(c)).collect()
    }

    fn run(filter: &mut RrcFilter, x: &[f32]) -> Vec<f32> {
        x.iter().map(|&sample| filter.process(sample)).collect()
    }

    #[test]
    fn the_taps_are_the_rrc_pulse_where_it_is_zero_over_zero() {
        for (alpha, baud_rate) in [(0.25, 9600.0), (1.0 / 3.0, 12000.0), (0.5, 12000.0)] {
            let design = Design {
                alpha,
                baud_rate,
                taps: 63,
            };
            let filter = design.filter();
            for (tap, reference) in filter.coeffs.iter().zip(reference_taps(design)) {
                assert!(
                    (f64::from(*tap) - reference).abs() <= 1e-5,
                    "tap {tap} against {reference} at roll-off {alpha}"
                );
            }
        }
    }

    proptest! {
        #![proptest_config(strategy::config())]

        #[test]
        fn the_impulse_response_is_the_taps_exactly(design in design()) {
            let mut filter = design.filter();
            let mut impulse = vec![0.0f32; 2 * design.taps];
            impulse[0] = 1.0;
            let response = run(&mut filter, &impulse);
            let mut expected: Vec<f32> = filter.coeffs.iter().rev().copied().collect();
            expected.resize(2 * design.taps, 0.0);
            prop_assert_eq!(response, expected);
        }

        #[test]
        fn the_taps_are_the_unit_energy_rrc_pulse_within_1e_5(design in design()) {
            let filter = design.filter();
            for (tap, reference) in filter.coeffs.iter().zip(reference_taps(design)) {
                prop_assert!((f64::from(*tap) - reference).abs() <= 1e-5,
                    "tap {tap} against {reference}");
            }
            let n = design.taps;
            for i in 0..n / 2 {
                prop_assert!((filter.coeffs[i] - filter.coeffs[n - 1 - i]).abs() <= 1e-6);
            }
            let energy: f64 = filter.coeffs.iter().map(|&c| f64::from(c).powi(2)).sum();
            prop_assert!((energy - 1.0).abs() <= 1e-5, "energy {energy}");
        }

        #[test]
        fn the_output_is_the_convolution_within_gamma_n(design in design(), x in samples(0..=512)) {
            let mut filter = design.filter();
            let h = impulse_response(&filter);
            let y = run(&mut filter, &x);
            let bound = gamma(design.taps);
            for ((output, exact), magnitude) in
                y.iter().zip(convolve(&h, &x)).zip(convolve_magnitude(&h, &x))
            {
                prop_assert!((f64::from(*output) - exact).abs() <= bound * magnitude,
                    "output {output} against {exact}");
            }
        }

        #[test]
        fn the_filter_is_linear(
            design in design(),
            (x, z) in (0usize..=256).prop_flat_map(|n| (samples(n), samples(n))),
            a in -2.0f32..=2.0,
            b in -2.0f32..=2.0,
        ) {
            let combined: Vec<f32> = x.iter().zip(&z).map(|(&x, &z)| a * x + b * z).collect();
            let y = run(&mut design.filter(), &combined);
            let yx = run(&mut design.filter(), &x);
            let yz = run(&mut design.filter(), &z);
            let h = impulse_response(&design.filter());
            let bound = 4.0 * gamma(design.taps + 2);
            for (n, (mx, mz)) in convolve_magnitude(&h, &x)
                .into_iter()
                .zip(convolve_magnitude(&h, &z))
                .enumerate()
            {
                let superposed = f64::from(a) * f64::from(yx[n]) + f64::from(b) * f64::from(yz[n]);
                let tolerance = bound * (f64::from(a.abs()) * mx + f64::from(b.abs()) * mz);
                prop_assert!((f64::from(y[n]) - superposed).abs() <= tolerance,
                    "sample {n}: {} against {superposed}", y[n]);
            }
        }

        #[test]
        fn the_filter_is_time_invariant(design in design(), x in samples(0..=256), d in 0usize..=64) {
            let mut delayed = vec![0.0f32; d];
            delayed.extend_from_slice(&x);
            let y = run(&mut design.filter(), &delayed);
            let reference = run(&mut design.filter(), &x);
            prop_assert!(y[..d].iter().all(|&output| output == 0.0));
            let h = impulse_response(&design.filter());
            let bound = 2.0 * gamma(design.taps);
            for ((shifted, output), magnitude) in
                y[d..].iter().zip(&reference).zip(convolve_magnitude(&h, &x))
            {
                prop_assert!((f64::from(*shifted) - f64::from(*output)).abs() <= bound * magnitude,
                    "{shifted} against {output}");
            }
        }
    }
}

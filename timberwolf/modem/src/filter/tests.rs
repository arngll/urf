// SPDX-License-Identifier: ISC

mod fir {
    use std::num::NonZeroUsize;

    use crate::filter::*;

    fn taps(len: usize) -> NonZeroUsize {
        NonZeroUsize::new(len).unwrap()
    }

    fn assert_taps(got: &[f32], expected: &[f64]) {
        assert_eq!(got.len(), expected.len());
        for (k, (g, e)) in got.iter().zip(expected).enumerate() {
            assert!((f64::from(*g) - e).abs() <= 1e-7, "tap {k}: {g} against {e}");
        }
    }

    #[test]
    fn a_lowpass_is_the_hamming_windowed_sinc_with_unit_gain_at_dc() {
        assert_taps(
            &lowpass(taps(7), 1400.0, 9600.0, Window::Hamming),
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
            &bandpass(taps(9), 900.0, 2500.0, 7200.0, Window::Hamming),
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
        let response: Vec<f32> =
            [1.0, 0.0, 0.0, 0.0, 0.0].iter().map(|&x| fir.process(x)).collect();
        assert_eq!(response, [0.5, -0.25, 2.0, 0.0, 0.0]);
    }

    #[test]
    fn a_blackman_lowpass_is_the_blackman_windowed_sinc_with_unit_gain_at_dc() {
        assert_taps(
            &lowpass(taps(7), 0.5 / 3.0, 1.0, Window::Blackman),
            &[0.0, 0.025007699, 0.242382311, 0.465219981, 0.242382311, 0.025007699, 0.0],
        );
    }

    #[test]
    fn a_lowpass_of_one_tap_is_unity_under_either_window() {
        assert_eq!(lowpass(taps(1), 1400.0, 9600.0, Window::Hamming), [1.0]);
        assert_eq!(lowpass(taps(1), 1400.0, 9600.0, Window::Blackman), [1.0]);
    }

    #[test]
    fn a_filter_holds_what_it_is_pushed_until_its_output_is_read() {
        let mut fir = Fir::new(&[1.0, 10.0]);
        fir.push(3.0);
        fir.push(4.0);
        assert_eq!(fir.output(), 34.0);
    }
}

mod fir_properties {
    use std::num::NonZeroUsize;

    use proptest::prelude::*;

    use crate::filter::*;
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
            assert_design(&lowpass(NonZeroUsize::new(len).unwrap(), cutoff, sample_rate, Window::Hamming), &reference)?;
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
            assert_design(&bandpass(NonZeroUsize::new(len).unwrap(), low, high, sample_rate, Window::Hamming), &reference)?;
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

mod rrc {
    use crate::filter::*;

    const DEFAULT_ALPHA: f32 = 0.5;
    const DEFAULT_NUM_TAPS: usize = 63;

    const SAMPLE_RATE: f32 = 48000.0;
    const BAUD_RATE: f32 = 9600.0;

    #[test]
    fn coefficient_count_matches_num_taps() {
        assert_eq!(
            rrc(DEFAULT_ALPHA, BAUD_RATE, SAMPLE_RATE, DEFAULT_NUM_TAPS).len(),
            DEFAULT_NUM_TAPS
        );
    }

    #[test]
    fn coefficients_are_symmetric() {
        let coeffs = rrc(DEFAULT_ALPHA, BAUD_RATE, SAMPLE_RATE, DEFAULT_NUM_TAPS);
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
        for (i, &c) in
            rrc(DEFAULT_ALPHA, BAUD_RATE, SAMPLE_RATE, DEFAULT_NUM_TAPS).iter().enumerate()
        {
            assert!(c.is_finite(), "Coefficient {i} is not finite: {c}");
        }
    }

    #[test]
    fn impulse_response_peak_at_center() {
        let mut filter = Fir::new(&rrc(DEFAULT_ALPHA, BAUD_RATE, SAMPLE_RATE, DEFAULT_NUM_TAPS));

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
        let mut filter = Fir::new(&rrc(DEFAULT_ALPHA, BAUD_RATE, SAMPLE_RATE, DEFAULT_NUM_TAPS));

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
        let c1 = rrc(0.2, BAUD_RATE, SAMPLE_RATE, DEFAULT_NUM_TAPS);
        let c2 = rrc(0.8, BAUD_RATE, SAMPLE_RATE, DEFAULT_NUM_TAPS);

        // The coefficients should be different for different alpha values.
        let diff: f32 = c1.iter().zip(c2.iter()).map(|(a, b)| (a - b).abs()).sum();

        assert!(
            diff > 0.1,
            "Expected different coefficients for alpha=0.2 vs 0.8, total diff={diff}"
        );
    }

    #[test]
    fn process_zeroes_gives_zero() {
        let mut filter = Fir::new(&rrc(DEFAULT_ALPHA, BAUD_RATE, SAMPLE_RATE, DEFAULT_NUM_TAPS));
        for _ in 0..100 {
            let out = filter.process(0.0);
            assert!(out.abs() < 1e-10, "Zero input should give zero output, got {out}");
        }
    }

    #[test]
    fn custom_tap_count() {
        // Verify the filter works with a different (even) tap count.
        let taps = rrc(DEFAULT_ALPHA, BAUD_RATE, SAMPLE_RATE, 32);
        assert_eq!(taps.len(), 32);
        // Coefficients should still be finite.
        for &c in &taps {
            assert!(c.is_finite());
        }
    }
}

mod rrc_properties {
    use std::f64::consts::PI;

    use proptest::prelude::*;

    use crate::filter::*;
    use crate::strategy::{self, convolve, convolve_magnitude, gamma, samples};

    const SAMPLE_RATE: f32 = 48000.0;

    #[derive(Debug, Clone, Copy)]
    struct Design {
        alpha: f32,
        baud_rate: f32,
        taps: usize,
    }

    impl Design {
        fn taps(self) -> Vec<f32> {
            crate::filter::rrc(self.alpha, self.baud_rate, SAMPLE_RATE, self.taps)
        }

        fn filter(self) -> Fir {
            Fir::new(&self.taps())
        }
    }

    fn design() -> impl Strategy<Value = Design> {
        (0.1f32..=1.0, 1000.0f32..=16000.0, 5usize..=64)
            .prop_map(|(alpha, baud_rate, half)| Design { alpha, baud_rate, taps: 2 * half + 1 })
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

    /// Returns the filter's taps, as h in y[n] = Σ h[k]·x[n-k].
    fn impulse_response(design: Design) -> Vec<f64> {
        design.taps().iter().map(|&c| f64::from(c)).collect()
    }

    fn run(filter: &mut Fir, x: &[f32]) -> Vec<f32> {
        x.iter().map(|&sample| filter.process(sample)).collect()
    }

    #[test]
    fn the_taps_are_the_rrc_pulse_where_it_is_zero_over_zero() {
        for (alpha, baud_rate) in [(0.25, 9600.0), (1.0 / 3.0, 12000.0), (0.5, 12000.0)] {
            let design = Design { alpha, baud_rate, taps: 63 };
            for (tap, reference) in design.taps().iter().zip(reference_taps(design)) {
                assert!(
                    (f64::from(*tap) - reference).abs() <= 1e-5,
                    "tap {tap} against {reference} at roll-off {alpha}"
                );
            }
        }
    }

    #[test]
    fn the_taps_are_the_rrc_pulse_close_to_where_it_is_zero_over_zero() {
        let design = Design { alpha: 0.5336103, baud_rate: 5616.4497, taps: 11 };
        for (tap, reference) in design.taps().iter().zip(reference_taps(design)) {
            assert!((f64::from(*tap) - reference).abs() <= 1e-7, "tap {tap} against {reference}");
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
            let mut expected = design.taps();
            expected.resize(2 * design.taps, 0.0);
            prop_assert_eq!(response, expected);
        }

        #[test]
        fn the_taps_are_the_unit_energy_rrc_pulse_within_1e_5(design in design()) {
            let taps = design.taps();
            for (tap, reference) in taps.iter().zip(reference_taps(design)) {
                prop_assert!((f64::from(*tap) - reference).abs() <= 1e-5,
                    "tap {tap} against {reference}");
            }
            let n = design.taps;
            for i in 0..n / 2 {
                prop_assert!((taps[i] - taps[n - 1 - i]).abs() <= 1e-6);
            }
            let energy: f64 = taps.iter().map(|&c| f64::from(c).powi(2)).sum();
            prop_assert!((energy - 1.0).abs() <= 1e-5, "energy {energy}");
        }

        #[test]
        fn the_output_is_the_convolution_within_gamma_n(design in design(), x in samples(0..=512)) {
            let mut filter = design.filter();
            let h = impulse_response(design);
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
            let h = impulse_response(design);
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
            let h = impulse_response(design);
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

mod envelope {
    use proptest::prelude::*;

    use crate::filter::Envelope;
    use crate::strategy;

    const RELATIVE_TOLERANCE: f64 = 1e-4;

    fn coefficient() -> impl Strategy<Value = f32> {
        prop::sample::select(vec![0.145, 0.157, 0.290, 0.544])
    }

    fn at_rest(coefficient: f32) -> Envelope<f32> {
        Envelope { attack: coefficient, release: coefficient, level: 0.0 }
    }

    #[test]
    fn a_follower_rises_at_its_attack_and_falls_at_its_release_over_magnitudes() {
        let mut envelope = Envelope { attack: 0.5f32, release: 0.25, level: 0.0 };
        let levels: Vec<f32> = [1.0, 1.0, 0.0, -1.0].map(|sample| envelope.push(sample)).to_vec();
        assert_eq!(levels, [0.5, 0.75, 0.5625, 0.78125]);
        assert_eq!(envelope.level, 0.78125);
    }

    #[test]
    fn a_follower_of_f64_follows_the_same_arithmetic() {
        let mut envelope = Envelope { attack: 0.5f64, release: 0.25, level: 2.0 };
        assert_eq!(envelope.push(-1.0), 1.75);
        assert_eq!(envelope.push(4.0), 2.875);
    }

    proptest! {
        #![proptest_config(strategy::config())]

        #[test]
        fn the_envelope_stays_between_zero_and_the_largest_magnitude_so_far(
            coefficient in coefficient(),
            x in prop::collection::vec(-10.0f32..=10.0, 1..=2048),
        ) {
            let mut envelope = at_rest(coefficient);
            let mut high = 0.0f32;
            for sample in x {
                high = high.max(sample.abs());
                let level = envelope.push(sample);
                prop_assert!((0.0..=high).contains(&level), "envelope {level} over {high}");
            }
        }

        #[test]
        fn a_constant_magnitude_is_approached_at_the_attack_rate(
            coefficient in coefficient(),
            magnitude in 1e-3f32..=10.0,
            signs in prop::collection::vec(any::<bool>(), 1..=2048),
        ) {
            let mut envelope = at_rest(coefficient);
            let keep = 1.0 - f64::from(coefficient);
            for (n, positive) in signs.into_iter().enumerate() {
                let level = envelope.push(if positive { magnitude } else { -magnitude });
                let expected = f64::from(magnitude) * (1.0 - keep.powi(n as i32 + 1));
                prop_assert!((f64::from(level) - expected).abs() <= RELATIVE_TOLERANCE * expected,
                    "sample {n}: {level} against {expected}");
            }
        }

        #[test]
        fn an_input_never_weaker_than_another_never_has_the_lower_envelope(
            coefficient in coefficient(),
            pairs in prop::collection::vec((-1.0f32..=1.0, 0.0f32..=1.0), 1..=2048),
        ) {
            let (mut stronger, mut weaker) = (at_rest(coefficient), at_rest(coefficient));
            for (n, (sample, fraction)) in pairs.into_iter().enumerate() {
                let (high, low) = (stronger.push(sample), weaker.push(sample * fraction));
                prop_assert!(high >= low, "sample {n}: {high} under {low}");
            }
        }
    }
}

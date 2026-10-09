// SPDX-License-Identifier: ISC

#[path = "../src/bin/channel/impairment.rs"]
mod impairment;

use twmodem::iq::Iq;

fn exact(samples: &[Iq], expected: &[(f32, f32)]) {
    assert_eq!(samples.len(), expected.len());
    for (sample, &(re, im)) in samples.iter().zip(expected) {
        assert!(
            (*sample - Iq::new(re, im)).norm() < 1e-5,
            "{sample:?} != ({re}, {im})"
        );
    }
}

#[test]
fn frequency_translation_rotates_positive_and_negative_offsets() {
    let samples = vec![Iq::new(1.0, 0.0); 5];
    exact(
        &impairment::frequency(&samples, 12000.0, 48000.0),
        &[(1.0, 0.0), (0.0, 1.0), (-1.0, 0.0), (0.0, -1.0), (1.0, 0.0)],
    );
    exact(
        &impairment::frequency(&samples, -12000.0, 48000.0),
        &[(1.0, 0.0), (0.0, -1.0), (-1.0, 0.0), (0.0, 1.0), (1.0, 0.0)],
    );
}

#[test]
fn analytic_tone_has_one_positive_frequency_and_preserves_dc_and_nyquist() {
    exact(
        &impairment::analytic(&[1.0, 0.0, -1.0, 0.0]),
        &[(1.0, 0.0), (0.0, 1.0), (-1.0, 0.0), (0.0, -1.0)],
    );
    exact(
        &impairment::analytic(&[2.0, 2.0, 2.0, 2.0]),
        &[(2.0, 0.0); 4],
    );
    exact(
        &impairment::analytic(&[1.0, -1.0, 1.0, -1.0]),
        &[(1.0, 0.0), (-1.0, 0.0), (1.0, 0.0), (-1.0, 0.0)],
    );
    exact(
        &impairment::analytic(&[1.0, -0.5, -0.5]),
        &[(1.0, 0.0), (-0.5, 0.8660254), (-0.5, -0.8660254)],
    );
    assert!(impairment::analytic(&[]).is_empty());
}

#[test]
fn drift_resamples_both_components_with_the_stated_clock_sign() {
    let samples: Vec<_> = (0..5).map(|n| Iq::new(n as f32, -(n as f32))).collect();
    exact(
        &impairment::drift(&samples, 250000.0),
        &[(0.0, 0.0), (1.25, -1.25), (2.5, -2.5), (3.75, -3.75)],
    );
    exact(
        &impairment::drift(&samples, -500000.0),
        &[
            (0.0, 0.0),
            (0.5, -0.5),
            (1.0, -1.0),
            (1.5, -1.5),
            (2.0, -2.0),
            (2.5, -2.5),
            (3.0, -3.0),
            (3.5, -3.5),
            (4.0, -4.0),
        ],
    );
    assert_eq!(impairment::drift(&samples, 0.0), samples);
    assert!(impairment::drift(&[], 100.0).is_empty());
}

#[test]
fn deemphasis_has_the_exact_single_pole_impulse_response() {
    let samples = [Iq::new(1.0, 0.0), Iq::new(0.0, 0.0), Iq::new(0.0, 0.0)];
    exact(
        &impairment::deemphasis(&samples, 0.5),
        &[(0.5, 0.0), (0.25, 0.0), (0.125, 0.0)],
    );
}

fn noise_power(complex: bool) -> (f64, f64, f64, f64) {
    let samples = vec![Iq::new(1.0, 0.0); 65536];
    let first = impairment::noise(&samples, 10.0, complex, 42);
    assert_eq!(first, impairment::noise(&samples, 10.0, complex, 42));
    let mut sum = [0.0; 4];
    for sample in first {
        let re = f64::from(sample.re) - 1.0;
        let im = f64::from(sample.im);
        sum[0] += re;
        sum[1] += im;
        sum[2] += re * re;
        sum[3] += im * im;
    }
    (
        sum[0] / 65536.0,
        sum[1] / 65536.0,
        sum[2] / 65536.0,
        sum[3] / 65536.0,
    )
}

#[test]
fn real_awgn_has_seeded_zero_mean_and_requested_signal_to_noise_ratio() {
    let (re, im, rp, ip) = noise_power(false);
    assert!(re.abs() < 0.004);
    assert_eq!(im, 0.0);
    assert!((rp - 0.1).abs() < 0.003, "{rp}");
    assert_eq!(ip, 0.0);
}

#[test]
fn complex_awgn_splits_the_requested_power_between_independent_components() {
    let (re, im, rp, ip) = noise_power(true);
    assert!(re.abs() < 0.004 && im.abs() < 0.004);
    assert!((rp - 0.05).abs() < 0.002, "{rp}");
    assert!((ip - 0.05).abs() < 0.002, "{ip}");
}

#[test]
fn awgn_draws_from_the_seed_it_is_given() {
    use rand_chacha::{ChaCha8Rng, rand_core::SeedableRng};
    use rand_distr::{Distribution, StandardNormal};
    let samples = vec![Iq::new(1.0, 0.0); 2];
    let sigma = (1.0_f64 / (10.0_f64.powf(1.0) * 2.0)).sqrt() as f32;
    for seed in [7, 42] {
        let mut rng = ChaCha8Rng::seed_from_u64(seed);
        let draws: Vec<f32> = (0..4).map(|_| StandardNormal.sample(&mut rng)).collect();
        assert_eq!(
            impairment::noise(&samples, 10.0, true, seed),
            vec![
                Iq::new(1.0 + draws[0] * sigma, draws[1] * sigma),
                Iq::new(1.0 + draws[2] * sigma, draws[3] * sigma),
            ],
            "seed {seed}"
        );
    }
}

#[test]
fn each_keying_turns_by_a_phase_drawn_from_its_own_stream_of_the_seed() {
    use rand_chacha::{
        ChaCha8Rng,
        rand_core::{RngCore, SeedableRng},
    };
    for seed in [7, 42] {
        let mut rng = ChaCha8Rng::seed_from_u64(seed);
        rng.set_stream(1);
        let expected: Vec<f64> = (0..4)
            .map(|_| (rng.next_u64() >> 11) as f64 / (1u64 << 53) as f64 * std::f64::consts::TAU)
            .collect();
        assert_eq!(impairment::phases(seed, 4), expected, "seed {seed}");
    }
    assert_ne!(impairment::phases(7, 4), impairment::phases(42, 4));
}

#[test]
fn a_turn_rotates_every_sample_by_its_phase() {
    exact(
        &impairment::turn(
            &[Iq::new(1.0, 0.0), Iq::new(0.0, 2.0)],
            std::f64::consts::FRAC_PI_2,
        ),
        &[(0.0, 1.0), (-2.0, 0.0)],
    );
}

//! AFSK 1200 pipeline benchmarks.
//!
//! Measures the full demodulator, whose hot path runs once per sample, in
//! different configurations.  The difference between two configurations is
//! the cost of the stage that only one of them has (correlator,
//! pre-emphasis, DC block, AGC, clock recovery).
//!
//! Run with:  cargo bench -p twmodem --bench afsk

use std::f32::consts::PI;
use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};

use twmodem::pipeline::{
    CondSpec, CorrSpec, DiscSpec, Discriminator, PathSpec, Pipeline, afsk_diversity_specs,
    afsk_single_path,
};

const SR: f32 = 48000.0;
const BAUD: f32 = 1200.0;
const CHUNK: usize = 1024;

fn demod(path: PathSpec) -> Pipeline {
    Pipeline::from_specs(&[path], SR)
}

fn conditioned(dc_block: bool, agc: bool, pre_emphasis: bool) -> PathSpec {
    PathSpec { cond: CondSpec { dc_block, agc, pre_emphasis }, ..afsk_single_path(SR) }
}

/// Synthetic AFSK audio: alternating mark/space tones.
fn afsk_chunk(n: usize) -> Vec<f32> {
    let spb = (SR / BAUD) as usize;
    (0..n)
        .map(|i| {
            let freq = if (i / spb).is_multiple_of(2) { 1200.0 } else { 2200.0 };
            (2.0 * PI * freq * i as f32 / SR).sin() * 0.5
        })
        .collect()
}

fn bench_demod_baseline(c: &mut Criterion) {
    let samples = afsk_chunk(CHUNK);

    // Baseline: correlator + DPLL, no conditioning.
    c.bench_function("afsk/demod_baseline_1024", |b| {
        let mut d = demod(afsk_single_path(SR));
        b.iter(|| black_box(d.process(&samples)[0].len()));
    });
}

fn bench_demod_with_preemph(c: &mut Criterion) {
    let samples = afsk_chunk(CHUNK);

    // The baseline with pre-emphasis.  The extra time is the cost of the
    // pre-emphasis filter.
    c.bench_function("afsk/demod_preemph_1024", |b| {
        let mut d = demod(conditioned(false, false, true));
        b.iter(|| black_box(d.process(&samples)[0].len()));
    });
}

fn bench_demod_with_dc_block(c: &mut Criterion) {
    let samples = afsk_chunk(CHUNK);

    // The baseline with the DC blocker.  The extra time is the cost of the
    // DC blocker.
    c.bench_function("afsk/demod_dc_block_1024", |b| {
        let mut d = demod(conditioned(true, false, false));
        b.iter(|| black_box(d.process(&samples)[0].len()));
    });
}

fn bench_demod_with_agc(c: &mut Criterion) {
    let samples = afsk_chunk(CHUNK);

    // The baseline with AGC.  The extra time is the cost of the AGC.
    c.bench_function("afsk/demod_agc_1024", |b| {
        let mut d = demod(conditioned(false, true, false));
        b.iter(|| black_box(d.process(&samples)[0].len()));
    });
}

fn bench_demod_with_all_conditioning(c: &mut Criterion) {
    let samples = afsk_chunk(CHUNK);

    // Everything enabled: DC block + AGC + pre-emphasis + correlator + DPLL.
    c.bench_function("afsk/demod_all_cond_1024", |b| {
        let mut d = demod(conditioned(true, true, true));
        b.iter(|| black_box(d.process(&samples)[0].len()));
    });
}

fn bench_demod_envelope(c: &mut Criterion) {
    let samples = afsk_chunk(CHUNK);

    // The envelope discriminator, which has bandpass filters and envelope
    // detectors.  Comparing this with the baseline, which uses the
    // correlator, shows the difference in cost between the two.
    c.bench_function("afsk/demod_envelope_1024", |b| {
        let mut d = demod(PathSpec {
            disc: DiscSpec { discriminator: Discriminator::Envelope { q: 2.0 }, lowpass: false },
            ..afsk_single_path(SR)
        });
        b.iter(|| black_box(d.process(&samples)[0].len()));
    });
}

fn bench_demod_wide_window(c: &mut Criterion) {
    let samples = afsk_chunk(CHUNK);
    let single = afsk_single_path(SR);
    let wide = ((single.corr.window_len as f32) * 1.5) as usize;

    // A wider correlator window (12 taps, not 8) gives the SIMD code more
    // work.
    c.bench_function("afsk/demod_wide_window_1024", |b| {
        let mut d = demod(PathSpec {
            corr: CorrSpec { window_len: wide, ..single.corr.clone() },
            ..single.clone()
        });
        b.iter(|| black_box(d.process(&samples)[0].len()));
    });
}

fn bench_pipeline(c: &mut Criterion) {
    let samples = afsk_chunk(CHUNK);
    let one_path = afsk_diversity_specs(SR)[..1].to_vec();

    c.bench_function("afsk/pipeline_1path_1024", |b| {
        let mut p = Pipeline::from_specs(&one_path, SR);
        b.iter(|| {
            let r = p.process(black_box(&samples));
            black_box(r.iter().map(|v| v.len()).sum::<usize>())
        });
    });

    // Every path of the production diversity configuration.
    let every_path = afsk_diversity_specs(SR);

    c.bench_function("afsk/pipeline_every_path_1024", |b| {
        let mut p = Pipeline::from_specs(&every_path, SR);
        b.iter(|| {
            let r = p.process(black_box(&samples));
            black_box(r.iter().map(|v| v.len()).sum::<usize>())
        });
    });
}

fn bench_chunk_scaling(c: &mut Criterion) {
    for &size in &[256, 512, 1024, 2048, 4096] {
        let samples = afsk_chunk(size);
        c.bench_function(&format!("afsk/demod_baseline_{size}"), |b| {
            let mut d = demod(afsk_single_path(SR));
            b.iter(|| black_box(d.process(&samples)[0].len()));
        });
    }
}

criterion_group!(
    benches,
    bench_demod_baseline,
    bench_demod_with_preemph,
    bench_demod_with_dc_block,
    bench_demod_with_agc,
    bench_demod_with_all_conditioning,
    bench_demod_envelope,
    bench_demod_wide_window,
    bench_pipeline,
    bench_chunk_scaling,
);
criterion_main!(benches);

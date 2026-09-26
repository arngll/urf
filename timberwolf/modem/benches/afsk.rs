//! AFSK 1200 pipeline benchmarks.
//!
//! Profiles the per-sample hot path by benchmarking the full demodulator
//! with different configurations.  Differential comparison isolates the
//! cost of individual stages (correlator, pre-emphasis, DC block, AGC,
//! clock recovery).
//!
//! Run with:  cargo bench -p twmodem --bench afsk

use std::f32::consts::PI;

use criterion::{Criterion, black_box, criterion_group, criterion_main};

use twmodem::afsk::{Afsk1200DemodBuilder, DiscriminatorType};
use twmodem::pipeline::{CondSpec, CorrSpec, PathSpec, Pipeline, TimingSpec};

const SR: f32 = 48000.0;
const BAUD: f32 = 1200.0;
const CHUNK: usize = 1024;

/// Synthetic AFSK audio: alternating mark/space tones.
fn afsk_chunk(n: usize) -> Vec<f32> {
    let spb = (SR / BAUD) as usize;
    (0..n)
        .map(|i| {
            let freq = if (i / spb).is_multiple_of(2) {
                1200.0
            } else {
                2200.0
            };
            (2.0 * PI * freq * i as f32 / SR).sin() * 0.5
        })
        .collect()
}

// ---------- Full demod variants (differential profiling) ----------

fn bench_demod_baseline(c: &mut Criterion) {
    let samples = afsk_chunk(CHUNK);

    // Baseline: correlator + DPLL, no conditioning.
    c.bench_function("afsk/demod_baseline_1024", |b| {
        let mut d = Afsk1200DemodBuilder::new(SR).build();
        b.iter(|| black_box(d.process(&samples)));
    });
}

fn bench_demod_with_preemph(c: &mut Criterion) {
    let samples = afsk_chunk(CHUNK);

    // Baseline + pre-emphasis.  Delta = pre-emphasis cost.
    c.bench_function("afsk/demod_preemph_1024", |b| {
        let mut d = Afsk1200DemodBuilder::new(SR).pre_emphasis(true).build();
        b.iter(|| black_box(d.process(&samples)));
    });
}

fn bench_demod_with_dc_block(c: &mut Criterion) {
    let samples = afsk_chunk(CHUNK);

    // Baseline + DC block.  Delta = DC blocker cost.
    c.bench_function("afsk/demod_dc_block_1024", |b| {
        let mut d = Afsk1200DemodBuilder::new(SR).dc_block(true).build();
        b.iter(|| black_box(d.process(&samples)));
    });
}

fn bench_demod_with_agc(c: &mut Criterion) {
    let samples = afsk_chunk(CHUNK);

    // Baseline + AGC.  Delta = AGC cost.
    c.bench_function("afsk/demod_agc_1024", |b| {
        let mut d = Afsk1200DemodBuilder::new(SR).agc(true).build();
        b.iter(|| black_box(d.process(&samples)));
    });
}

fn bench_demod_with_all_conditioning(c: &mut Criterion) {
    let samples = afsk_chunk(CHUNK);

    // Everything enabled: DC block + AGC + pre-emphasis + correlator + DPLL.
    c.bench_function("afsk/demod_all_cond_1024", |b| {
        let mut d = Afsk1200DemodBuilder::new(SR)
            .dc_block(true)
            .agc(true)
            .pre_emphasis(true)
            .build();
        b.iter(|| black_box(d.process(&samples)));
    });
}

fn bench_demod_mueller_muller(c: &mut Criterion) {
    let samples = afsk_chunk(CHUNK);

    // CorrelatorMM: correlator + Mueller & Müller timing.
    // Compare to baseline (correlator + DPLL) to see timing recovery cost.
    c.bench_function("afsk/demod_mm_1024", |b| {
        let mut d = Afsk1200DemodBuilder::new(SR)
            .discriminator(DiscriminatorType::CorrelatorMM)
            .build();
        b.iter(|| black_box(d.process(&samples)));
    });
}

fn bench_demod_envelope(c: &mut Criterion) {
    let samples = afsk_chunk(CHUNK);

    // Envelope discriminator: bandpass filters + envelope detection.
    // Compare to baseline (correlator) to see discriminator cost difference.
    c.bench_function("afsk/demod_envelope_1024", |b| {
        let mut d = Afsk1200DemodBuilder::new(SR)
            .discriminator(DiscriminatorType::Envelope)
            .build();
        b.iter(|| black_box(d.process(&samples)));
    });
}

fn bench_demod_wide_window(c: &mut Criterion) {
    let samples = afsk_chunk(CHUNK);
    let wide = ((SR / BAUD) * 1.5) as usize;

    // Wider correlator window (60 vs 40 taps) = more SIMD work.
    c.bench_function("afsk/demod_wide_window_1024", |b| {
        let mut d = Afsk1200DemodBuilder::new(SR).window_len(wide).build();
        b.iter(|| black_box(d.process(&samples)));
    });
}

// ---------- Shared pipeline ----------

fn bench_pipeline(c: &mut Criterion) {
    let samples = afsk_chunk(CHUNK);
    let win_def = (SR / BAUD) as usize;
    let win_wide = ((SR / BAUD) * 1.5) as usize;
    let win_long = ((SR / BAUD) * 1.25) as usize;

    let flat = CondSpec {
        dc_block: false,
        agc: false,
        pre_emphasis: false,
    };
    let deemph = CondSpec {
        dc_block: false,
        agc: false,
        pre_emphasis: true,
    };

    // Single path baseline.
    let one_path = vec![PathSpec {
        cond: flat.clone(),
        corr: CorrSpec {
            window_len: win_def,
        },
        timing: TimingSpec {
            phase_correction: 0.07,
        },
    }];

    c.bench_function("afsk/pipeline_1path_1024", |b| {
        let mut p = Pipeline::from_specs(&one_path, SR);
        b.iter(|| {
            let r = p.process(black_box(&samples));
            black_box(r.iter().map(|v| v.len()).sum::<usize>())
        });
    });

    // Full 6-path diversity (production configuration).
    let six_paths = vec![
        PathSpec {
            cond: flat.clone(),
            corr: CorrSpec {
                window_len: win_def,
            },
            timing: TimingSpec {
                phase_correction: 0.07,
            },
        },
        PathSpec {
            cond: flat.clone(),
            corr: CorrSpec {
                window_len: win_def,
            },
            timing: TimingSpec {
                phase_correction: 0.10,
            },
        },
        PathSpec {
            cond: flat.clone(),
            corr: CorrSpec {
                window_len: win_wide,
            },
            timing: TimingSpec {
                phase_correction: 0.07,
            },
        },
        PathSpec {
            cond: flat.clone(),
            corr: CorrSpec {
                window_len: win_long,
            },
            timing: TimingSpec {
                phase_correction: 0.05,
            },
        },
        PathSpec {
            cond: deemph.clone(),
            corr: CorrSpec {
                window_len: win_def,
            },
            timing: TimingSpec {
                phase_correction: 0.07,
            },
        },
        PathSpec {
            cond: deemph.clone(),
            corr: CorrSpec {
                window_len: win_long,
            },
            timing: TimingSpec {
                phase_correction: 0.07,
            },
        },
    ];

    c.bench_function("afsk/pipeline_6path_1024", |b| {
        let mut p = Pipeline::from_specs(&six_paths, SR);
        b.iter(|| {
            let r = p.process(black_box(&samples));
            black_box(r.iter().map(|v| v.len()).sum::<usize>())
        });
    });
}

// ---------- Chunk size scaling ----------

fn bench_chunk_scaling(c: &mut Criterion) {
    for &size in &[256, 512, 1024, 2048, 4096] {
        let samples = afsk_chunk(size);
        c.bench_function(&format!("afsk/demod_baseline_{size}"), |b| {
            let mut d = Afsk1200DemodBuilder::new(SR).build();
            b.iter(|| black_box(d.process(&samples)));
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
    bench_demod_mueller_muller,
    bench_demod_envelope,
    bench_demod_wide_window,
    bench_pipeline,
    bench_chunk_scaling,
);
criterion_main!(benches);

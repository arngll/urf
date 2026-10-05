//! G3RUH 9600 pipeline benchmarks.
//!
//! Profiles the demodulator by comparing configurations that enable or
//! disable individual stages.  The cost of each component (RRC filter,
//! polyphase interpolator, DC block) is the difference between configs.
//!
//! Run with:  cargo bench -p twmodem --bench g3ruh

use criterion::{Criterion, black_box, criterion_group, criterion_main};

use twmodem::g3ruh::rrc_filter::RrcFilter;
use twmodem::g3ruh::{G3ruh9600Demod, G3ruh9600DemodBuilder, TimingRecovery};

const SR: f32 = 48000.0;
const BAUD: f32 = 9600.0;
const CHUNK: usize = 1024;

/// Synthetic G3RUH baseband: pseudo-random NRZ with transitions.
fn g3ruh_chunk(n: usize) -> Vec<f32> {
    let spb = (SR / BAUD) as usize;
    (0..n)
        .map(|i| {
            let sym_idx = i / spb;
            let base = if (sym_idx * 7 + 3) % 11 > 5 {
                0.4
            } else {
                -0.4
            };
            let phase = (i % spb) as f32 / spb as f32;
            let next = if ((sym_idx + 1) * 7 + 3) % 11 > 5 {
                0.4
            } else {
                -0.4
            };
            base + (next - base) * phase * phase
        })
        .collect()
}

// ---------- Full demod variants ----------

fn bench_demod_zc(c: &mut Criterion) {
    let samples = g3ruh_chunk(CHUNK);

    // Default: DC block + polyphase 3x + zero-crossing DPLL (no RRC).
    c.bench_function("g3ruh/demod_zc_1024", |b| {
        let mut d = G3ruh9600Demod::new(SR);
        b.iter(|| black_box(d.process(&samples)));
    });
}

fn bench_demod_zc_rrc(c: &mut Criterion) {
    let samples = g3ruh_chunk(CHUNK);

    // ZC + matched RRC.  Delta from demod_zc = RRC filter cost.
    c.bench_function("g3ruh/demod_zc_rrc_1024", |b| {
        let mut d = G3ruh9600DemodBuilder::new(SR).matched_rrc(true).build();
        b.iter(|| black_box(d.process(&samples)));
    });
}

fn bench_demod_mm(c: &mut Criterion) {
    let samples = g3ruh_chunk(CHUNK);

    // Mueller & Müller: DC block + M&M (no polyphase, no DPLL).
    // Delta from demod_zc = polyphase + DPLL cost minus M&M cost.
    c.bench_function("g3ruh/demod_mm_1024", |b| {
        let mut d = G3ruh9600DemodBuilder::new(SR)
            .timing(TimingRecovery::MuellerMuller)
            .build();
        b.iter(|| black_box(d.process(&samples)));
    });
}

fn bench_demod_mm_rrc(c: &mut Criterion) {
    let samples = g3ruh_chunk(CHUNK);

    // M&M + RRC.  Compare to demod_mm for RRC cost, or to demod_zc_rrc
    // for polyphase vs M&M timing recovery cost.
    c.bench_function("g3ruh/demod_mm_rrc_1024", |b| {
        let mut d = G3ruh9600DemodBuilder::new(SR)
            .timing(TimingRecovery::MuellerMuller)
            .matched_rrc(true)
            .build();
        b.iter(|| black_box(d.process(&samples)));
    });
}

// ---------- Standalone RRC filter ----------

fn bench_rrc_filter(c: &mut Criterion) {
    let samples = g3ruh_chunk(CHUNK);

    // RRC filter at the RX-side tap count (21 taps).
    c.bench_function("g3ruh/rrc_21tap_1024", |b| {
        let mut rrc = RrcFilter::new(0.5, BAUD, SR, 21);
        b.iter(|| {
            for &s in &samples {
                black_box(rrc.process(s));
            }
        });
    });

    // TX-side RRC (63 taps) for comparison.
    c.bench_function("g3ruh/rrc_63tap_1024", |b| {
        let mut rrc = RrcFilter::new(0.5, BAUD, SR, 63);
        b.iter(|| {
            for &s in &samples {
                black_box(rrc.process(s));
            }
        });
    });
}

// ---------- Chunk size scaling ----------

fn bench_chunk_scaling(c: &mut Criterion) {
    for &size in &[256, 512, 1024, 2048, 4096] {
        let samples = g3ruh_chunk(size);
        c.bench_function(&format!("g3ruh/demod_zc_{size}"), |b| {
            let mut d = G3ruh9600Demod::new(SR);
            b.iter(|| black_box(d.process(&samples)));
        });
    }
}

// ---------- DPLL tuning exploration ----------

fn bench_dpll_correction(c: &mut Criterion) {
    let samples = g3ruh_chunk(CHUNK);

    for &corr in &[0.04, 0.08, 0.12, 0.20] {
        c.bench_function(&format!("g3ruh/demod_dpll_{corr:.2}_1024"), |b| {
            let mut d = G3ruh9600DemodBuilder::new(SR).dpll_correction(corr).build();
            b.iter(|| black_box(d.process(&samples)));
        });
    }
}

criterion_group!(
    benches,
    bench_demod_zc,
    bench_demod_zc_rrc,
    bench_demod_mm,
    bench_demod_mm_rrc,
    bench_rrc_filter,
    bench_chunk_scaling,
    bench_dpll_correction,
);
criterion_main!(benches);

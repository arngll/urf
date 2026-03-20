//! End-to-end latency: audio chunk to decoded frame.
//!
//! Measures the complete DSP pipeline from audio samples to L2 frame
//! extraction.  Generates AFSK or G3RUH audio via TX, then runs the
//! full demod → NRZI → L2 decode chain and reports per-chunk and
//! per-frame latencies.
//!
//! This captures the same processing path as the daemon's run_afsk_pipeline
//! and run_g3ruh without the async/broadcast/gRPC overhead.
//!
//! Run with:  cargo bench -p testutil --bench latency

use criterion::{Criterion, black_box, criterion_group, criterion_main};

use twl2::hdlc::HdlcDecoder;
use twl2::hdlc_encode::hdlc_encode;
use twmodem::afsk::Afsk1200Demod;
use twmodem::afsk::tx::Afsk1200Tx;
use twmodem::g3ruh::G3ruh9600Demod;
use twmodem::g3ruh::descrambler::G3ruhDescrambler;
use twmodem::g3ruh::tx::G3ruh9600Tx;
use twmodem::nrzi::NrziDecoder;
use twmodem::pipeline::{CondSpec, CorrSpec, PathSpec, Pipeline, TimingSpec};

const SR: f32 = 48000.0;
const CHUNK: usize = 1024;

/// Generate an AFSK audio stream containing HDLC frames.
///
/// Returns (audio_samples, expected_frame_count).
fn afsk_hdlc_audio(num_frames: usize) -> (Vec<f32>, usize) {
    let mut tx = Afsk1200Tx::new(SR);
    let mut all_samples = Vec::new();

    // Preamble flags for clock sync.
    let preamble_bits: Vec<bool> = (0..200).map(|i| i % 2 == 0).collect();
    all_samples.extend(tx.encode_bits(&preamble_bits));

    for i in 0..num_frames {
        // Encode an HDLC frame.
        let payload: Vec<u8> = (0..32).map(|j| ((i * 7 + j * 3) % 256) as u8).collect();
        let mut hdlc_buf = [0u8; 512];
        let n = hdlc_encode(&payload, &mut hdlc_buf).unwrap();
        let hdlc_bytes = &hdlc_buf[..n];

        // Convert bytes to bits (MSB first) then to NRZI-encoded symbols.
        let bits: Vec<bool> = hdlc_bytes
            .iter()
            .flat_map(|&byte| (0..8).rev().map(move |bit| (byte >> bit) & 1 == 1))
            .collect();

        all_samples.extend(tx.encode_bits(&bits));

        // Inter-frame gap.
        let gap_bits: Vec<bool> = (0..40).map(|i| i % 2 == 0).collect();
        all_samples.extend(tx.encode_bits(&gap_bits));
    }

    (all_samples, num_frames)
}

/// Full AFSK pipeline: audio → demod → NRZI → HDLC decode.
fn afsk_decode_pipeline(audio: &[f32]) -> usize {
    let mut demod = Afsk1200Demod::new(SR);
    let mut nrzi = NrziDecoder::new();
    let mut hdlc = HdlcDecoder::new();
    let mut hdlc_buf = [0u8; 4096];
    let mut frames_decoded = 0usize;

    for chunk in audio.chunks(CHUNK) {
        let symbols = demod.process(chunk);
        for sym in symbols {
            let bit = nrzi.decode(sym);
            match hdlc.push_bit(bit, &mut hdlc_buf) {
                Ok(Some(_frame)) => frames_decoded += 1,
                Ok(None) => {}
                Err(_) => hdlc = HdlcDecoder::new(),
            }
        }
    }

    frames_decoded
}

/// Full AFSK pipeline via shared Pipeline (6-path diversity).
fn afsk_pipeline_decode(audio: &[f32]) -> usize {
    let win_def = (SR / 1200.0) as usize;
    let win_wide = ((SR / 1200.0) * 1.5) as usize;
    let win_long = ((SR / 1200.0) * 1.25) as usize;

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
    let specs = vec![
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

    let mut pipeline = Pipeline::from_specs(&specs, SR);
    let num_paths = pipeline.num_paths();
    let mut nrzis: Vec<NrziDecoder> = (0..num_paths).map(|_| NrziDecoder::new()).collect();
    let mut hdlcs: Vec<HdlcDecoder> = (0..num_paths).map(|_| HdlcDecoder::new()).collect();
    let mut hdlc_buf = [0u8; 4096];
    let mut frames_decoded = 0usize;

    for chunk in audio.chunks(CHUNK) {
        let path_syms = pipeline.process(chunk);
        for (i, syms) in path_syms.iter().enumerate() {
            for &sym in syms {
                let bit = nrzis[i].decode(sym);
                match hdlcs[i].push_bit(bit, &mut hdlc_buf) {
                    Ok(Some(_frame)) => frames_decoded += 1,
                    Ok(None) => {}
                    Err(_) => hdlcs[i] = HdlcDecoder::new(),
                }
            }
        }
    }

    frames_decoded
}

// ---------- Benchmarks ----------

fn bench_afsk_e2e_single(c: &mut Criterion) {
    let (audio, _) = afsk_hdlc_audio(10);

    c.bench_function("e2e/afsk_single_path", |b| {
        b.iter(|| black_box(afsk_decode_pipeline(black_box(&audio))));
    });
}

fn bench_afsk_e2e_diversity(c: &mut Criterion) {
    let (audio, _) = afsk_hdlc_audio(10);

    c.bench_function("e2e/afsk_6path_diversity", |b| {
        b.iter(|| black_box(afsk_pipeline_decode(black_box(&audio))));
    });
}

fn bench_afsk_per_chunk_latency(c: &mut Criterion) {
    let (audio, _) = afsk_hdlc_audio(5);

    // Measure individual chunk processing time (not throughput).
    c.bench_function("e2e/afsk_chunk_latency_1024", |b| {
        let chunk = &audio[..CHUNK.min(audio.len())];
        let mut demod = Afsk1200Demod::new(SR);
        let mut nrzi = NrziDecoder::new();
        let mut hdlc = HdlcDecoder::new();
        let mut hdlc_buf = [0u8; 4096];

        b.iter(|| {
            let symbols = demod.process(black_box(chunk));
            for sym in symbols {
                let bit = nrzi.decode(sym);
                let _ = hdlc.push_bit(bit, &mut hdlc_buf);
            }
        });
    });
}

fn bench_g3ruh_e2e(c: &mut Criterion) {
    // Generate G3RUH audio with HDLC frames.
    let mut tx = G3ruh9600Tx::new(SR);
    let mut all_audio = Vec::new();

    // Preamble.
    let preamble: Vec<bool> = (0..500).map(|i| i % 2 == 0).collect();
    all_audio.extend(tx.encode_bits(&preamble));

    for i in 0..10 {
        let payload: Vec<u8> = (0..32).map(|j| ((i * 7 + j * 3) % 256) as u8).collect();
        let mut hdlc_buf = [0u8; 512];
        let n = hdlc_encode(&payload, &mut hdlc_buf).unwrap();
        let hdlc_bytes = &hdlc_buf[..n];
        let bits: Vec<bool> = hdlc_bytes
            .iter()
            .flat_map(|&byte| (0..8).rev().map(move |bit| (byte >> bit) & 1 == 1))
            .collect();
        all_audio.extend(tx.encode_bits(&bits));
        let gap: Vec<bool> = (0..100).map(|i| i % 2 == 0).collect();
        all_audio.extend(tx.encode_bits(&gap));
    }

    c.bench_function("e2e/g3ruh_single_path", |b| {
        b.iter(|| {
            let mut demod = G3ruh9600Demod::new(SR);
            let mut descrambler = G3ruhDescrambler::new();
            let mut nrzi = NrziDecoder::new();
            let mut hdlc = HdlcDecoder::new();
            let mut hdlc_buf = [0u8; 4096];
            let mut frames = 0usize;

            for chunk in all_audio.chunks(CHUNK) {
                let symbols = demod.process(chunk);
                for sym in symbols {
                    let d = descrambler.descramble_bit(sym);
                    let bit = nrzi.decode(d);
                    match hdlc.push_bit(bit, &mut hdlc_buf) {
                        Ok(Some(_)) => frames += 1,
                        Ok(None) => {}
                        Err(_) => hdlc = HdlcDecoder::new(),
                    }
                }
            }

            black_box(frames)
        });
    });
}

fn bench_g3ruh_chunk_latency(c: &mut Criterion) {
    // Generate enough audio for a single chunk.
    let mut tx = G3ruh9600Tx::new(SR);
    let bits: Vec<bool> = (0..200).map(|i| i % 2 == 0).collect();
    let audio = tx.encode_bits(&bits);
    let chunk = &audio[..CHUNK.min(audio.len())];

    c.bench_function("e2e/g3ruh_chunk_latency_1024", |b| {
        let mut demod = G3ruh9600Demod::new(SR);
        let mut descrambler = G3ruhDescrambler::new();
        let mut nrzi = NrziDecoder::new();
        let mut hdlc = HdlcDecoder::new();
        let mut hdlc_buf = [0u8; 4096];

        b.iter(|| {
            let symbols = demod.process(black_box(chunk));
            for sym in symbols {
                let d = descrambler.descramble_bit(sym);
                let bit = nrzi.decode(d);
                let _ = hdlc.push_bit(bit, &mut hdlc_buf);
            }
        });
    });
}

criterion_group!(
    benches,
    bench_afsk_e2e_single,
    bench_afsk_e2e_diversity,
    bench_afsk_per_chunk_latency,
    bench_g3ruh_e2e,
    bench_g3ruh_chunk_latency,
);
criterion_main!(benches);

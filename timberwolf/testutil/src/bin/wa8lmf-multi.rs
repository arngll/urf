//! Multi-demodulator benchmark: run all configs, dedup by frame content.
//!
//! This simulates the multi-demod fan-out architecture where multiple
//! demodulator variants process the same audio and a combiner deduplicates
//! frames by content hash.
//!
//! Usage: cargo run -p testutil --release --bin wa8lmf-multi -- testdata/audio/wa8lmf01.wav

use std::collections::HashSet;
use std::env;
use std::path::Path;

use hound::WavReader;
use twl2::hdlc::HdlcDecoder;
use twmodem::nrzi::NrziDecoder;
#[allow(unused_imports)]
use twmodem::pipeline::{CondSpec, CorrSpec, PathSpec, Pipeline, TimingSpec, afsk_single_path};

const MAX_FRAME: usize = 4096;
const CHUNK_SIZE: usize = 1024;

struct DemodConfig {
    name: &'static str,
    build: fn(f32) -> PathSpec,
}

fn configs() -> Vec<DemodConfig> {
    vec![
        DemodConfig { name: "flat-default", build: |sr| afsk_single_path(sr) },
        DemodConfig {
            name: "flat-wide",
            build: |sr| {
                let w = ((afsk_single_path(sr).corr.window_len as f32) * 1.5) as usize;
                PathSpec {
                    corr: CorrSpec { window_len: w, ..afsk_single_path(sr).corr },
                    ..afsk_single_path(sr)
                }
            },
        },
        DemodConfig {
            name: "flat-long",
            build: |sr| {
                let w = ((afsk_single_path(sr).corr.window_len as f32) * 1.25) as usize;
                PathSpec {
                    corr: CorrSpec { window_len: w, ..afsk_single_path(sr).corr },
                    timing: TimingSpec { phase_correction: 0.05, interpolate: false },
                    ..afsk_single_path(sr)
                }
            },
        },
        DemodConfig {
            name: "flat-fast",
            build: |sr| {
                let w = ((afsk_single_path(sr).corr.window_len as f32) * 1.25) as usize;
                PathSpec {
                    corr: CorrSpec { window_len: w, ..afsk_single_path(sr).corr },
                    timing: TimingSpec { phase_correction: 0.1, interpolate: false },
                    ..afsk_single_path(sr)
                }
            },
        },
        DemodConfig {
            name: "deemph",
            build: |sr| PathSpec {
                cond: CondSpec { dc_block: false, agc: false, pre_emphasis: true },
                ..afsk_single_path(sr)
            },
        },
        DemodConfig {
            name: "deemph-wide",
            build: |sr| {
                let w = ((afsk_single_path(sr).corr.window_len as f32) * 1.25) as usize;
                PathSpec {
                    cond: CondSpec { dc_block: false, agc: false, pre_emphasis: true },
                    corr: CorrSpec { window_len: w, ..afsk_single_path(sr).corr },
                    ..afsk_single_path(sr)
                }
            },
        },
        DemodConfig {
            name: "deemph-fast",
            build: |sr| {
                let w = ((afsk_single_path(sr).corr.window_len as f32) * 1.25) as usize;
                PathSpec {
                    cond: CondSpec { dc_block: false, agc: false, pre_emphasis: true },
                    corr: CorrSpec { window_len: w, ..afsk_single_path(sr).corr },
                    timing: TimingSpec { phase_correction: 0.1, interpolate: false },
                    ..afsk_single_path(sr)
                }
            },
        },
    ]
}

fn read_wav_mono(path: &Path) -> (Vec<f32>, f32) {
    let reader = WavReader::open(path).expect("open wav");
    let spec = reader.spec();
    let channels = spec.channels as usize;
    let samples: Vec<f32> = reader
        .into_samples::<i16>()
        .enumerate()
        .filter_map(
            |(i, s)| {
                if i % channels == 0 { Some(s.unwrap() as f32 / 32768.0) } else { None }
            },
        )
        .collect();
    (samples, spec.sample_rate as f32)
}

fn decode_frames(demod: &mut Pipeline, samples: &[f32]) -> Vec<Vec<u8>> {
    let mut nrzi = NrziDecoder::new();
    let mut hdlc = HdlcDecoder::new();
    let mut buf = [0u8; MAX_FRAME];
    let mut frames = Vec::new();

    for chunk in samples.chunks(CHUNK_SIZE) {
        for &sym in &demod.process(chunk)[0] {
            let bit = nrzi.decode(sym);
            match hdlc.push_bit(bit, &mut buf) {
                Ok(Some(frame)) => frames.push(frame.to_vec()),
                Ok(None) => {}
                Err(_) => hdlc = HdlcDecoder::new(),
            }
        }
    }
    frames
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("usage: wa8lmf-multi <wav-file> ...");
        std::process::exit(1);
    }

    for path_str in &args {
        let path = Path::new(path_str);
        let (samples, sr) = read_wav_mono(path);

        let mut all_unique_frames: HashSet<Vec<u8>> = HashSet::new();
        let mut per_config = Vec::new();

        for cfg in configs() {
            let mut demod = Pipeline::from_specs(&[(cfg.build)(sr)], sr);
            let frames = decode_frames(&mut demod, &samples);
            let unique: HashSet<Vec<u8>> = frames.iter().cloned().collect();
            let count = frames.len();
            let unique_count = unique.len();
            all_unique_frames.extend(unique);

            per_config.push(serde_json::json!({
                "config": cfg.name,
                "frames": count,
                "unique_frames": unique_count,
            }));
        }

        let result = serde_json::json!({
            "file": path.display().to_string(),
            "combined_unique_frames": all_unique_frames.len(),
            "configs": per_config,
        });
        println!("{}", serde_json::to_string_pretty(&result).unwrap());
    }
}

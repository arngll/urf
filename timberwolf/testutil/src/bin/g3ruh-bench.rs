//! Decode G3RUH 9600 baud test audio and report frame counts.
//!
//! Usage: cargo run -p testutil --release --bin g3ruh-bench -- testdata/audio/generated/g3ruh_clean.wav

use std::env;
use std::path::Path;

use hound::WavReader;
use std::collections::HashSet;
use twl2::hdlc::HdlcDecoder;
use twmodem::g3ruh::descrambler::G3ruhDescrambler;
use twmodem::g3ruh::{G3ruh9600Demod, G3ruh9600DemodBuilder, TimingRecovery};
use twmodem::nrzi::NrziDecoder;

const MAX_FRAME: usize = 4096;
const CHUNK_SIZE: usize = 1024;

struct DemodConfig {
    name: &'static str,
    build: fn(f32) -> G3ruh9600Demod,
}

fn configs() -> Vec<DemodConfig> {
    vec![
        DemodConfig {
            name: "default",
            build: |sr| G3ruh9600DemodBuilder::new(sr).build(),
        },
        DemodConfig {
            name: "slow-dpll",
            build: |sr| G3ruh9600DemodBuilder::new(sr).dpll_correction(0.03).build(),
        },
        DemodConfig {
            name: "fast-dpll",
            build: |sr| G3ruh9600DemodBuilder::new(sr).dpll_correction(0.12).build(),
        },
        DemodConfig {
            name: "narrow-lpf",
            build: |sr| G3ruh9600DemodBuilder::new(sr).lpf_alpha(0.18).build(),
        },
        DemodConfig {
            name: "wide-lpf",
            build: |sr| G3ruh9600DemodBuilder::new(sr).lpf_alpha(0.35).build(),
        },
        // Phase offset diversity.
        DemodConfig {
            name: "phase-0.25",
            build: |sr| G3ruh9600DemodBuilder::new(sr).start_phase(0.25).build(),
        },
        DemodConfig {
            name: "phase-0.50",
            build: |sr| G3ruh9600DemodBuilder::new(sr).start_phase(0.50).build(),
        },
        DemodConfig {
            name: "phase-0.75",
            build: |sr| G3ruh9600DemodBuilder::new(sr).start_phase(0.75).build(),
        },
        // Matched RRC filter variants.
        DemodConfig {
            name: "rrc",
            build: |sr| G3ruh9600DemodBuilder::new(sr).matched_rrc(true).build(),
        },
        DemodConfig {
            name: "rrc-slow",
            build: |sr| {
                G3ruh9600DemodBuilder::new(sr)
                    .matched_rrc(true)
                    .dpll_correction(0.03)
                    .build()
            },
        },
        // Mueller & Müller timing recovery variants.
        DemodConfig {
            name: "mm",
            build: |sr| {
                G3ruh9600DemodBuilder::new(sr)
                    .timing(TimingRecovery::MuellerMuller)
                    .build()
            },
        },
        DemodConfig {
            name: "mm-slow",
            build: |sr| {
                G3ruh9600DemodBuilder::new(sr)
                    .timing(TimingRecovery::MuellerMuller)
                    .mm_gains(0.05, 0.0001)
                    .build()
            },
        },
        DemodConfig {
            name: "mm-fast",
            build: |sr| {
                G3ruh9600DemodBuilder::new(sr)
                    .timing(TimingRecovery::MuellerMuller)
                    .mm_gains(0.15, 0.0003)
                    .build()
            },
        },
    ]
}

fn decode_frames(demod: &mut G3ruh9600Demod, samples: &[f32]) -> Vec<Vec<u8>> {
    let mut nrzi = NrziDecoder::new();
    let mut descrambler = G3ruhDescrambler::new();
    let mut hdlc = HdlcDecoder::new();
    let mut buf = [0u8; MAX_FRAME];
    let mut frames = Vec::new();

    for chunk in samples.chunks(CHUNK_SIZE) {
        for sym in demod.process(chunk) {
            let nrzi_bit = nrzi.decode(sym);
            let bit = descrambler.descramble_bit(nrzi_bit);
            match hdlc.push_bit(bit, &mut buf) {
                Ok(Some(f)) => frames.push(f.to_vec()),
                Ok(None) => {}
                Err(_) => hdlc = HdlcDecoder::new(),
            }
        }
    }
    frames
}

fn decode_wav(path: &Path) -> Result<serde_json::Value, String> {
    let reader = WavReader::open(path).map_err(|e| format!("{e}"))?;
    let spec = reader.spec();
    let sample_rate = spec.sample_rate as f32;
    let channels = spec.channels as usize;

    let samples: Vec<f32> = reader
        .into_samples::<i16>()
        .enumerate()
        .filter_map(|(i, s)| {
            if i % channels == 0 {
                Some(s.map_err(|e| format!("{e}")).map(|v| v as f32 / 32768.0))
            } else {
                None
            }
        })
        .collect::<Result<Vec<_>, _>>()?;

    let mut all_unique: HashSet<Vec<u8>> = HashSet::new();
    let mut per_config = Vec::new();

    for cfg in configs() {
        let mut demod = (cfg.build)(sample_rate);
        let frames = decode_frames(&mut demod, &samples);
        let unique: HashSet<Vec<u8>> = frames.iter().cloned().collect();
        all_unique.extend(unique.clone());

        per_config.push(serde_json::json!({
            "config": cfg.name,
            "frames": frames.len(),
            "unique": unique.len(),
        }));
    }

    Ok(serde_json::json!({
        "file": path.display().to_string(),
        "sample_rate": spec.sample_rate,
        "samples": samples.len(),
        "duration_secs": samples.len() as f64 / sample_rate as f64,
        "combined_unique_frames": all_unique.len(),
        "configs": per_config,
    }))
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("usage: g3ruh-bench <wav-file> ...");
        std::process::exit(1);
    }

    for path_str in &args {
        match decode_wav(Path::new(path_str)) {
            Ok(result) => println!("{}", serde_json::to_string_pretty(&result).unwrap()),
            Err(e) => eprintln!("{path_str}: {e}"),
        }
    }
}

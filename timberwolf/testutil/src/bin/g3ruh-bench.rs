//! Decodes G3RUH 9600 baud test audio and reports frame counts.
//!
//! Usage: cargo run -p testutil --release --bin g3ruh-bench -- testdata/audio/generated/g3ruh_clean.wav

use std::env;
use std::path::Path;

use std::collections::HashSet;
use twmodem::channel::receive;
use twmodem::framing::Framing;
use twmodem::g3ruh::{G3ruh9600Demod, G3ruh9600DemodBuilder};

const CHUNK_SIZE: usize = 1024;

struct DemodConfig {
    name: &'static str,
    build: fn(f32) -> G3ruh9600Demod,
}

fn configs() -> Vec<DemodConfig> {
    vec![
        DemodConfig { name: "default", build: |sr| G3ruh9600DemodBuilder::new(sr).build() },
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
        // Demodulators that start at different clock phases.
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
        // Demodulators with a matched RRC filter.
        DemodConfig {
            name: "rrc",
            build: |sr| G3ruh9600DemodBuilder::new(sr).matched_rrc(true).build(),
        },
        DemodConfig {
            name: "rrc-slow",
            build: |sr| {
                G3ruh9600DemodBuilder::new(sr).matched_rrc(true).dpll_correction(0.03).build()
            },
        },
    ]
}

fn decode_frames(demod: G3ruh9600Demod, samples: &[f32]) -> Vec<Vec<u8>> {
    let mut rx = receive::G3ruh::from_demod(demod, &[Framing::Hdlc]);
    samples
        .chunks(CHUNK_SIZE)
        .flat_map(|chunk| rx.process(chunk))
        .filter_map(|event| match event {
            receive::Event::Decoded { payload, .. } => Some(payload.to_vec()),
            receive::Event::Rejected(_) => None,
        })
        .collect()
}

fn decode_wav(path: &Path) -> Result<serde_json::Value, String> {
    let (samples, sample_rate) = testutil::wav::mono(path).map_err(|e| e.to_string())?;

    let mut all_unique: HashSet<Vec<u8>> = HashSet::new();
    let mut per_config = Vec::new();

    for cfg in configs() {
        let frames = decode_frames((cfg.build)(sample_rate), &samples);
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
        "sample_rate": sample_rate,
        "samples": samples.len(),
        "duration_secs": samples.len() as f64 / f64::from(sample_rate),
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

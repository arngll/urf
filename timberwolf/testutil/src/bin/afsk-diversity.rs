//! Check whether AFSK M&M decodes any frames that DPLL variants miss.

use std::collections::HashSet;
use std::env;
use std::path::Path;

use hound::WavReader;
use twl2::hdlc::HdlcDecoder;
use twmodem::afsk::{Afsk1200Demod, Afsk1200DemodBuilder, DiscriminatorType};
use twmodem::nrzi::NrziDecoder;

const MAX_FRAME: usize = 4096;
const CHUNK_SIZE: usize = 1024;

struct DemodConfig {
    name: &'static str,
    build: fn(f32) -> Afsk1200Demod,
}

fn all_configs() -> Vec<DemodConfig> {
    vec![
        DemodConfig {
            name: "flat-default",
            build: |sr| Afsk1200DemodBuilder::new(sr).build(),
        },
        DemodConfig {
            name: "flat-wide",
            build: |sr| {
                let w = ((sr / 1200.0) * 1.5) as usize;
                Afsk1200DemodBuilder::new(sr).window_len(w).build()
            },
        },
        DemodConfig {
            name: "flat-long",
            build: |sr| {
                let w = ((sr / 1200.0) * 1.25) as usize;
                Afsk1200DemodBuilder::new(sr)
                    .window_len(w)
                    .phase_correction(0.05)
                    .build()
            },
        },
        DemodConfig {
            name: "flat-fast",
            build: |sr| {
                let w = ((sr / 1200.0) * 1.25) as usize;
                Afsk1200DemodBuilder::new(sr)
                    .window_len(w)
                    .phase_correction(0.1)
                    .build()
            },
        },
        DemodConfig {
            name: "deemph",
            build: |sr| Afsk1200DemodBuilder::new(sr).pre_emphasis(true).build(),
        },
        DemodConfig {
            name: "deemph-wide",
            build: |sr| {
                let w = ((sr / 1200.0) * 1.25) as usize;
                Afsk1200DemodBuilder::new(sr)
                    .pre_emphasis(true)
                    .window_len(w)
                    .build()
            },
        },
        DemodConfig {
            name: "mm-flat",
            build: |sr| {
                Afsk1200DemodBuilder::new(sr)
                    .discriminator(DiscriminatorType::CorrelatorMM)
                    .build()
            },
        },
        DemodConfig {
            name: "mm-deemph",
            build: |sr| {
                Afsk1200DemodBuilder::new(sr)
                    .discriminator(DiscriminatorType::CorrelatorMM)
                    .pre_emphasis(true)
                    .build()
            },
        },
        DemodConfig {
            name: "flat-agc",
            build: |sr| Afsk1200DemodBuilder::new(sr).agc(true).build(),
        },
        DemodConfig {
            name: "flat-wide-agc",
            build: |sr| {
                let w = ((sr / 1200.0) * 1.5) as usize;
                Afsk1200DemodBuilder::new(sr)
                    .window_len(w)
                    .agc(true)
                    .build()
            },
        },
    ]
}

fn decode_frames(demod: &mut Afsk1200Demod, samples: &[f32]) -> Vec<Vec<u8>> {
    let mut nrzi = NrziDecoder::new();
    let mut hdlc = HdlcDecoder::new();
    let mut buf = [0u8; MAX_FRAME];
    let mut frames = Vec::new();
    for chunk in samples.chunks(CHUNK_SIZE) {
        for sym in demod.process(chunk) {
            let bit = nrzi.decode(sym);
            match hdlc.push_bit(bit, &mut buf) {
                Ok(Some(f)) => frames.push(f.to_vec()),
                Ok(None) => {}
                Err(_) => hdlc = HdlcDecoder::new(),
            }
        }
    }
    frames
}

fn read_wav_mono(path: &Path) -> (Vec<f32>, f32) {
    let reader = WavReader::open(path).expect("open wav");
    let spec = reader.spec();
    let channels = spec.channels as usize;
    let samples: Vec<f32> = reader
        .into_samples::<i16>()
        .enumerate()
        .filter_map(|(i, s)| {
            if i % channels == 0 {
                Some(s.unwrap() as f32 / 32768.0)
            } else {
                None
            }
        })
        .collect();
    (samples, spec.sample_rate as f32)
}

fn main() {
    let path_str = env::args().nth(1).expect("usage: afsk-diversity <wav>");
    let (samples, sr) = read_wav_mono(Path::new(&path_str));

    let mut dpll_union: HashSet<Vec<u8>> = HashSet::new();
    let mut mm_union: HashSet<Vec<u8>> = HashSet::new();
    let mut all_union: HashSet<Vec<u8>> = HashSet::new();
    let mut per_config = Vec::new();

    for cfg in all_configs() {
        let mut demod = (cfg.build)(sr);
        let frames = decode_frames(&mut demod, &samples);
        let unique: HashSet<Vec<u8>> = frames.iter().cloned().collect();

        let is_mm = cfg.name.starts_with("mm");
        if is_mm {
            mm_union.extend(unique.iter().cloned());
        } else {
            dpll_union.extend(unique.iter().cloned());
        }
        all_union.extend(unique.iter().cloned());

        per_config.push(serde_json::json!({
            "config": cfg.name,
            "frames": frames.len(),
            "unique": unique.len(),
        }));
    }

    let mm_only = mm_union.difference(&dpll_union).count();
    let dpll_only = dpll_union.difference(&mm_union).count();

    let result = serde_json::json!({
        "file": path_str,
        "dpll_unique": dpll_union.len(),
        "mm_unique": mm_union.len(),
        "combined_unique": all_union.len(),
        "mm_only_frames": mm_only,
        "dpll_only_frames": dpll_only,
        "configs": per_config,
    });
    println!("{}", serde_json::to_string_pretty(&result).unwrap());
}

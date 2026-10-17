//! Decode WA8LMF TNC test tracks and report frame counts.
//!
//! Usage: cargo run -p testutil --bin wa8lmf-bench -- testdata/audio/wa8lmf01.wav
//!        cargo run -p testutil --bin wa8lmf-bench -- testdata/audio/*.wav
//!
//! Reads 16-bit PCM WAV files, runs multiple AFSK 1200 demodulator
//! configurations, feeds recovered bits into the HDLC decoder, and
//! counts decoded frames. Results are printed as JSON for easy
//! consumption.
//!
//! Each file is tested with both a flat-audio and a de-emphasized
//! demodulator. The best result per file is reported, along with a
//! breakdown of per-configuration counts.

use std::env;
use std::path::Path;

use hound::WavReader;
use twl2::hdlc::HdlcDecoder;
use twmodem::nrzi::NrziDecoder;
use twmodem::pipeline::{CondSpec, CorrSpec, PathSpec, Pipeline, TimingSpec, afsk_single_path};

/// Maximum frame size.
const MAX_FRAME: usize = 4096;

/// Process a single audio buffer at the given sample rate.
const CHUNK_SIZE: usize = 1024;

/// A named demodulator configuration.
struct DemodConfig {
    name: &'static str,
    build: fn(f32) -> PathSpec,
}

/// All demodulator configurations to test.
///
/// Multiple parameter variants per audio type. The multi-demod fan-out
/// will eventually run all of these concurrently and dedup frames.
fn configs() -> Vec<DemodConfig> {
    vec![
        // Flat audio configs (discriminator output).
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
        // Diversity: different correction factors decode different marginal packets.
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
        // De-emphasized audio configs.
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
        // DC block + AGC variants.
        DemodConfig {
            name: "flat-dcblock",
            build: |sr| PathSpec {
                cond: CondSpec { dc_block: true, agc: false, pre_emphasis: false },
                ..afsk_single_path(sr)
            },
        },
        DemodConfig {
            name: "flat-agc",
            build: |sr| PathSpec {
                cond: CondSpec { dc_block: false, agc: true, pre_emphasis: false },
                ..afsk_single_path(sr)
            },
        },
        DemodConfig {
            name: "flat-dc-agc",
            build: |sr| PathSpec {
                cond: CondSpec { dc_block: true, agc: true, pre_emphasis: false },
                ..afsk_single_path(sr)
            },
        },
        DemodConfig {
            name: "deemph-dc-agc",
            build: |sr| PathSpec {
                cond: CondSpec { dc_block: true, agc: true, pre_emphasis: true },
                ..afsk_single_path(sr)
            },
        },
    ]
}

fn read_wav_samples(path: &Path) -> Result<(Vec<f32>, hound::WavSpec), String> {
    let reader = WavReader::open(path).map_err(|e| format!("{e}"))?;
    let spec = reader.spec();

    if spec.sample_format != hound::SampleFormat::Int || spec.bits_per_sample != 16 {
        return Err(format!(
            "expected 16-bit PCM, got {:?} {}bit",
            spec.sample_format, spec.bits_per_sample
        ));
    }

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

    Ok((samples, spec))
}

fn decode_with(demod: &mut Pipeline, samples: &[f32]) -> (u32, u64) {
    let mut nrzi = NrziDecoder::new();
    let mut hdlc = HdlcDecoder::new();
    let mut frame_buf = [0u8; MAX_FRAME];
    let mut frames_decoded = 0u32;
    let mut total_bits = 0u64;

    for chunk in samples.chunks(CHUNK_SIZE) {
        let symbols = &demod.process(chunk)[0];
        total_bits += symbols.len() as u64;

        for &sym in symbols {
            let bit = nrzi.decode(sym);
            match hdlc.push_bit(bit, &mut frame_buf) {
                Ok(Some(_frame)) => {
                    frames_decoded += 1;
                }
                Ok(None) => {}
                Err(_) => {
                    hdlc = HdlcDecoder::new();
                }
            }
        }
    }

    (frames_decoded, total_bits)
}

fn decode_wav(path: &Path) -> Result<WavResult, String> {
    let (samples, spec) = read_wav_samples(path)?;
    let sample_rate = spec.sample_rate as f32;
    let total_samples = samples.len() as u64;
    let duration_secs = total_samples as f64 / sample_rate as f64;

    let mut config_results = Vec::new();
    let mut best_frames = 0u32;

    for cfg in configs() {
        let mut demod = Pipeline::from_specs(&[(cfg.build)(sample_rate)], sample_rate);
        let (frames, bits) = decode_with(&mut demod, &samples);

        if frames > best_frames {
            best_frames = frames;
        }

        config_results.push(ConfigResult {
            config: cfg.name.to_string(),
            frames_decoded: frames,
            total_bits: bits,
        });
    }

    Ok(WavResult {
        file: path.display().to_string(),
        sample_rate: spec.sample_rate,
        channels: spec.channels,
        total_samples,
        duration_secs,
        best_frames_decoded: best_frames,
        configs: config_results,
    })
}

#[derive(serde::Serialize)]
struct ConfigResult {
    config: String,
    frames_decoded: u32,
    total_bits: u64,
}

#[derive(serde::Serialize)]
struct WavResult {
    file: String,
    sample_rate: u32,
    channels: u16,
    total_samples: u64,
    duration_secs: f64,
    best_frames_decoded: u32,
    configs: Vec<ConfigResult>,
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("usage: wa8lmf-bench <wav-file> ...");
        std::process::exit(1);
    }

    let mut results = Vec::new();
    for path_str in &args {
        let path = Path::new(path_str);
        match decode_wav(path) {
            Ok(result) => results.push(result),
            Err(e) => {
                eprintln!("{}: {e}", path.display());
            }
        }
    }

    let json = serde_json::to_string_pretty(&results).expect("JSON serialization failed");
    println!("{json}");
}

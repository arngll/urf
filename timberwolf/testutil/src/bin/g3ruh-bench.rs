//! Decode G3RUH 9600 baud test audio and report frame counts.
//!
//! Usage: cargo run -p testutil --release --bin g3ruh-bench -- testdata/audio/generated/g3ruh_clean.wav

use std::env;
use std::path::Path;

use hound::WavReader;
use twl2::hdlc::HdlcDecoder;
use twmodem::g3ruh::G3ruh9600Demod;

const MAX_FRAME: usize = 4096;
const CHUNK_SIZE: usize = 1024;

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

    let mut demod = G3ruh9600Demod::new(sample_rate);
    let mut hdlc = HdlcDecoder::new();
    let mut buf = [0u8; MAX_FRAME];
    let mut frames_decoded = 0u32;
    let mut total_bits = 0u64;

    for chunk in samples.chunks(CHUNK_SIZE) {
        let bits = demod.process(chunk);
        total_bits += bits.len() as u64;

        for bit in bits {
            match hdlc.push_bit(bit, &mut buf) {
                Ok(Some(_)) => frames_decoded += 1,
                Ok(None) => {}
                Err(_) => hdlc = HdlcDecoder::new(),
            }
        }
    }

    Ok(serde_json::json!({
        "file": path.display().to_string(),
        "sample_rate": spec.sample_rate,
        "samples": samples.len(),
        "duration_secs": samples.len() as f64 / sample_rate as f64,
        "total_bits": total_bits,
        "frames_decoded": frames_decoded,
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

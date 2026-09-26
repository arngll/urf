//! Diagnostic tool for G3RUH 9600 baud decoding.

use std::env;
use std::path::Path;

use hound::WavReader;
use twl2::hdlc::HdlcDecoder;
use twmodem::g3ruh::G3ruh9600Demod;
use twmodem::g3ruh::descrambler::G3ruhDescrambler;
use twmodem::nrzi::NrziDecoder;

const MAX_FRAME: usize = 4096;
const CHUNK_SIZE: usize = 1024;

fn main() {
    let path_str = env::args().nth(1).expect("usage: g3ruh-diag <wav-file>");
    let path = Path::new(&path_str);

    let reader = WavReader::open(path).expect("open wav");
    let spec = reader.spec();
    let sample_rate = spec.sample_rate as f32;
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

    let mut demod = G3ruh9600Demod::new(sample_rate);
    let mut nrzi = NrziDecoder::new();
    let mut descrambler = G3ruhDescrambler::new();
    let mut all_bits: Vec<bool> = Vec::new();

    for chunk in samples.chunks(CHUNK_SIZE) {
        for sym in demod.process(chunk) {
            let nrzi_bit = nrzi.decode(sym);
            let bit = descrambler.descramble_bit(nrzi_bit);
            all_bits.push(bit);
        }
    }

    let total = all_bits.len();
    let ones = all_bits.iter().filter(|&&b| b).count();

    // Flag detection.
    let mut shift_reg: u8 = 0;
    let mut flags = 0u32;
    for &bit in &all_bits {
        shift_reg = (shift_reg << 1) | u8::from(bit);
        if shift_reg == 0x7E {
            flags += 1;
        }
    }

    // HDLC decode — normal and inverted.
    let mut hdlc = HdlcDecoder::new();
    let mut buf = [0u8; MAX_FRAME];
    let mut frames = 0u32;
    let mut aborts = 0u32;
    for &bit in &all_bits {
        match hdlc.push_bit(bit, &mut buf) {
            Ok(Some(_)) => frames += 1,
            Ok(None) => {}
            Err(_) => {
                aborts += 1;
                hdlc = HdlcDecoder::new();
            }
        }
    }

    let mut hdlc_inv = HdlcDecoder::new();
    let mut inv_frames = 0u32;
    let mut inv_aborts = 0u32;
    for &bit in &all_bits {
        match hdlc_inv.push_bit(!bit, &mut buf) {
            Ok(Some(_)) => inv_frames += 1,
            Ok(None) => {}
            Err(_) => {
                inv_aborts += 1;
                hdlc_inv = HdlcDecoder::new();
            }
        }
    }

    let result = serde_json::json!({
        "file": path.display().to_string(),
        "samples": samples.len(),
        "sample_rate": sample_rate,
        "bits": {
            "total": total,
            "ones": ones,
            "zeros": total - ones,
            "ones_ratio": ones as f64 / total as f64,
            "expected_at_9600": (samples.len() as f64 / sample_rate as f64 * 9600.0) as u64,
        },
        "flags_detected": flags,
        "hdlc_normal": { "frames": frames, "aborts": aborts },
        "hdlc_inverted": { "frames": inv_frames, "aborts": inv_aborts },
    });
    println!("{}", serde_json::to_string_pretty(&result).unwrap());
}

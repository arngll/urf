//! Diagnostic tool for WA8LMF tracks.
//!
//! Feeds audio through the demodulator and reports statistics about
//! the recovered bit stream: flag detections, bit rate, etc.
//! Helps debug why we're not decoding frames.

use std::env;
use std::path::Path;

use hound::WavReader;
use twmodem::nrzi::NrziDecoder;
use twmodem::pipeline::{Pipeline, afsk_single_path};

const CHUNK_SIZE: usize = 1024;

fn analyze_wav(path: &Path) -> Result<(), String> {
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

    let mut demod = Pipeline::from_specs(&[afsk_single_path(sample_rate)], sample_rate);
    let mut nrzi = NrziDecoder::new();

    let mut all_bits: Vec<bool> = Vec::new();
    for chunk in samples.chunks(CHUNK_SIZE) {
        for &sym in &demod.process(chunk)[0] {
            all_bits.push(nrzi.decode(sym));
        }
    }

    let total_bits = all_bits.len();
    let ones = all_bits.iter().filter(|&&b| b).count();
    let zeros = total_bits - ones;

    // Look for 0x7E flag pattern in MSB-first bit ordering.
    let mut msb_flags = 0u32;
    let mut shift_reg: u8 = 0;
    for &bit in &all_bits {
        shift_reg = (shift_reg << 1) | u8::from(bit);
        if shift_reg == 0x7E {
            msb_flags += 1;
        }
    }

    // Look for 0x7E flag pattern in LSB-first bit ordering.
    // In LSB-first, the flag 01111110 arrives as bits: 0,1,1,1,1,1,1,0
    // which in a MSB-first shift register looks like 0x7E reversed = 0x7E
    // (0x7E is a palindrome in bit order!)
    // Actually no: 0x7E = 01111110. Reversed = 01111110 = 0x7E. It IS a palindrome.
    // So the flag count should be the same regardless of bit order.
    // The real question is about the data bits between flags.

    // Instead, count six-or-more consecutive ones (potential flags/aborts).
    let mut max_ones_run = 0u32;
    let mut current_run = 0u32;
    let mut runs_of_6_plus = 0u32;
    for &bit in &all_bits {
        if bit {
            current_run += 1;
            if current_run > max_ones_run {
                max_ones_run = current_run;
            }
        } else {
            if current_run >= 6 {
                runs_of_6_plus += 1;
            }
            current_run = 0;
        }
    }

    // Count how many times the HDLC decoder enters Receiving state
    // and how far it gets before giving up.
    let mut hdlc_msb = twl2::hdlc::HdlcDecoder::new();
    let mut buf = [0u8; 4096];
    let mut msb_frames = 0u32;
    let mut msb_aborts = 0u32;
    let _msb_fcs_fails = 0u32;

    for &bit in &all_bits {
        match hdlc_msb.push_bit(bit, &mut buf) {
            Ok(Some(_)) => msb_frames += 1,
            Ok(None) => {}
            Err(_) => {
                msb_aborts += 1;
                hdlc_msb = twl2::hdlc::HdlcDecoder::new();
            }
        }
    }

    // Try with inverted bits (in case mark/space polarity is swapped).
    let mut hdlc_inv = twl2::hdlc::HdlcDecoder::new();
    let mut inv_frames = 0u32;
    let mut inv_aborts = 0u32;

    for &bit in &all_bits {
        match hdlc_inv.push_bit(!bit, &mut buf) {
            Ok(Some(_)) => inv_frames += 1,
            Ok(None) => {}
            Err(_) => {
                inv_aborts += 1;
                hdlc_inv = twl2::hdlc::HdlcDecoder::new();
            }
        }
    }

    let result = serde_json::json!({
        "file": path.display().to_string(),
        "samples": samples.len(),
        "duration_secs": samples.len() as f64 / sample_rate as f64,
        "sample_rate": sample_rate,
        "bits": {
            "total": total_bits,
            "ones": ones,
            "zeros": zeros,
            "ones_ratio": ones as f64 / total_bits as f64,
            "expected_at_1200_baud": (samples.len() as f64 / sample_rate as f64 * 1200.0) as u64,
        },
        "flags_detected": msb_flags,
        "runs_6plus_ones": runs_of_6_plus,
        "max_ones_run": max_ones_run,
        "hdlc_normal": { "frames": msb_frames, "aborts": msb_aborts },
        "hdlc_inverted": { "frames": inv_frames, "aborts": inv_aborts },
    });
    println!("{}", serde_json::to_string_pretty(&result).unwrap());

    Ok(())
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("usage: wa8lmf-diag <wav-file> ...");
        std::process::exit(1);
    }

    for path_str in &args {
        if let Err(e) = analyze_wav(Path::new(path_str)) {
            eprintln!("{path_str}: {e}");
        }
    }
}

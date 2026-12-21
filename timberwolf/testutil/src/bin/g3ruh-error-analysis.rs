//! Compare our G3RUH decode results frame-by-frame against Direwolf.
//!
//! The noise sweep has 100 frames with increasing noise. We decode with
//! our best configs and report which frame numbers we miss. Then we can
//! correlate with noise level.

use std::collections::HashSet;
use std::env;
use std::path::Path;

use twl2::hdlc::HdlcDecoder;
use twmodem::g3ruh::descrambler::G3ruhDescrambler;
use twmodem::g3ruh::{G3ruh9600Demod, G3ruh9600DemodBuilder};
use twmodem::nrzi::NrziDecoder;

const MAX_FRAME: usize = 4096;
const CHUNK_SIZE: usize = 1024;

/// Decode and return frames with their approximate sample position.
fn decode_with_positions(
    demod: &mut G3ruh9600Demod,
    samples: &[f32],
    sr: f32,
) -> Vec<(f64, Vec<u8>)> {
    let mut nrzi = NrziDecoder::new();
    let mut descrambler = G3ruhDescrambler::new();
    let mut hdlc = HdlcDecoder::new();
    let mut buf = [0u8; MAX_FRAME];
    let mut frames = Vec::new();
    let mut sample_pos = 0usize;
    let mut last_frame_pos = 0usize;

    for chunk in samples.chunks(CHUNK_SIZE) {
        let symbols = demod.process(chunk);
        for sym in symbols {
            let nrzi_bit = nrzi.decode(sym);
            let bit = descrambler.descramble_bit(nrzi_bit);
            match hdlc.push_bit(bit, &mut buf) {
                Ok(Some(frame)) => {
                    let time = sample_pos as f64 / f64::from(sr);
                    frames.push((time, frame.to_vec()));
                    last_frame_pos = sample_pos;
                }
                Ok(None) => {}
                Err(_) => hdlc = HdlcDecoder::new(),
            }
        }
        sample_pos += chunk.len();
    }
    let _ = last_frame_pos;
    frames
}

/// Builds a demodulator for a sample rate.
type BuildDemod = fn(f32) -> G3ruh9600Demod;

fn main() {
    let path_str = env::args().nth(1).expect("usage: g3ruh-error-analysis <wav>");
    let (samples, sr) = testutil::wav::mono(Path::new(&path_str)).expect("open wav");

    // Decode with all our configs.
    let configs: Vec<(&str, BuildDemod)> = vec![
        ("dpll-default", |sr| G3ruh9600DemodBuilder::new(sr).build()),
        ("dpll-slow", |sr| G3ruh9600DemodBuilder::new(sr).dpll_correction(0.03).build()),
    ];

    let mut all_decoded: HashSet<Vec<u8>> = HashSet::new();
    let mut per_config_frames = Vec::new();

    for (name, build) in &configs {
        let mut demod = build(sr);
        let frames = decode_with_positions(&mut demod, &samples, sr);
        let unique: HashSet<Vec<u8>> = frames.iter().map(|(_, f)| f.clone()).collect();
        all_decoded.extend(unique.iter().cloned());

        per_config_frames.push(serde_json::json!({
            "config": name,
            "total_frames": frames.len(),
            "unique_frames": unique.len(),
            "frame_times": frames.iter().map(|(t, _)| format!("{t:.3}")).collect::<Vec<_>>(),
        }));
    }

    // The gen_packets noise sweep has frames at regular intervals.
    // Each frame is "The quick brown fox..." with " N of 4" appended.
    // Extract the frame content to identify which frame numbers decoded.
    let mut frame_contents: Vec<String> = all_decoded
        .iter()
        .map(|f| {
            // Try to extract printable ASCII from the payload (after AX.25 header).
            if f.len() > 16 {
                let payload = &f[16..];
                String::from_utf8_lossy(payload).to_string()
            } else {
                format!("<{} bytes>", f.len())
            }
        })
        .collect();
    frame_contents.sort();

    let result = serde_json::json!({
        "file": path_str,
        "total_unique_decoded": all_decoded.len(),
        "configs": per_config_frames,
        "decoded_payloads": frame_contents,
    });
    println!("{}", serde_json::to_string_pretty(&result).unwrap());
}

//! G3RUH benchmark with chase decoder for soft-decision error correction.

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
    let path_str = env::args().nth(1).expect("usage: g3ruh-chase <wav-file>");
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

    // Hard-decision run.
    let mut demod_hard = G3ruh9600Demod::new(sample_rate);
    let mut nrzi_hard = NrziDecoder::new();
    let mut descrambler_hard = G3ruhDescrambler::new();
    let mut hdlc_hard = HdlcDecoder::new();
    let mut buf_hard = [0u8; MAX_FRAME];
    let mut hard_frames = 0u32;

    for chunk in samples.chunks(CHUNK_SIZE) {
        for sym in demod_hard.process(chunk) {
            let nrzi_bit = nrzi_hard.decode(sym);
            let bit = descrambler_hard.descramble_bit(nrzi_bit);
            match hdlc_hard.push_bit(bit, &mut buf_hard) {
                Ok(Some(_)) => hard_frames += 1,
                Ok(None) => {}
                Err(_) => hdlc_hard = HdlcDecoder::new(),
            }
        }
    }

    // Soft-decision (chase) run.
    let mut demod_soft = G3ruh9600Demod::new(sample_rate);
    let mut nrzi_soft = NrziDecoder::new();
    let mut descrambler_soft = G3ruhDescrambler::new();
    let mut hdlc_soft = HdlcDecoder::new();
    let mut buf_soft = [0u8; MAX_FRAME];
    let mut soft_buf: Vec<f32> = Vec::new();
    let mut chase_frames = 0u32;
    let mut aborts = 0u32;

    for chunk in samples.chunks(CHUNK_SIZE) {
        for (sym, confidence) in demod_soft.process_soft(chunk) {
            let nrzi_bit = nrzi_soft.decode(sym);
            let bit = descrambler_soft.descramble_bit(nrzi_bit);
            match hdlc_soft.push_bit_soft(bit, confidence, &mut buf_soft, &mut soft_buf) {
                Ok(Some(_)) => chase_frames += 1,
                Ok(None) => {}
                Err(_) => {
                    aborts += 1;
                    soft_buf.clear();
                    hdlc_soft = HdlcDecoder::new();
                }
            }
        }
    }

    let result = serde_json::json!({
        "file": path.display().to_string(),
        "hard_frames": hard_frames,
        "chase_frames": chase_frames,
        "chase_bonus": chase_frames as i32 - hard_frames as i32,
        "aborts": aborts,
    });
    println!("{}", serde_json::to_string_pretty(&result).unwrap());
}

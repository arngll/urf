//! Simplest possible G3RUH decoder: fixed-rate slicer, no PLL.
//! If this works, the PLL is the problem. If not, descrambler/NRZI is wrong.

use std::env;
use std::path::Path;

use hound::WavReader;
use twl2::fcs::check_hdlc_fcs;
use twl2::hdlc::HdlcDecoder;
use twmodem::g3ruh::descrambler::G3ruhDescrambler;
use twmodem::nrzi::NrziDecoder;

const MAX_FRAME: usize = 4096;

fn main() {
    let path_str = env::args().nth(1).expect("usage: g3ruh-slicer <wav-file>");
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

    let samples_per_bit = (sample_rate / 9600.0).round() as usize;
    println!(
        "{{\"sample_rate\": {sample_rate}, \"samples_per_bit\": {samples_per_bit}, \"total_samples\": {}}}",
        samples.len()
    );

    // Try all possible phase offsets (0 to samples_per_bit-1).
    for phase in 0..samples_per_bit {
        // Fixed-rate slicer: sample every samples_per_bit starting at offset.
        let raw_bits: Vec<bool> = (0..)
            .map(|i| phase + i * samples_per_bit)
            .take_while(|&idx| idx < samples.len())
            .map(|idx| samples[idx] >= 0.0)
            .collect();

        // Try: raw → NRZI decode → descramble → HDLC.
        let mut nrzi = NrziDecoder::new();
        let mut descrambler = G3ruhDescrambler::new();
        let mut hdlc = HdlcDecoder::new();
        let mut buf = [0u8; MAX_FRAME];
        let mut frames = 0u32;
        let mut flags = 0u32;
        let mut shift_reg: u8 = 0;

        for &raw in &raw_bits {
            let nrzi_bit = nrzi.decode(raw);
            let data_bit = descrambler.descramble_bit(nrzi_bit);

            shift_reg = (shift_reg << 1) | u8::from(data_bit);
            if shift_reg == 0x7E {
                flags += 1;
            }

            match hdlc.push_bit(data_bit, &mut buf) {
                Ok(Some(_)) => frames += 1,
                Ok(None) => {}
                Err(_) => hdlc = HdlcDecoder::new(),
            }
        }

        if frames > 0 || flags > 10 {
            println!(
                "  phase={phase}: bits={} flags={flags} frames={frames}",
                raw_bits.len()
            );
        }
    }

    // Also try without NRZI (in case our assumption is wrong).
    println!("--- without NRZI ---");
    for phase in 0..samples_per_bit {
        let raw_bits: Vec<bool> = (0..)
            .map(|i| phase + i * samples_per_bit)
            .take_while(|&idx| idx < samples.len())
            .map(|idx| samples[idx] >= 0.0)
            .collect();

        let mut descrambler = G3ruhDescrambler::new();
        let mut hdlc = HdlcDecoder::new();
        let mut buf = [0u8; MAX_FRAME];
        let mut frames = 0u32;
        let mut flags = 0u32;
        let mut shift_reg: u8 = 0;

        for &raw in &raw_bits {
            let data_bit = descrambler.descramble_bit(raw);
            shift_reg = (shift_reg << 1) | u8::from(data_bit);
            if shift_reg == 0x7E {
                flags += 1;
            }

            match hdlc.push_bit(data_bit, &mut buf) {
                Ok(Some(_)) => frames += 1,
                Ok(None) => {}
                Err(_) => hdlc = HdlcDecoder::new(),
            }
        }

        if frames > 0 || flags > 10 {
            println!(
                "  phase={phase}: bits={} flags={flags} frames={frames}",
                raw_bits.len()
            );
        }
    }
}

//! Try G3RUH decoding with no RRC filter, or with shorter filter,
//! to isolate whether the RRC is causing bit errors.

use std::env;
use std::path::Path;

use hound::WavReader;
use twl2::hdlc::HdlcDecoder;
use twmodem::g3ruh::clock_recovery::G3ruhClockRecovery;
use twmodem::g3ruh::descrambler::G3ruhDescrambler;
use twmodem::g3ruh::rrc_filter::RrcFilter;

const MAX_FRAME: usize = 4096;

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

fn decode_g3ruh(samples: &[f32], sample_rate: f32, use_rrc: bool, num_taps: usize) -> u32 {
    let mut rrc = if use_rrc {
        Some(RrcFilter::new(0.5, 9600.0, sample_rate, num_taps))
    } else {
        None
    };
    let mut clock = G3ruhClockRecovery::new(sample_rate);
    let mut descrambler = G3ruhDescrambler::new();
    let mut hdlc_normal = HdlcDecoder::new();
    let mut hdlc_no_descramble = HdlcDecoder::new();
    let mut hdlc_inv = HdlcDecoder::new();
    let mut buf = [0u8; MAX_FRAME];
    let mut frames_normal = 0u32;
    let mut frames_no_descramble = 0u32;
    let mut frames_inv = 0u32;

    for &sample in samples {
        let filtered = match &mut rrc {
            Some(f) => f.process(sample),
            None => sample,
        };
        if let Some(raw_bit) = clock.push_sample(filtered) {
            let bit = descrambler.descramble_bit(raw_bit);

            match hdlc_normal.push_bit(bit, &mut buf) {
                Ok(Some(_)) => frames_normal += 1,
                Err(_) => hdlc_normal = HdlcDecoder::new(),
                _ => {}
            }
            // Try without descrambling.
            match hdlc_no_descramble.push_bit(raw_bit, &mut buf) {
                Ok(Some(_)) => frames_no_descramble += 1,
                Err(_) => hdlc_no_descramble = HdlcDecoder::new(),
                _ => {}
            }
            // Try inverted polarity.
            match hdlc_inv.push_bit(!raw_bit, &mut buf) {
                Ok(Some(_)) => frames_inv += 1,
                Err(_) => hdlc_inv = HdlcDecoder::new(),
                _ => {}
            }
        }
    }
    eprintln!(
        "  rrc={use_rrc} taps={num_taps}: normal={frames_normal} no_descramble={frames_no_descramble} inverted={frames_inv}"
    );
    frames_normal
}

fn main() {
    let path_str = env::args().nth(1).expect("usage: g3ruh-raw <wav-file>");
    let (samples, sr) = read_wav_mono(Path::new(&path_str));

    let configs = [
        ("no-rrc", false, 0),
        ("rrc-7", true, 7),
        ("rrc-15", true, 15),
        ("rrc-31", true, 31),
        ("rrc-63", true, 63),
    ];

    let mut results = Vec::new();
    for (name, use_rrc, taps) in &configs {
        let frames = decode_g3ruh(&samples, sr, *use_rrc, *taps);
        results.push(serde_json::json!({
            "config": name,
            "rrc_taps": taps,
            "frames": frames,
        }));
    }

    println!("{}", serde_json::to_string_pretty(&results).unwrap());
}

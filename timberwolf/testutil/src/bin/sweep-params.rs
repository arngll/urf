//! Sweep demodulator parameters against WA8LMF Track 1 to find optimal settings.
//!
//! Tests a grid of DPLL correction factors and correlator window sizes.
//! Usage: cargo run -p testutil --release --bin sweep-params -- testdata/audio/wa8lmf01.wav

use std::env;
use std::path::Path;

use hound::WavReader;
use twl2::hdlc::HdlcDecoder;
use twmodem::nrzi::NrziDecoder;
use twmodem::pipeline::{CondSpec, CorrSpec, PathSpec, Pipeline, TimingSpec, afsk_single_path};

const MAX_FRAME: usize = 4096;
const CHUNK_SIZE: usize = 1024;

fn read_wav_mono(path: &Path) -> (Vec<f32>, f32) {
    let reader = WavReader::open(path).expect("open wav");
    let spec = reader.spec();
    let channels = spec.channels as usize;
    let samples: Vec<f32> = reader
        .into_samples::<i16>()
        .enumerate()
        .filter_map(
            |(i, s)| {
                if i % channels == 0 { Some(s.unwrap() as f32 / 32768.0) } else { None }
            },
        )
        .collect();
    (samples, spec.sample_rate as f32)
}

fn decode_count(
    samples: &[f32],
    sample_rate: f32,
    correction: f32,
    pre_emph: bool,
    window_frac: f32,
) -> u32 {
    let single = afsk_single_path(sample_rate);
    let window_len = ((single.corr.window_len as f32) * window_frac) as usize;
    let mut demod = Pipeline::from_specs(
        &[PathSpec {
            cond: CondSpec { dc_block: false, agc: false, pre_emphasis: pre_emph },
            corr: CorrSpec { window_len, ..single.corr.clone() },
            timing: TimingSpec { phase_correction: correction, interpolate: false },
            ..single
        }],
        sample_rate,
    );
    let mut nrzi = NrziDecoder::new();
    let mut hdlc = HdlcDecoder::new();
    let mut buf = [0u8; MAX_FRAME];
    let mut frames = 0u32;

    for chunk in samples.chunks(CHUNK_SIZE) {
        for &sym in &demod.process(chunk)[0] {
            let bit = nrzi.decode(sym);
            match hdlc.push_bit(bit, &mut buf) {
                Ok(Some(_)) => frames += 1,
                Ok(None) => {}
                Err(_) => hdlc = HdlcDecoder::new(),
            }
        }
    }
    frames
}

fn main() {
    let path = env::args().nth(1).expect("usage: sweep-params <wav-file>");
    let (samples, sr) = read_wav_mono(Path::new(&path));

    let corrections = [0.01, 0.02, 0.03, 0.05, 0.07, 0.1, 0.15, 0.2];
    let window_fracs = [0.5, 0.75, 1.0, 1.25, 1.5];

    println!("[");
    let mut first = true;
    for &corr in &corrections {
        for &wf in &window_fracs {
            for &pre_emph in &[false, true] {
                let count = decode_count(&samples, sr, corr, pre_emph, wf);
                if !first {
                    println!(",");
                }
                first = false;
                print!(
                    "  {{\"correction\": {corr}, \"window_frac\": {wf}, \"pre_emphasis\": {pre_emph}, \"frames\": {count}}}"
                );
            }
        }
    }
    println!("\n]");
}

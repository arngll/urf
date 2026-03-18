//! Decode FX.25 audio files and report frame counts.

use std::env;
use std::path::Path;

use hound::WavReader;
use twl2::fx25::Fx25Decoder;
use twmodem::afsk::Afsk1200Demod;
use twmodem::nrzi::NrziDecoder;

const CHUNK_SIZE: usize = 1024;

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("usage: fx25-bench <wav-file> ...");
        std::process::exit(1);
    }

    for path_str in &args {
        let path = Path::new(path_str);
        let reader = WavReader::open(path).expect("open wav");
        let spec = reader.spec();
        let sr = spec.sample_rate as f32;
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

        let mut demod = Afsk1200Demod::new(sr);
        let mut nrzi = NrziDecoder::new();
        let mut fx25 = Fx25Decoder::new();
        let mut frames = 0u32;
        let mut total_bits = 0u64;

        // Check for tags manually in both bit orders.
        let mut sr_msb: u64 = 0;
        let mut sr_lsb: u64 = 0;
        let mut msb_matches = 0u32;
        let mut lsb_matches = 0u32;
        let mut tag_matches = 0u32;

        for chunk in samples.chunks(CHUNK_SIZE) {
            let symbols = demod.process(chunk);
            total_bits += symbols.len() as u64;

            for sym in symbols {
                let bit = nrzi.decode(sym);
                sr_msb = (sr_msb << 1) | u64::from(bit);
                sr_lsb = (sr_lsb >> 1) | (u64::from(bit) << 63);
                if twl2::fx25::match_tag(sr_msb).is_some() {
                    msb_matches += 1;
                }
                if twl2::fx25::match_tag(sr_lsb).is_some() {
                    lsb_matches += 1;
                }
                tag_matches = msb_matches + lsb_matches;

                match fx25.push_bit(bit) {
                    Ok(Some(_frame)) => frames += 1,
                    Ok(None) => {}
                    Err(e) => {
                        eprintln!("FX.25 error at bit {total_bits}: {e}");
                    }
                }
            }
        }

        let result = serde_json::json!({
            "file": path.display().to_string(),
            "total_bits": total_bits,
            "msb_tag_matches": msb_matches,
            "lsb_tag_matches": lsb_matches,
            "fx25_frames": frames,
        });
        println!("{}", serde_json::to_string_pretty(&result).unwrap());
    }
}

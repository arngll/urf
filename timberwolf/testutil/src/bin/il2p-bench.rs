//! Decode IL2P audio files and report frame counts.

use std::env;
use std::path::Path;

use hound::WavReader;
use twl2::il2p::Il2pDecoder;
use twmodem::afsk::Afsk1200Demod;

const CHUNK_SIZE: usize = 1024;

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("usage: il2p-bench <wav-file> ...");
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
        let mut il2p = Il2pDecoder::new();
        let mut frames = 0u32;
        let mut errors = 0u32;

        for chunk in samples.chunks(CHUNK_SIZE) {
            for bit in demod.process(chunk) {
                match il2p.push_bit(bit) {
                    Ok(Some(_frame)) => frames += 1,
                    Ok(None) => {}
                    Err(e) => {
                        errors += 1;
                        if errors <= 4 {
                            eprintln!("IL2P error: {e}");
                        }
                    }
                }
            }
        }

        let result = serde_json::json!({
            "file": path.display().to_string(),
            "il2p_frames": frames,
            "il2p_errors": errors,
        });
        println!("{}", serde_json::to_string_pretty(&result).unwrap());
    }
}

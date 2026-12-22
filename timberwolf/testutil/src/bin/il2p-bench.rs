//! Decodes IL2P audio files and reports frame counts.

use std::env;
use std::path::Path;

use twl2::il2p::{Il2pDecoder, TrailingCrc};
use twmodem::pipeline::{Pipeline, afsk_single_path};

const CHUNK_SIZE: usize = 1024;

const SYNC_WORD: u32 = 0xF15E48;

const SYNC_WORD_BITS: u32 = 24;

const SYNC_TOLERANCE: u32 = 1;

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("usage: il2p-bench <wav-file> ...");
        std::process::exit(1);
    }

    for path_str in &args {
        let path = Path::new(path_str);
        let (samples, sr) = testutil::wav::mono(path).expect("open wav");

        let mut demod = Pipeline::from_specs(&[afsk_single_path(sr)], sr);
        let mut il2p = Il2pDecoder::new(TrailingCrc::Absent);
        let mut frames = 0u32;
        let mut errors = 0u32;
        let mut total_bits = 0u64;
        let mut shift_reg: u32 = 0;
        let mut sync_matches = 0u32;

        for chunk in samples.chunks(CHUNK_SIZE) {
            for &sym in &demod.process(chunk)[0] {
                total_bits += 1;
                shift_reg = ((shift_reg << 1) | u32::from(sym)) & 0xFF_FFFF;
                let distance = (shift_reg ^ SYNC_WORD).count_ones();
                let normal = distance <= SYNC_TOLERANCE;
                let inverted = distance >= SYNC_WORD_BITS - SYNC_TOLERANCE;
                if normal || inverted {
                    sync_matches += 1;
                    if sync_matches <= 2 {
                        eprintln!(
                            "sync at bit {total_bits}: normal={normal} inverted={inverted} reg={shift_reg:06x}"
                        );
                    }
                }

                match il2p.push_bit(sym) {
                    Ok(Some(_frame)) => {
                        frames += 1;
                        eprintln!("IL2P frame decoded at bit {total_bits}");
                    }
                    Ok(None) => {}
                    Err(e) => {
                        errors += 1;
                        eprintln!("IL2P error at bit {total_bits}: {e}");
                    }
                }
            }
        }

        let result = serde_json::json!({
            "file": path.display().to_string(),
            "total_bits": total_bits,
            "sync_matches": sync_matches,
            "il2p_frames": frames,
            "il2p_errors": errors,
        });
        println!("{}", serde_json::to_string_pretty(&result).unwrap());
    }
}

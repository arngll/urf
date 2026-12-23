//! Times the shared-stage diversity pipeline on a recording, such as WA8LMF
//! Track 1, and counts the frames that each path decodes.

use std::collections::HashSet;
use std::env;
use std::path::Path;
use std::time::Instant;

use testutil::hdlc::Receiver;
use twmodem::nrzi::NrziDecoder;
use twmodem::pipeline::{Pipeline, afsk_diversity_specs};

const CHUNK_SIZE: usize = 1024;

fn main() {
    let path_str = env::args().nth(1).expect("usage: pipeline-bench <wav>");
    let (samples, sr) = testutil::wav::mono(Path::new(&path_str)).expect("open wav");

    let specs = afsk_diversity_specs(sr);

    let mut pipeline = Pipeline::from_specs(&specs, sr);

    let start = Instant::now();

    let n = pipeline.num_paths();
    let mut nrzi_decoders: Vec<NrziDecoder> = (0..n).map(|_| NrziDecoder::new()).collect();
    let mut receivers: Vec<Receiver> = (0..n).map(|_| Receiver::new()).collect();
    let mut all_frames: Vec<HashSet<Vec<u8>>> = (0..n).map(|_| HashSet::new()).collect();
    let mut bit_counts: Vec<u64> = vec![0; n];

    for chunk in samples.chunks(CHUNK_SIZE) {
        let path_syms = pipeline.process(chunk);

        for (i, syms) in path_syms.iter().enumerate() {
            bit_counts[i] += syms.len() as u64;
            for &sym in syms {
                let bit = nrzi_decoders[i].decode(sym);
                if let Some(frame) = receivers[i].push(bit) {
                    all_frames[i].insert(frame);
                }
            }
        }
    }

    let elapsed = start.elapsed();

    let combined: HashSet<Vec<u8>> = all_frames.iter().flat_map(|s| s.iter().cloned()).collect();

    let mut per_path = Vec::new();
    for (i, frames) in all_frames.iter().enumerate() {
        per_path.push(serde_json::json!({
            "path": i,
            "bits": bit_counts[i],
            "unique_frames": frames.len(),
        }));
    }

    let result = serde_json::json!({
        "file": path_str,
        "num_paths": pipeline.num_paths(),
        "combined_unique": combined.len(),
        "elapsed_ms": elapsed.as_millis(),
        "paths": per_path,
    });
    println!("{}", serde_json::to_string_pretty(&result).unwrap());
}

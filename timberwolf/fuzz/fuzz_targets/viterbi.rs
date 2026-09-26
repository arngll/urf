// SPDX-License-Identifier: ISC

//! K=7 Viterbi decoding of arbitrary LLR pairs, as a block and as the
//! stream the PSK receiver runs.

#![no_main]

use libfuzzer_sys::fuzz_target;
use timberwolf_fuzz::samples;
use twmodem::psk::viterbi::{Stream, ViterbiDecoder};

fuzz_target!(|data: &[u8]| {
    let samples = samples(data);
    let (pairs, _) = samples.as_chunks::<2>();
    let llrs: Vec<(f32, f32)> = pairs.iter().map(|&[llr0, llr1]| (llr0, llr1)).collect();
    let _ = ViterbiDecoder::new().decode(&llrs);
    let mut stream = Stream::default();
    for &(llr0, llr1) in &llrs {
        let _ = stream.push(llr0, llr1);
    }
});

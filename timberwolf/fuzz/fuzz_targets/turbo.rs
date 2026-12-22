// SPDX-License-Identifier: ISC

//! Runs turbo decoding on three arbitrary f32 LLR streams of any lengths.
//! The first three bytes are the length of the systematic stream, the
//! length of the first parity stream, and the iteration count.  The second
//! parity stream is whatever remains.

#![no_main]

use libfuzzer_sys::fuzz_target;
use timberwolf_fuzz::samples;
use twmodem::fec::turbo::turbo_decode;

fuzz_target!(|data: &[u8]| {
    let [systematic, parity, iterations, rest @ ..] = data else {
        return;
    };
    let llrs = samples(rest);
    let (systematic, llrs) = llrs.split_at(usize::from(*systematic).min(llrs.len()));
    let (parity1, parity2) = llrs.split_at(usize::from(*parity).min(llrs.len()));
    let _ = turbo_decode(systematic, parity1, parity2, usize::from(iterations % 16));
});

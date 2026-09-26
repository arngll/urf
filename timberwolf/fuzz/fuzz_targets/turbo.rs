// SPDX-License-Identifier: ISC

//! Turbo decoding of three arbitrary f32 LLR streams of any lengths:
//! the first three bytes are the systematic and first parity streams'
//! lengths and the iteration count, and the third stream is the rest.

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

// SPDX-License-Identifier: ISC

//! FX.25 decoding from arbitrary bits: tag correlation, Reed-Solomon
//! correction and the inner HDLC frame.

#![no_main]

use libfuzzer_sys::fuzz_target;
use timberwolf_fuzz::bits;
use twl2::fx25::Fx25Decoder;

fuzz_target!(|data: &[u8]| {
    let mut decoder = Fx25Decoder::new();
    for bit in bits(data) {
        let _ = decoder.push_bit(bit);
    }
});

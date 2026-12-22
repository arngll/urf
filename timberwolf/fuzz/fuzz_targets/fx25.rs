// SPDX-License-Identifier: ISC

//! Decodes FX.25 from arbitrary bits.  This covers tag correlation,
//! Reed-Solomon correction and the inner HDLC frame.

#![no_main]

use libfuzzer_sys::fuzz_target;
use twl2::fx25::Fx25Decoder;

fuzz_target!(|data: &[u8]| {
    let mut decoder = Fx25Decoder::new();
    for bit in twl2::bits::lsb_first(data) {
        let _ = decoder.push_bit(bit);
    }
});

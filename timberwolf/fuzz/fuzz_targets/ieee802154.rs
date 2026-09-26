// SPDX-License-Identifier: ISC

//! IEEE 802.15.4 PHY frame decoding from arbitrary bytes, into the
//! 256-byte buffer the receiver uses.

#![no_main]

use libfuzzer_sys::fuzz_target;
use twl2::ieee802154::Ieee802154Decoder;

fuzz_target!(|data: &[u8]| {
    let mut buffer = [0u8; 256];
    let mut decoder = Ieee802154Decoder::new();
    for &byte in data {
        let _ = decoder.push_byte(byte, &mut buffer);
    }
});

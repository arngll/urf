// SPDX-License-Identifier: ISC

//! Decodes IEEE 802.15.4 PHY frames from arbitrary bytes, into a 256-byte
//! buffer like the receiver's.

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

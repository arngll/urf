// SPDX-License-Identifier: ISC

//! IL2P decoding from arbitrary bits, without and with the trailing CRC:
//! sync, header, Reed-Solomon blocks, descrambling and the CRC.

#![no_main]

use libfuzzer_sys::fuzz_target;
use twl2::il2p::{Il2pDecoder, TrailingCrc};

fuzz_target!(|data: &[u8]| {
    for crc in [TrailingCrc::Absent, TrailingCrc::Present] {
        let mut decoder = Il2pDecoder::new(crc);
        for bit in twl2::bits::lsb_first(data) {
            let _ = decoder.push_bit(bit);
        }
    }
});

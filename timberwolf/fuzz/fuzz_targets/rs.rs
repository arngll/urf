// SPDX-License-Identifier: ISC

//! Reed-Solomon decoding of an arbitrary codeword, for each FX.25 tag's
//! shortened code and IL2P's header and payload codes at any block size.
//! The first byte picks the code, the second IL2P's block length, and
//! the rest is the codeword as it came off the air.

#![no_main]

use libfuzzer_sys::fuzz_target;
use twl2::fx25::TAGS;
use twl2::rs::RsCodec;

/// IL2P's header and payload codes: RS with 2 and 16 roots, fcr 0.
const IL2P_ROOTS: [usize; 2] = [2, 16];

fuzz_target!(|data: &[u8]| {
    let [selector, length, wire @ ..] = data else {
        return;
    };
    let (codec, fill) = if selector & 1 == 0 {
        let tag = &TAGS[usize::from(selector / 2) % TAGS.len()];
        (
            RsCodec::fx25(tag.check_bytes),
            tag.k_radio..255 - tag.check_bytes,
        )
    } else {
        let roots = IL2P_ROOTS[usize::from(selector / 2) % IL2P_ROOTS.len()];
        let sent = roots + 1 + usize::from(*length) % (255 - roots);
        (RsCodec::new(roots, 0, 1), 0..255 - sent)
    };
    let mut codeword = [0u8; 255];
    for (symbol, &byte) in codeword
        .iter_mut()
        .enumerate()
        .filter(|(index, _)| !fill.contains(index))
        .map(|(_, symbol)| symbol)
        .zip(wire)
    {
        *symbol = byte;
    }
    let _ = codec.decode(&mut codeword, fill);
});

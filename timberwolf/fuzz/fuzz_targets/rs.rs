// SPDX-License-Identifier: ISC

//! Runs Reed-Solomon decoding on an arbitrary codeword.  This covers the
//! shortened code of each FX.25 tag, and IL2P's header and payload codes at
//! any block size.  The first byte selects the code, the second gives
//! IL2P's block length, and the rest is the codeword as received.

#![no_main]

use libfuzzer_sys::fuzz_target;
use twl2::fx25::TAGS;
use twl2::rs::RsCodec;

/// The number of roots of IL2P's header and payload codes, which both have
/// first_root 0.
const IL2P_ROOTS: [usize; 2] = [2, 16];

fuzz_target!(|data: &[u8]| {
    let [selector, length, wire @ ..] = data else {
        return;
    };
    let (codec, fill) = if selector & 1 == 0 {
        let tag = &TAGS[usize::from(selector / 2) % TAGS.len()];
        (RsCodec::fx25(tag.check_bytes), tag.k_radio..255 - tag.check_bytes)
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

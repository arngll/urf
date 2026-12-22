// SPDX-License-Identifier: ISC

//! Decodes HDLC from arbitrary bits, with both the hard and the soft
//! decoder.  For the soft decoder, each group of five bytes is eight bits
//! followed by their f32 confidence.

#![no_main]

use libfuzzer_sys::fuzz_target;
use twl2::hdlc::HdlcDecoder;

fuzz_target!(|data: &[u8]| {
    let mut buf = [0u8; 4096];
    let mut hard = HdlcDecoder::new();
    for bit in twl2::bits::lsb_first(data) {
        let _ = hard.push_bit(bit, &mut buf);
    }
    let mut soft = HdlcDecoder::new();
    let mut confidences = Vec::new();
    let (records, _) = data.as_chunks::<5>();
    for &[byte, confidence @ ..] in records {
        let confidence = f32::from_le_bytes(confidence);
        for bit in twl2::bits::lsb_first(&[byte]) {
            let _ = soft.push_bit_soft(bit, confidence, &mut buf, &mut confidences);
        }
    }
});

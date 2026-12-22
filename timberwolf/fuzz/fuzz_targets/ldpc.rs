// SPDX-License-Identifier: ISC

//! Runs the LDPC decoders on arbitrary input.  The bit-flipping decoder
//! gets received bytes of any length for each code, belief propagation gets
//! f32 LLRs for the short codes, and the TC512 stream decoder that the PSK
//! receiver uses gets bits.  The first byte selects the code.

#![no_main]

use libfuzzer_sys::fuzz_target;
use timberwolf_fuzz::samples;
use twmodem::fec::ldpc::{self, LDPCCode, stream};
use twmodem::fec::ldpc_bp::BpDecoder;

const CODES: [LDPCCode; 9] = [
    LDPCCode::TC128,
    LDPCCode::TC256,
    LDPCCode::TC512,
    LDPCCode::TM1280,
    LDPCCode::TM1536,
    LDPCCode::TM2048,
    LDPCCode::TM5120,
    LDPCCode::TM6144,
    LDPCCode::TM8192,
];
const SHORT_CODES: [LDPCCode; 3] = [LDPCCode::TC128, LDPCCode::TC256, LDPCCode::TC512];

fuzz_target!(|data: &[u8]| {
    let [selector, received @ ..] = data else {
        return;
    };
    let code = CODES[usize::from(*selector) % CODES.len()];
    let _ = ldpc::decode(code, received, 20);

    let short = SHORT_CODES[usize::from(*selector) % SHORT_CODES.len()];
    let llrs = samples(received);
    if let Some(llrs) = llrs.get(..short.n()) {
        let _ = BpDecoder::new(short).decode(llrs, 10);
    }

    let mut receiver = stream::Receiver::default();
    for bit in twl2::bits::lsb_first(received) {
        let _ = receiver.push(bit);
    }
});

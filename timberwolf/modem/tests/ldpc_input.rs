// SPDX-License-Identifier: MIT

use twmodem::fec::ldpc::{LDPCCode, decode};

#[test]
#[ignore]
fn malformed_codeword_lengths_return_none_for_every_code() {
    use LDPCCode::*;
    for (code, bytes) in [
        (TC128, 16),
        (TC256, 32),
        (TC512, 64),
        (TM1280, 160),
        (TM1536, 192),
        (TM2048, 256),
        (TM5120, 640),
        (TM6144, 768),
        (TM8192, 1024),
    ] {
        for length in [0, 1, bytes - 1, bytes + 1] {
            assert_eq!(decode(code, &vec![0xa5; length], 20), None);
        }
    }
}

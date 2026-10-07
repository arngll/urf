// SPDX-License-Identifier: ISC

use twmodem::fec::ldpc::{LDPCCode, decode};

#[test]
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

#[test]
#[ignore = "timberwolf-z1r.5: belief propagation asserts the soft values match the code's length"]
fn belief_propagation_refuses_soft_values_of_any_other_length() {
    use twmodem::fec::ldpc_bp::BpDecoder;
    for (code, variables) in [(LDPCCode::TC128, 128), (LDPCCode::TC512, 512)] {
        for length in [0, 1, variables - 1, variables + 1] {
            assert_eq!(
                format!("{:?}", BpDecoder::new(code).decode(&vec![1.0; length], 10)),
                format!("Err(LengthMismatch {{ variables: {variables}, soft_values: {length} }})")
            );
        }
    }
}

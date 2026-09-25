// SPDX-License-Identifier: MIT

use twmodem::fec::turbo::turbo_decode;

#[test]
#[ignore]
fn mismatched_stream_lengths_return_exact_errors() {
    for (systematic, parity1, parity2, expected) in [
        (
            2,
            1,
            2,
            "Err(LengthMismatch { systematic: 2, parity1: 1, parity2: 2 })",
        ),
        (
            2,
            3,
            2,
            "Err(LengthMismatch { systematic: 2, parity1: 3, parity2: 2 })",
        ),
        (
            2,
            2,
            1,
            "Err(LengthMismatch { systematic: 2, parity1: 2, parity2: 1 })",
        ),
        (
            2,
            2,
            3,
            "Err(LengthMismatch { systematic: 2, parity1: 2, parity2: 3 })",
        ),
        (
            0,
            1,
            0,
            "Err(LengthMismatch { systematic: 0, parity1: 1, parity2: 0 })",
        ),
        (
            0,
            0,
            1,
            "Err(LengthMismatch { systematic: 0, parity1: 0, parity2: 1 })",
        ),
    ] {
        for iterations in [0, 6] {
            let result = turbo_decode(
                &vec![1.0; systematic],
                &vec![1.0; parity1],
                &vec![1.0; parity2],
                iterations,
            );
            assert_eq!(format!("{result:?}"), expected);
        }
    }
}

#[test]
#[ignore]
fn matched_streams_preserve_empty_clean_and_zero_iteration_results() {
    assert_eq!(format!("{:?}", turbo_decode(&[], &[], &[], 6)), "Ok([])");
    assert_eq!(
        format!("{:?}", turbo_decode(&[1.0; 8], &[1.0; 8], &[1.0; 8], 6)),
        "Ok([false, false, false, false, false, false, false, false])"
    );
    assert_eq!(
        format!("{:?}", turbo_decode(&[-1.0, 1.0], &[0.0; 2], &[0.0; 2], 0)),
        "Ok([true, false])"
    );
}

// SPDX-License-Identifier: ISC

use serde_json::{Value, json};
use std::process::Command;

const USAGE: &str = "usage: decode WAV [--phase-correction FACTOR | --modem bpsk1200|qpsk3600]";

fn refused(args: &[&str]) -> (Option<i32>, Value) {
    let output = Command::new(env!("CARGO_BIN_EXE_decode"))
        .args(args)
        .output()
        .unwrap();
    (
        output.status.code(),
        serde_json::from_slice(&output.stdout).unwrap(),
    )
}

#[test]
fn decode_refuses_arguments_it_does_not_take() {
    let wrong: [&[&str]; 4] = [
        &[],
        &["a.wav", "b.wav"],
        &["a.wav", "--frobnicate", "1"],
        &["a.wav", "--modem", "afsk1200"],
    ];
    for args in wrong {
        assert_eq!(
            refused(args),
            (Some(2), json!({"blocked": true, "error": USAGE})),
            "{args:?}"
        );
    }
}

#[test]
fn decode_refuses_a_phase_correction_outside_zero_to_one() {
    let error = "phase correction must be finite and between 0 and 1";
    for phase in ["1.5", "-0.1", "NaN", "inf"] {
        assert_eq!(
            refused(&["a.wav", "--phase-correction", phase]),
            (Some(2), json!({"blocked": true, "error": error})),
            "{phase}"
        );
    }
    assert_eq!(
        refused(&["a.wav", "--phase-correction", "half"]),
        (
            Some(2),
            json!({"blocked": true, "error": "invalid float literal"})
        )
    );
}

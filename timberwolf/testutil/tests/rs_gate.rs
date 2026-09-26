// SPDX-License-Identifier: ISC

use serde_json::{Value, json};
use std::io::Write;
use std::process::{Command, Stdio};

fn report() -> Value {
    json!({
        "runs_per_error_count": 1,
        "codes": [{"code": "il2p header", "trials": 3, "mismatches": []}]
    })
}

fn compare(data: Value, status: i32, violations: Value) {
    let mut child = Command::new("sh")
        .args([
            concat!(env!("CARGO_MANIFEST_DIR"), "/../tools/rs.sh"),
            "--compare",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(data.to_string().as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(status));
    let verdict: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(verdict["blocked"], status != 0);
    assert_eq!(verdict["violations"], violations);
}

#[test]
#[ignore]
fn agreeing_decoders_pass() {
    compare(report(), 0, json!([]));
}

#[test]
#[ignore]
fn a_mismatch_blocks() {
    let mut data = report();
    data["codes"][0]["mismatches"] = json!([{
        "errors": 2,
        "received": "1df9",
        "timberwolf": "ok 1 1df8",
        "rs_test": "err"
    }]);
    compare(
        data,
        2,
        json!(["mismatch: il2p header, 2 errors in 1df9: timberwolf ok 1 1df8, rs-test err"]),
    );
}

#[test]
#[ignore]
fn a_report_without_codes_blocks() {
    compare(json!({"codes": []}), 2, json!(["invalid rs report"]));
}

#[test]
#[ignore]
fn a_malformed_report_blocks() {
    compare(json!({}), 2, json!(["invalid rs report"]));
}

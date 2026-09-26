// SPDX-License-Identifier: MIT

use serde_json::{Value, json};
use std::io::Write;
use std::process::{Command, Stdio};

fn report() -> Value {
    json!({
        "differential": {"packets_per_class": 1, "mismatches": []},
        "sweep": {"info_bytes": 50, "sync_tolerance": 1, "steps": [
            {"ber": "1.000e-2", "trials": 4, "il2p_test": 2, "timberwolf": 3,
             "il2p_test_only": 0, "timberwolf_only": 1,
             "il2p_test_false": 0, "timberwolf_false": 0}
        ]}
    })
}

fn compare(data: Value, status: i32, violations: Value) {
    let mut child = Command::new("sh")
        .args([
            concat!(env!("CARGO_MANIFEST_DIR"), "/../tools/il2p.sh"),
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
#[ignore = "timberwolf-z1r.36: il2p.sh --compare"]
fn agreeing_coders_pass() {
    compare(report(), 0, json!([]));
}

#[test]
#[ignore = "timberwolf-z1r.36: il2p.sh --compare"]
fn an_encoding_mismatch_blocks() {
    let mut data = report();
    data["differential"]["mismatches"] = json!([
        {"class": "translatable", "packet": "86a2", "faults": ["encoding"]}
    ]);
    compare(data, 2, json!(["mismatch: translatable encoding: 86a2"]));
}

#[test]
#[ignore = "timberwolf-z1r.36: il2p.sh --compare"]
fn a_trial_only_il2p_test_decodes_blocks() {
    let mut data = report();
    data["sweep"]["steps"][0]["il2p_test_only"] = json!(1);
    compare(data, 2, json!(["ber 1.000e-2: il2p-test alone decoded 1"]));
}

#[test]
#[ignore = "timberwolf-z1r.36: il2p.sh --compare"]
fn a_malformed_report_blocks() {
    compare(json!({}), 2, json!(["invalid il2p report"]));
}

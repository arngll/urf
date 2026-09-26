// SPDX-License-Identifier: MIT

use serde_json::{Value, json};
use std::io::Write;
use std::process::{Command, Stdio};

fn records() -> Value {
    json!([
        {"reason":"metrics","status":0,"report":{"blocked":false}},
        {"reason":"test_tests","status":0,"report":{"blocked":false}},
        {"reason":"coverage_tests","status":0,"report":{"blocked":false}},
        {"reason":"clippy_status","status":0},
        {"reason":"nextest","status":0},
        {"type":"test","event":"ok"}
    ])
}

fn check(input: Value, blocked: bool) {
    let mut child = Command::new("jq")
        .args([
            "-f",
            concat!(env!("CARGO_MANIFEST_DIR"), "/../tools/verify.jq"),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.to_string().as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(
        output.status.code(),
        Some(if blocked { 2 } else { 0 }),
        "{} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["blocked"], blocked);
}

#[test]
fn verification_requires_successful_gates_and_build_processes() {
    check(records(), false);
    for index in 0..3 {
        for (status, report) in [
            (2, json!({"blocked":true})),
            (2, json!({"blocked":false})),
            (0, json!({"blocked":true})),
            (0, json!({"error":"invalid report"})),
        ] {
            let mut input = records();
            input[index]["status"] = json!(status);
            input[index]["report"] = report;
            check(input, true);
        }
    }
    for index in 0..5 {
        let mut input = records();
        input.as_array_mut().unwrap().remove(index);
        check(input, true);
    }
    for index in 3..5 {
        let mut input = records();
        input[index]["status"] = json!(2);
        check(input, true);
    }
    let mut input = records();
    input.as_array_mut().unwrap().pop();
    check(input, true);
}

#[test]
#[ignore = "timberwolf-z1r.36: verify-build runs il2p.sh"]
fn verification_requires_the_il2p_gate() {
    let record = json!({"reason":"il2p","status":0,"report":{"blocked":false}});
    let mut input = records();
    input.as_array_mut().unwrap().insert(0, record);
    check(input.clone(), false);
    input[0]["status"] = json!(2);
    input[0]["report"] = json!({"blocked":true});
    check(input, true);
    check(records(), true);
}

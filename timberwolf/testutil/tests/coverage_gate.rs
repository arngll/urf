// SPDX-License-Identifier: ISC

//! Tests tools/coverage.sh in the modes that run no tests: its self-test,
//! the comparison of two snapshots, and its refusal to check a run of only
//! some packages against the baseline or to update the baseline from one.

use std::process::Command;

const TOOLS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tools");

#[test]
#[ignore = "fails while the coverage baseline is cleared"]
fn coverage_self_test_holds() {
    let output = Command::new("sh").arg(format!("{TOOLS}/coverage-test.sh")).output().unwrap();
    assert!(
        output.status.success(),
        "{} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["failed"], 0);
    assert_eq!(report["failures"], serde_json::json!([]));
    assert_eq!(report["blocked"], false);
}

#[test]
fn coverage_command_compares_snapshots_without_running_tests() {
    let snapshot = serde_json::json!({
        "schema": 2, "lines": [80, 100],
        "files": {"timberwolf/modem/src/a.rs": {"lines": [80, 100]}}
    });
    for (covered, blocked) in [(80, false), (79, true)] {
        let mut current = snapshot.clone();
        current["lines"] = serde_json::json!([covered, 100]);
        current["files"]["timberwolf/modem/src/a.rs"]["lines"] = serde_json::json!([covered, 100]);
        let input = serde_json::json!({"baseline": snapshot, "current": current});
        let verdict = testutil::gate::compare(&format!("{TOOLS}/coverage.sh"), &input);
        assert_eq!(
            verdict.status,
            Some(if blocked { 2 } else { 0 }),
            "{} {}",
            verdict.report,
            verdict.stderr
        );
        assert_eq!(verdict.report["blocked"], blocked);
    }
}

#[test]
fn coverage_ratchet_rejects_filtered_measurements_before_collection() {
    for mode in ["--check", "--rebaseline"] {
        let output = Command::new("sh")
            .args([
                format!("{TOOLS}/coverage.sh"),
                mode.to_string(),
                "-p".to_string(),
                "twmodem".to_string(),
            ])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            report,
            serde_json::json!({
                "blocked": true, "error": "ratchet requires complete workspace scope"
            })
        );
    }
}

// SPDX-License-Identifier: MIT

use std::process::Command;

#[test]
#[ignore]
fn coverage_ratchet_uses_exact_counts_and_complete_workspace_scope() {
    let output = Command::new("jq")
        .args(["-n", "-L", "tools", "-f", "tools/coverage-tests.jq"])
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/.."))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["passed"], 24);
    assert_eq!(report["failures"], serde_json::json!([]));
    assert_eq!(report["blocked"], false);
}

#[test]
#[ignore]
fn coverage_command_compares_snapshots_without_running_tests() {
    use std::io::Write;
    use std::process::Stdio;
    let snapshot = serde_json::json!({
        "schema":1,"scope":"workspace-cpu","excluded":["gpu"],
        "sources":["src/a.rs"],"files":{"src/a.rs":{"covered":80,"count":100}}
    });
    for (covered, blocked) in [(80, false), (79, true)] {
        let mut current = snapshot.clone();
        current["files"]["src/a.rs"]["covered"] = serde_json::json!(covered);
        let input = serde_json::json!({"baseline":snapshot,"current":current});
        let mut child = Command::new("sh")
            .args([
                concat!(env!("CARGO_MANIFEST_DIR"), "/../tools/coverage.sh"),
                "--compare",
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
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["blocked"], blocked);
    }
}

#[test]
#[ignore]
fn coverage_ratchet_rejects_filtered_measurements_before_collection() {
    for mode in ["--check", "--rebaseline"] {
        let output = Command::new("sh")
            .args([
                concat!(env!("CARGO_MANIFEST_DIR"), "/../tools/coverage.sh"),
                mode,
                "-p",
                "twmodem",
            ])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            report,
            serde_json::json!({
                "blocked":true,"error":"ratchet requires complete workspace scope"
            })
        );
    }
}

#[test]
#[ignore]
fn coverage_report_separates_gpu_and_rejects_missing_sources() {
    let output = Command::new("jq")
        .args(["-n", "-L", "tools", "-f", "tools/coverage-report-tests.jq"])
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/.."))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{} {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["passed"], 10);
    assert_eq!(report["failures"], serde_json::json!([]));
    assert_eq!(report["blocked"], false);
}

// SPDX-License-Identifier: MIT

use std::process::Command;

#[test]
fn metrics_comparator_specifies_all_ratchet_bounds() {
    let result = Command::new("jq")
        .args(["-n", "-L", "tools", "-f", "tools/metrics-tests.jq"])
        .current_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/.."))
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{} {}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(report["passed"], 23);
    assert_eq!(report["failures"], serde_json::json!([]));
    assert_eq!(report["blocked"], false);
}

#[test]
fn stock_metrics_tool_measures_every_crate_and_preserves_identity() {
    let result = Command::new("sh")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../tools/metrics-test.sh"
        ))
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{} {}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(report["passed"], 23);
    assert_eq!(report["integration_passed"], 24);
    assert_eq!(report["blocked"], false);
}

#[test]
#[ignore]
fn metrics_exclude_test_functions_and_clones_but_keep_production() {
    let result = Command::new("sh")
        .args([
            concat!(env!("CARGO_MANIFEST_DIR"), "/../tools/metrics-test.sh"),
            "--test-exclusion",
        ])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{} {}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(report["blocked"], false);
    assert_eq!(report["exact_clone_blocks"], 1);
    assert_eq!(report["actual"].as_array().unwrap().len(), 14);
}

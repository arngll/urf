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

// SPDX-License-Identifier: ISC

//! The workspace's metrics gate, tools/metrics.sh, holds to its
//! specification.  Neither test builds or measures the workspace: the
//! comparison runs on synthetic snapshots, and tools/metrics-test.sh on
//! fixtures and a scratch workspace of its own.

use std::process::Command;

const WORKSPACE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");

fn run(command: &mut Command) -> serde_json::Value {
    let result = command.current_dir(WORKSPACE).output().unwrap();
    assert!(
        result.status.success(),
        "{} {}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
    serde_json::from_slice(&result.stdout).unwrap()
}

#[test]
fn metrics_comparator_specifies_all_ratchet_bounds() {
    let report =
        run(Command::new("jq").args(["-n", "-L", "tools", "-f", "tools/metrics-tests.jq"]));
    assert_eq!(report["failures"], serde_json::json!([]));
    assert_eq!(report["blocked"], false);
}

#[test]
fn metrics_tool_measures_every_crate_with_test_code_apart() {
    let report = run(Command::new("sh").arg("tools/metrics-test.sh"));
    assert_eq!(report["failures"], serde_json::json!([]));
    assert_eq!(report["blocked"], false);
    assert!(report["integration"].as_u64().unwrap() > 0);
}

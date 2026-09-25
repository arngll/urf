use serde_json::{Value, json};
use std::io::Write;
use std::process::{Command, Stdio};

fn input() -> Value {
    json!({
        "baseline": {"track": {"sha256": "abc", "counts": {"single": 2, "multi": 2}}},
        "reference": {"track": {"sha256": "abc", "frames": ["01", "02", "03"]}},
        "current": {"track": {"sha256": "abc", "frames": {"single": ["01", "02"], "multi": ["01", "02"]}}}
    })
}

fn compare(input: Value, status: i32, violations: Value) {
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../tools/decode.sh");
    let mut child = Command::new("sh")
        .args([script, "--compare"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.to_string().as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(status));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["blocked"], status != 0);
    assert_eq!(report["violations"], violations);
}

#[test]
fn unchanged_counts_pass() {
    compare(input(), 0, json!([]));
}

#[test]
fn duplicate_frames_do_not_hide_a_count_drop() {
    let mut data = input();
    data["current"]["track"]["frames"]["single"] = json!(["01", "01"]);
    compare(data, 2, json!(["track/single: count 1 below 2"]));
}

#[test]
fn unknown_frame_blocks_even_when_count_is_unchanged() {
    let mut data = input();
    data["current"]["track"]["frames"]["single"] = json!(["01", "ff"]);
    compare(data, 2, json!(["track/single: unknown frame ff"]));
}

#[test]
fn additional_reference_frame_is_allowed() {
    let mut data = input();
    data["current"]["track"]["frames"]["single"] = json!(["01", "02", "03"]);
    compare(data, 0, json!([]));
}

#[test]
fn missing_configuration_blocks() {
    let mut data = input();
    data["current"]["track"]["frames"]
        .as_object_mut()
        .unwrap()
        .remove("single");
    compare(data, 2, json!(["track: configuration set changed"]));
}

#[test]
fn missing_track_blocks() {
    let mut data = input();
    data["current"] = json!({});
    compare(data, 2, json!(["track set changed"]));
}

#[test]
fn changed_audio_blocks() {
    let mut data = input();
    data["current"]["track"]["sha256"] = json!("changed");
    compare(data, 2, json!(["track: audio hash changed"]));
}

#[test]
fn reference_for_different_audio_blocks() {
    let mut data = input();
    data["reference"]["track"]["sha256"] = json!("changed");
    compare(data, 2, json!(["track: reference audio hash differs"]));
}

#[test]
fn malformed_input_blocks() {
    compare(json!({}), 2, json!(["invalid decode report"]));
}

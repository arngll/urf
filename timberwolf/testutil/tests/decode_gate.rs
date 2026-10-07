use serde_json::{Value, json};
use std::io::Write;
use std::process::{Command, Stdio};

fn frames(hex: &[&str]) -> Value {
    json!(
        hex.iter()
            .map(|hex| json!({"hex":hex,"well_formed": *hex != "ff"}))
            .collect::<Vec<_>>()
    )
}

fn input() -> Value {
    json!({
        "baseline": {"track": {"sha256": "abc", "counts": {"single": 2, "multi": 2}}},
        "reference": {"track": {"sha256": "abc", "frames": ["01", "02", "03"]}},
        "current": {"track": {"sha256": "abc", "frames": {"single": frames(&["01", "02"]), "multi": frames(&["01", "02"])}}}
    })
}

fn compare(input: Value, status: i32, violations: Value) -> Value {
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tools/decode.sh");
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
    report
}

#[test]
fn unchanged_counts_pass() {
    compare(input(), 0, json!([]));
}

#[test]
fn duplicate_frames_do_not_hide_a_count_drop() {
    let mut data = input();
    data["current"]["track"]["frames"]["single"] = frames(&["01", "01"]);
    compare(data, 2, json!(["track/single: count 1 below 2"]));
}

#[test]
fn malformed_frame_blocks_even_when_count_is_unchanged() {
    let mut data = input();
    data["current"]["track"]["frames"]["single"] = frames(&["01", "ff"]);
    compare(data, 2, json!(["track/single: malformed AX.25 frame ff"]));
}

#[test]
fn an_allowed_frame_passes_on_its_track() {
    let mut data = input();
    data["current"]["track"]["frames"]["single"] = frames(&["01", "02", "ff"]);
    data["allowed"] = json!([{"track": "track", "hex": "ff", "reason": "noise"}]);
    compare(data, 0, json!([]));
}

#[test]
fn an_allowed_track_with_a_different_frame_blocks() {
    let mut data = input();
    data["current"]["track"]["frames"]["single"] = frames(&["01", "02", "ff"]);
    data["reference"]["track"]["exact"] = json!(true);
    data["current"]["track"]["frames"]["multi"] = frames(&["01", "02", "fe"]);
    data["allowed"] = json!([{"track": "track", "hex": "ff", "reason": "noise"}]);
    compare(
        data,
        2,
        json!(["track/multi: frame absent from the reference fe"]),
    );
}

#[test]
fn an_allowed_frame_no_longer_decoded_blocks() {
    let mut data = input();
    data["allowed"] = json!([{"track": "track", "hex": "ff", "reason": "noise"}]);
    compare(
        data,
        2,
        json!(["track: allowed frame ff no longer decoded"]),
    );
}

#[test]
fn additional_reference_frame_is_allowed() {
    let mut data = input();
    data["current"]["track"]["frames"]["single"] = frames(&["01", "02", "03"]);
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

#[test]
fn well_formed_extra_is_an_improvement() {
    let frame = "a666aaaab0a860968a6ca4b2b4e0a48a9882b24060ae92888a40406103f0602e5b4a6c21683e2f5d2234507d0d";
    let mut data = input();
    data["current"]["track"]["frames"]["single"] = frames(&["01", frame]);
    let report = compare(data, 0, json!([]));
    assert_eq!(
        report["improvements"],
        json!([{"track":"track", "configuration":"single", "hex":frame}])
    );
    assert_eq!(report["counts"]["track"]["single"], 2);
}

#[test]
fn malformed_extra_header_blocks() {
    let mut data = input();
    data["current"]["track"]["frames"]["single"] = frames(&["01", "ff"]);
    compare(data, 2, json!(["track/single: malformed AX.25 frame ff"]));
}

#[test]
fn missing_classification_blocks() {
    let mut data = input();
    data["current"]["track"]["frames"]["single"][0]
        .as_object_mut()
        .unwrap()
        .remove("well_formed");
    compare(data, 2, json!(["invalid decode report"]));
}

#[test]
fn conflicting_duplicate_classification_blocks() {
    let mut data = input();
    data["current"]["track"]["frames"]["single"] = json!([
        {"hex":"01", "well_formed":true},
        {"hex":"01", "well_formed":false},
        {"hex":"02", "well_formed":true}
    ]);
    compare(data, 2, json!(["track/single: malformed AX.25 frame 01"]));
}

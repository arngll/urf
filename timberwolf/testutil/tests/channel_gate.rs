// SPDX-License-Identifier: MIT

use serde_json::{Value, json};
use std::io::Write;
use std::process::{Command, Stdio};

fn input() -> Value {
    let parameters = json!({"snr_db":12,"frequency_hz":0,"drift_ppm":0,"deemphasis":false});
    json!({
        "baseline":{"seed":42,"cases":{"qpsk/hdlc/12":{
            "parameters":parameters,"sent":["01","02"],"minimum":2}}},
        "current":{"seed":42,"cases":{"qpsk/hdlc/12":{
            "parameters":parameters,"sent":["01","02"],"decoded":["01","02"]}}}
    })
}

fn compare(data: Value, status: i32, violations: Value) {
    let mut child = Command::new("sh")
        .args([
            concat!(env!("CARGO_MANIFEST_DIR"), "/../tools/channel.sh"),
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
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["blocked"], status != 0);
    assert_eq!(report["violations"], violations);
}

#[test]
#[ignore]
fn identical_channel_measurements_pass() {
    compare(input(), 0, json!([]));
}

#[test]
#[ignore]
fn duplicate_decodes_do_not_hide_frame_loss() {
    let mut data = input();
    data["current"]["cases"]["qpsk/hdlc/12"]["decoded"] = json!(["01", "01"]);
    compare(data, 2, json!(["qpsk/hdlc/12: count 1 below 2"]));
}

#[test]
#[ignore]
fn wrong_decoded_bytes_block_even_when_count_increases() {
    let mut data = input();
    data["current"]["cases"]["qpsk/hdlc/12"]["decoded"] = json!(["01", "02", "ff"]);
    compare(data, 2, json!(["qpsk/hdlc/12: unexpected frame ff"]));
}

#[test]
#[ignore]
fn changed_seed_blocks() {
    let mut data = input();
    data["current"]["seed"] = json!(43);
    compare(data, 2, json!(["seed changed"]));
}

#[test]
#[ignore]
fn changed_impairment_blocks() {
    let mut data = input();
    data["current"]["cases"]["qpsk/hdlc/12"]["parameters"]["snr_db"] = json!(20);
    compare(data, 2, json!(["qpsk/hdlc/12: parameters changed"]));
}

#[test]
#[ignore]
fn changed_transmitted_frames_block() {
    let mut data = input();
    data["current"]["cases"]["qpsk/hdlc/12"]["sent"] = json!(["01", "03"]);
    compare(data, 2, json!(["qpsk/hdlc/12: transmitted frames changed"]));
}

#[test]
#[ignore]
fn missing_curve_blocks() {
    let mut data = input();
    data["current"]["cases"] = json!({});
    compare(data, 2, json!(["case set changed"]));
}

#[test]
#[ignore]
fn malformed_measurement_blocks() {
    let mut data = input();
    data["current"]["cases"]["qpsk/hdlc/12"]["decoded"] = json!(["not-hex"]);
    compare(data, 2, json!(["invalid channel report"]));
}

#[test]
#[ignore]
fn clean_control_must_recover_every_transmitted_frame() {
    let mut data = input();
    for side in ["baseline", "current"] {
        data[side]["cases"]["qpsk/hdlc/12"]["parameters"]["snr_db"] = Value::Null;
    }
    data["baseline"]["cases"]["qpsk/hdlc/12"]["minimum"] = json!(0);
    data["current"]["cases"]["qpsk/hdlc/12"]["decoded"] = json!([]);
    compare(
        data,
        2,
        json!(["qpsk/hdlc/12: clean control recovered 0 of 2"]),
    );
}

#[test]
#[ignore]
fn recovered_frames_above_baseline_pass() {
    let mut data = input();
    data["baseline"]["cases"]["qpsk/hdlc/12"]["minimum"] = json!(1);
    compare(data, 0, json!([]));
}

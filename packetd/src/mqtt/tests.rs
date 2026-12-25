// SPDX-License-Identifier: ISC

use super::*;
use urf::ax25;
use urf::ax25::codec::Addressed;
use urf::station::testing::id;
use urf_protocol::ax25::Pid;

#[test]
fn a_trace_names_the_frame_as_the_monitor_does() {
    let frame = ax25::codec::Frame::ui(
        id("W1AW"),
        id("N7LEM"),
        &[id("RELAY"), id("WIDE2-1")],
        Pid::NoLayer3,
        b"Hello\r\x01",
    );
    let mut heard = Addressed::parse(&frame.encode()).unwrap();
    heard.digipeat(&[id("RELAY")]);
    let raw = heard.encode();
    let classified = protocol::classify(&raw);
    let Frame::Ax25(seen) = monitor::decoded(&classified, None, &raw) else {
        panic!("not an AX.25 frame");
    };
    let trace = trace_of(&seen.frame, "vhf0".into(), Direction::Rcvd, 12_345_678);
    assert_eq!(
        serde_json::to_string(&trace).unwrap(),
        r#"{"from":"N7LEM","to":"W1AW","digis":["RELAY*","WIDE2-1"],"frame_type":"UI pid=F0 len=7","body":"Hello\n.","port":"vhf0","direction":"rcvd","timestamp":12345}"#
    );
}

#[test]
fn the_beacon_names_the_station_its_uptime_and_the_version() {
    let beacon = Beacon { call: "N7LEM".into(), uptime_secs: 3600, version: "0.1.0" };
    assert_eq!(
        serde_json::to_string(&beacon).unwrap(),
        r#"{"call":"N7LEM","uptime_secs":3600,"version":"0.1.0"}"#
    );
}

#[test]
fn topics_name_the_station_the_direction_and_the_port() {
    assert_eq!(
        trace_topic(id("N7LEM"), Direction::Sent, "vhf0"),
        "PACKETNODE/ax25/trace/bpqformat/N7LEM/sent/vhf0"
    );
    assert_eq!(kiss_topic(id("N7LEM"), Direction::Rcvd, "vhf0"), "PACKETNODE/kiss/N7LEM/rcvd/vhf0");
}

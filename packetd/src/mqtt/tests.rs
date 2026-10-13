// SPDX-License-Identifier: ISC

use super::*;
use urf_protocol::ax25::Pid;
use urf_protocol::ax25::UnnumberedKind;

fn id(call: &str) -> station::Id {
    station::Id::try_from(call).unwrap()
}

#[test]
fn a_trace_names_the_frame_as_the_monitor_does() {
    let frame = Frame::ui(
        id("W1AW"),
        id("N7LEM"),
        &[id("RELAY"), id("WIDE2-1")],
        Pid::NoLayer3,
        b"Hello\r\x01",
    );
    let mut heard = Addressed::parse(&frame.encode()).unwrap();
    heard.digipeat(&[id("RELAY")]);
    let trace = trace_of(&heard.encode(), "vhf0".into(), Direction::Rcvd, 12_345_678).unwrap();
    assert_eq!(
        serde_json::to_string(&trace).unwrap(),
        r#"{"from":"N7LEM","to":"W1AW","digis":["RELAY*","WIDE2-1"],"frame_type":"UI pid=F0 len=7","body":"Hello\n.","port":"vhf0","direction":"rcvd","timestamp":12345}"#
    );
}

#[test]
fn a_frame_that_is_not_ax25_has_no_trace() {
    assert!(
        trace_of(
            &Bytes::from_static(&[0u8; 10]),
            "vhf0".into(),
            Direction::Rcvd,
            0
        )
        .is_none()
    );
}

#[test]
fn the_control_text_says_the_kind_the_numbers_and_the_bit() {
    let sabm = Frame::command_u(id("W1AW"), id("N7LEM"), UnnumberedKind::Sabm, Poll::Poll);
    assert_eq!(control_text(&sabm), "SABM p");
}

#[test]
fn the_beacon_names_the_station_its_uptime_and_the_version() {
    let beacon = Beacon {
        call: "N7LEM".into(),
        uptime_secs: 3600,
        version: "0.1.0",
    };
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
    assert_eq!(
        kiss_topic(id("N7LEM"), Direction::Rcvd, "vhf0"),
        "PACKETNODE/kiss/N7LEM/rcvd/vhf0"
    );
}

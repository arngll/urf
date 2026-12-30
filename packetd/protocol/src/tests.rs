// SPDX-License-Identifier: ISC

use super::*;
use urf::arngll::testing::ham;
use urf::ax25;
use urf::station::testing::id;
use urf_protocol::ax25::Pid;

pub(crate) mod fixtures;
pub(crate) mod frames;
pub(crate) mod strategy;

// Known AX.25 frame (Figure 3.4 from Task 6): NJ7P ← N7LEM, I frame.
const AX25_FRAME: [u8; 16] = [
    0x9C, 0x94, 0x6E, 0xA0, 0x40, 0x40, 0xE0, 0x9C, 0x6E, 0x98, 0x8A, 0x9A, 0x40, 0x61, 0x3E, 0xF0,
];

// Known ARNGLL beacon (spec vector from Task 11).
const ARNGLL_FRAME: [u8; 26] = [
    0x05, 0x40, 0x13, 0x37, 0x5C, 0xAC, 0x70, 0xF8, 0x5C, 0xB6, 0x26, 0xE8, 0x06, 0x28, 0x39, 0x41,
    0x4D, 0x2D, 0x54, 0x41, 0x4B, 0x00, 0x29, 0x18, 0xFA, 0x9C,
];

#[test]
fn classify_ax25() {
    let result = classify(&AX25_FRAME).unwrap();
    let LinkFrame::Ax25(frame) = result else {
        panic!("expected Ax25 variant");
    };
    assert_eq!(frame.dst_id(), &id("NJ7P"));
    assert_eq!(frame.src_id(), &id("N7LEM"));
}

#[test]
fn classify_arngll() {
    let result = classify(&ARNGLL_FRAME).unwrap();
    let LinkFrame::Arngll(info, _payload) = result else {
        panic!("expected Arngll variant");
    };
    assert_eq!(info.frame_type, arngll::FrameType::Beacon);
    assert_eq!(info.network_id, Some(arngll::NetworkId(0x1337)));
}

#[test]
fn classify_too_short() {
    assert_eq!(classify(&[0x05, 0x40]), Err(ClassifyError::TooShort(2)));
}

#[test]
fn classify_arngll_v0_not_misclassified_as_ax25() {
    let arngll_v0 = arngll::FrameInfo::data(ham("X1X"), ham("N6DRC"), None);
    let bytes = arngll_v0.to_vec(b"test");
    let result = classify(&bytes).unwrap();
    let LinkFrame::Arngll(info, payload) = result else {
        panic!("expected Arngll variant");
    };
    assert_eq!(info.frame_type, arngll::FrameType::Data);
    assert_eq!(payload, b"test");
}

#[test]
fn classify_unrecognized() {
    assert_eq!(classify(&[0xFF, 0xFF, 0xFF, 0xFF, 0xFF]), Err(ClassifyError::Unrecognized));
}

#[test]
fn odd_second_octet_prefers_arngll_when_both_parsers_accept() {
    let raw = [
        0x70, 0x61, 0x9C, 0x94, 0x6E, 0xA0, 0xE0, 0x9C, 0x6E, 0x98, 0x8A, 0x9A, 0x40, 0x61, 0x3E,
        0xF0,
    ];
    assert!(ax25::codec::Addressed::parse(&raw).is_ok());
    let Ok(LinkFrame::Arngll(info, payload)) = classify(&raw) else {
        panic!("expected Arngll variant");
    };
    assert_eq!((info.version, info.frame_type), (1, arngll::FrameType::MacCommand));
    assert_eq!(info.network_id, Some(arngll::NetworkId(0x9C94)));
    assert_eq!(payload, [0x6E, 0x98, 0x8A, 0x9A, 0x40, 0x61, 0x3E, 0xF0]);
}

#[test]
fn even_second_octet_prefers_ax25_when_both_parsers_accept() {
    let raw = [
        0x70, 0x60, 0x9C, 0x94, 0x6E, 0xA0, 0xE0, 0x9C, 0x6E, 0x98, 0x8A, 0x9A, 0x40, 0x61, 0x3E,
        0xF0,
    ];
    assert!(arngll::FrameInfo::parse(&raw).is_ok());
    let Ok(LinkFrame::Ax25(frame)) = classify(&raw) else {
        panic!("expected Ax25 variant");
    };
    assert_eq!(frame.dst_id(), &id("80NJ7P"));
    assert_eq!(frame.src_id(), &id("N7LEM"));
    assert_eq!(frame.encode(), &raw[..]);
}

#[test]
fn an_ax25_frame_that_begins_as_an_ack_does_is_ax25() {
    let raw = [
        0x60, 0x60, 0x9C, 0x94, 0x6E, 0xA0, 0xE0, 0x9C, 0x6E, 0x98, 0x8A, 0x9A, 0x40, 0x61, 0x3E,
        0xF0,
    ];
    assert_eq!(arngll::FrameInfo::parse(&raw), Err(arngll::Error::AckWithPayload(11)));
    let Ok(LinkFrame::Ax25(frame)) = classify(&raw) else {
        panic!("expected Ax25 variant");
    };
    assert_eq!(frame.dst_id(), &id("00NJ7P"));
}

#[test]
fn a_ui_frame_with_no_pid_is_unrecognized() {
    let ui = ax25::codec::Frame::ui(id("NJ7P"), id("N7LEM"), &[], Pid::NoLayer3, b"").encode();
    assert_eq!(classify(&ui[..15]), Err(ClassifyError::Unrecognized));
}

// SPDX-License-Identifier: ISC

use urf::types::ax25::Frame;
use urf_protocol::ax25::ControlField;

use crate::support::station;

fn between(frame: &Frame, a: &str, b: &str) -> bool {
    let (a, b) = (station(a), station(b));
    (frame.src, frame.dst) == (a, b) || (frame.src, frame.dst) == (b, a)
}

fn from_to(frame: &Frame, src: &str, dst: &str) -> bool {
    (frame.src, frame.dst) == (station(src), station(dst))
}

pub fn unnumbered(frames: &[Frame], a: &str, b: &str) -> Vec<String> {
    frames
        .iter()
        .filter(|frame| between(frame, a, b))
        .filter(|frame| matches!(frame.control, ControlField::U { .. }))
        .map(|frame| format!("{}>{} {}", frame.src, frame.dst, frame.control))
        .collect()
}

pub fn texts(frames: &[Frame], src: &str, dst: &str) -> Vec<String> {
    frames
        .iter()
        .filter(|frame| from_to(frame, src, dst))
        .filter(|frame| matches!(frame.control, ControlField::I { .. }))
        .map(|frame| String::from_utf8_lossy(&frame.info).into_owned())
        .collect()
}

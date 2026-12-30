// SPDX-License-Identifier: ISC

use urf::monitor::{Frame, Hop};
use urf_protocol::ax25::ControlField;

use crate::packetd::station;

#[derive(Clone, Copy)]
pub struct Sent<'a> {
    pub from: &'a str,
    pub to: &'a str,
}

pub fn sent(frames: &[Frame], Sent { from, to }: Sent<'_>) -> Vec<Frame> {
    let (src, dst) = (station(from), station(to));
    frames.iter().filter(|frame| (frame.src, frame.dst) == (src, dst)).cloned().collect()
}

pub fn between(frames: &[Frame], ends: [&str; 2]) -> Vec<Frame> {
    let [a, b] = ends.map(station);
    let either_way = [(a, b), (b, a)];
    frames.iter().filter(|frame| either_way.contains(&(frame.src, frame.dst))).cloned().collect()
}

pub fn unnumbered(frames: &[Frame]) -> Vec<String> {
    frames
        .iter()
        .filter(|frame| matches!(frame.control, ControlField::U { .. }))
        .map(|frame| format!("{}>{} {}", frame.src, frame.dst, frame.control))
        .collect()
}

pub fn texts(frames: &[Frame]) -> Vec<String> {
    frames
        .iter()
        .filter(|frame| matches!(frame.control, ControlField::I { .. }))
        .map(|frame| String::from_utf8_lossy(&frame.info).into_owned())
        .collect()
}

pub fn unnumbered_with_paths(frames: &[Frame]) -> Vec<String> {
    frames
        .iter()
        .filter(|frame| matches!(frame.control, ControlField::U { .. }))
        .map(|frame| {
            let via: Vec<String> = frame.via.iter().map(Hop::to_string).collect();
            format!("{}>{} via {} {}", frame.src, frame.dst, via.join(","), frame.control)
        })
        .collect()
}

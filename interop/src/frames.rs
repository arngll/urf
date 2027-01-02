// SPDX-License-Identifier: ISC

use urf::monitor::wire::{How, Observed};
use urf::monitor::{Frame, Hop};
use urf::packet::link::Mode;
use urf_protocol::ax25::{ControlField, SupervisoryKind, UnnumberedKind};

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

pub fn modes(seen: &[Observed]) -> Vec<String> {
    let named = |mode: Option<Mode>| mode.map_or("in no known mode".to_owned(), |m| m.to_string());
    let mut modes: Vec<String> = seen
        .iter()
        .map(|observed| match observed.how {
            How::Received(reception) => {
                format!("received {}", named(reception.and_then(|heard| heard.mode)))
            }
            How::Transmitted(mode) => format!("transmitted {}", named(mode)),
        })
        .collect();
    modes.sort_unstable();
    modes.dedup();
    modes
}

pub fn ui(frames: &[Frame]) -> Vec<String> {
    frames
        .iter()
        .filter(|frame| matches!(frame.control, ControlField::U { kind: UnnumberedKind::Ui, .. }))
        .map(|frame| {
            let pid = frame.pid.map_or(0, u8::from);
            let text = String::from_utf8_lossy(&frame.info);
            format!("{}>{} pid {pid:02x} {text}", frame.src, frame.dst)
        })
        .collect()
}

pub fn information(frames: &[Frame], src: &str) -> Vec<String> {
    frames
        .iter()
        .filter(|frame| frame.src == station(src))
        .filter(|frame| matches!(frame.control, ControlField::I { .. }))
        .map(|frame| {
            let pid = frame.pid.map_or(0, u8::from);
            format!("{} pid {pid:02x} {} octets", frame.control, frame.info.len())
        })
        .collect()
}

pub fn moduli(frames: &[Frame]) -> Vec<u8> {
    let mut moduli: Vec<u8> = frames
        .iter()
        .filter_map(|frame| match frame.control {
            ControlField::I { nr, .. } | ControlField::S { nr, .. } => Some(nr.modulus().value()),
            ControlField::U { .. } => None,
        })
        .collect();
    moduli.sort_unstable();
    moduli.dedup();
    moduli
}

pub fn xids(frames: &[Frame], src: &str) -> Vec<Vec<String>> {
    const HEADER: usize = 4;
    frames
        .iter()
        .filter(|frame| frame.src == station(src))
        .filter(|frame| matches!(frame.control, ControlField::U { kind: UnnumberedKind::Xid, .. }))
        .map(|frame| parameters(&frame.info[HEADER..]))
        .collect()
}

fn parameters(mut fields: &[u8]) -> Vec<String> {
    let mut named = Vec::new();
    while let [identifier, length, rest @ ..] = fields {
        let (value, rest) = rest.split_at(usize::from(*length));
        named.push(parameter(*identifier, value));
        fields = rest;
    }
    named
}

fn parameter(identifier: u8, value: &[u8]) -> String {
    let number = value.iter().fold(0u32, |number, &octet| number << 8 | u32::from(octet));
    match identifier {
        0x02 => format!("classes {number:04x}"),
        0x03 => format!("functions {}", functions(value)),
        0x06 => format!("receives {} octets", number / 8),
        0x08 => format!("window {number}"),
        0x09 => format!("T1 {number} ms"),
        0x0a => format!("{number} retries"),
        other => format!("parameter {other:02x} of {} octets", value.len()),
    }
}

fn functions(value: &[u8]) -> String {
    const NAMES: [(usize, &str); 5] =
        [(1, "REJ"), (2, "SREJ"), (10, "modulo 8"), (11, "modulo 128"), (21, "SREJ multiframe")];
    let set = |bit: usize| value[bit / 8] & 1 << (bit % 8) != 0;
    let names: Vec<&str> =
        NAMES.iter().filter(|(bit, _)| set(*bit)).map(|(_, name)| *name).collect();
    names.join(", ")
}

pub fn rejects(frames: &[Frame], src: &str) -> Vec<String> {
    frames
        .iter()
        .filter(|frame| frame.src == station(src))
        .filter(|frame| {
            matches!(
                frame.control,
                ControlField::S { kind: SupervisoryKind::Rej | SupervisoryKind::Srej, .. }
            )
        })
        .map(|frame| format!("{}{}", frame.control, listed(&frame.info)))
        .collect()
}

fn listed(info: &[u8]) -> String {
    info.iter().map(|octet| format!(", r{}", octet >> 1)).collect()
}

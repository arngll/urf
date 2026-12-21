// SPDX-License-Identifier: ISC

use urf::types::ax25::Frame;
use urf_protocol::ax25::{ControlField, Pid};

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

pub fn netrom(frames: &[Frame], a: &str, b: &str) -> Vec<String> {
    frames
        .iter()
        .filter(|frame| between(frame, a, b))
        .filter(|frame| matches!(frame.control, ControlField::I { .. }))
        .filter(|frame| frame.pid == Some(Pid::NetRom))
        .map(|frame| netrom_packet(&frame.info))
        .collect()
}

fn netrom_packet(info: &[u8]) -> String {
    const OPCODE: usize = 19;
    let origin = callsign(&info[0..7]);
    let destination = callsign(&info[7..14]);
    let opcode = info[OPCODE];
    let data = String::from_utf8_lossy(&info[OPCODE + 1..]);
    let what = match opcode & 0x0f {
        1 => "connect request".to_owned(),
        2 if opcode & 0x80 != 0 => "connect acknowledge, choked".to_owned(),
        2 => "connect acknowledge".to_owned(),
        3 => "disconnect request".to_owned(),
        4 => "disconnect acknowledge".to_owned(),
        5 => format!("information {data:?}"),
        6 => "information acknowledge".to_owned(),
        other => format!("opcode {other}"),
    };
    format!("{origin}>{destination} {what}")
}

fn callsign(octets: &[u8]) -> String {
    let call: String = octets[..6].iter().map(|octet| char::from(octet >> 1)).collect();
    let call = call.trim_end();
    match (octets[6] >> 1) & 0x0f {
        0 => call.to_owned(),
        ssid => format!("{call}-{ssid}"),
    }
}

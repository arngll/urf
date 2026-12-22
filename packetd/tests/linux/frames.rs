// SPDX-License-Identifier: ISC

use urf::codec::rose::facility::Facilities;
use urf::codec::rose::packet::{Packet, PacketBody};
use urf::types::ax25::Frame;
use urf::types::station::Id;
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

pub fn rose(frames: &[Frame], a: &str, b: &str) -> Vec<String> {
    frames
        .iter()
        .filter(|frame| between(frame, a, b))
        .filter(|frame| matches!(frame.control, ControlField::I { .. }))
        .filter(|frame| frame.pid == Some(Pid::X25Plp))
        .map(|frame| format!("{}>{} {}", frame.src, frame.dst, rose_packet(&frame.info)))
        .collect()
}

pub fn rose_octets(frames: &[Frame], src: &str, dst: &str) -> Vec<Vec<u8>> {
    frames
        .iter()
        .filter(|frame| from_to(frame, src, dst))
        .filter(|frame| matches!(frame.control, ControlField::I { .. }))
        .filter(|frame| frame.pid == Some(Pid::X25Plp))
        .map(|frame| frame.info.to_vec())
        .collect()
}

pub fn rose_digipeaters(packet: &[u8]) -> &[u8] {
    const DIGIPEATERS: u8 = 0xef;
    let at = packet.iter().rposition(|&octet| octet == DIGIPEATERS).expect("the facility");
    let length = usize::from(packet[at + 1]);
    &packet[at..at + 2 + length]
}

fn named(call: Option<Id>) -> String {
    call.map_or_else(|| "no callsign".to_owned(), |call| call.to_string())
}

pub fn rose_packet(bytes: &[u8]) -> String {
    let Ok(Packet { lci, body }) = Packet::parse(bytes) else {
        return format!("unparsed {bytes:02x?}");
    };
    match body {
        PacketBody::CallRequest { dest, src, facilities } => match Facilities::parse(&facilities) {
            Ok((facilities, _)) => format!(
                "call request {lci}: {} at {} to {} at {}",
                named(facilities.calling.call),
                src.digits(),
                named(facilities.called.call),
                dest.digits()
            ),
            Err(_) => format!("call request {lci}: {} to {}", src.digits(), dest.digits()),
        },
        PacketBody::CallAccepted => format!("call accepted {lci}"),
        PacketBody::ClearRequest { cause, diagnostic, .. } => {
            format!("clear request {lci}: {cause}, diagnostic {diagnostic}")
        }
        PacketBody::ClearConfirmation => format!("clear confirmation {lci}"),
        PacketBody::ResetRequest { cause, diagnostic } => {
            format!("reset request {lci}: {cause}, diagnostic {diagnostic}")
        }
        PacketBody::ResetConfirmation => format!("reset confirmation {lci}"),
        PacketBody::RestartRequest { cause, diagnostic } => {
            format!("restart request: {cause}, diagnostic {diagnostic}")
        }
        PacketBody::RestartConfirmation => "restart confirmation".to_owned(),
        PacketBody::Data { ns, nr, q, more, data } => format!(
            "data {lci} s{} r{}{}{} {} octets",
            ns.value(),
            nr.value(),
            if more { " M" } else { "" },
            if q { " Q" } else { "" },
            data.len()
        ),
        PacketBody::Rr { nr } => format!("RR {lci} r{}", nr.value()),
        PacketBody::Rnr { nr } => format!("RNR {lci} r{}", nr.value()),
        PacketBody::Rej { nr } => format!("REJ {lci} r{}", nr.value()),
        PacketBody::Diagnostic { code, .. } => format!("diagnostic {code}"),
        PacketBody::Interrupt { data } => {
            format!("interrupt {lci} {} octets", data.as_bytes().len())
        }
        PacketBody::InterruptConfirmation => format!("interrupt confirmation {lci}"),
    }
}

pub fn information(frames: &[Frame], src: &str, dst: &str) -> Vec<String> {
    frames
        .iter()
        .filter(|frame| from_to(frame, src, dst))
        .filter(|frame| matches!(frame.control, ControlField::I { .. }))
        .map(|frame| {
            let pid = frame.pid.map_or(0, u8::from);
            format!("pid {pid:02x} {} octets", frame.info.len())
        })
        .collect()
}

pub fn every(frames: &[Frame], a: &str, b: &str) -> Vec<String> {
    frames.iter().filter(|frame| between(frame, a, b)).map(described).collect()
}

pub fn described(frame: &Frame) -> String {
    match frame.pid {
        Some(pid) => format!(
            "{}>{} {} pid {:02x} {} octets",
            frame.src,
            frame.dst,
            frame.control,
            u8::from(pid),
            frame.info.len()
        ),
        None => format!("{}>{} {}", frame.src, frame.dst, frame.control),
    }
}

pub fn reassembled(frames: &[Frame], src: &str, dst: &str) -> Vec<String> {
    const FIRST: u8 = 0x80;
    let mut packets = Vec::new();
    let mut packet: Vec<u8> = Vec::new();
    let segments = frames
        .iter()
        .filter(|frame| from_to(frame, src, dst))
        .filter(|frame| frame.pid == Some(Pid::SegmentationFragment));
    for segment in segments {
        let header = segment.info[0];
        packet.extend_from_slice(&segment.info[1..]);
        if header & FIRST != 0 {
            packet.drain(..1);
        }
        if header & !FIRST == 0 {
            packets.push(format!("{} octets: {}", packet.len(), rose_packet(&packet)));
            packet.clear();
        }
    }
    packets
}

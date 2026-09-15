// SPDX-License-Identifier: MIT
// Copyright (C) 2026 The ubpq-rs authors
// Portions derived from LinBPQ/BPQ32, Copyright 2000-2026 John Wiseman (G8BPQ)

//! AX.25 monitor frame decoder.
//!
//! Decodes raw AX.25 frames into human-readable text for display by
//! the AGW monitor, MQTT, and web UI.

use std::fmt::Write;

use crate::types::station;
use bytes::Bytes;
use jiff::Timestamp;

use crate::core::events::Direction;

/// A raw frame captured for monitoring (AGW raw/decoded monitor, MQTT bridge).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorFrame {
    /// Port number the frame was sent/received on.
    pub port: u16,
    /// Whether the frame was received or transmitted.
    pub direction: Direction,
    /// Raw AX.25 frame bytes.
    pub raw: Bytes,
    /// Capture timestamp.
    pub timestamp: Timestamp,
}

/// A decoded monitor frame ready for display.
#[derive(Debug, Clone)]
pub struct DecodedFrame {
    /// Source station.
    pub src: station::Id,
    /// Destination station.
    pub dst: station::Id,
    /// Digipeater path with `*` markers.
    pub digis: Vec<String>,
    /// Frame type description (e.g. `<I C P S0 R0>`, `<UI>`, `<SABM>`).
    pub frame_type: String,
    /// Decoded body text (info field, NETROM details, IP summary, etc.).
    pub body: String,
    /// Full decoded text line (one-line summary for monitor display).
    pub full_text: String,
    /// Port number.
    pub port: u16,
    /// Whether the frame was transmitted or received.
    pub direction: Direction,
}

// AX.25 control byte constants (after removing P/F bit).
const UI: u8 = 0x03;
const SABM: u8 = 0x2F;
const SABME: u8 = 0x6F;
const DISC: u8 = 0x43;
const DM: u8 = 0x0F;
const UA: u8 = 0x63;
const FRMR: u8 = 0x87;
const XID: u8 = 0xAB;
const TEST: u8 = 0xE3;

// Supervisory frame types (low 4 bits of control byte).
const RR: u8 = 0x01;
const RNR: u8 = 0x05;
const REJ: u8 = 0x09;
const SREJ: u8 = 0x0D;

// PID values — display vocabulary (the wire layer lives in the engine).
const PID_TEXT: u8 = 0xF0;
const PID_NETROM: u8 = 0xCF;
const PID_IP: u8 = 0xCC;
const PID_ARP: u8 = 0xCD;
// Non-standard PIDs used only by monitor display.
const PID_COMPRESSED_1: u8 = 0xF1;
const PID_COMPRESSED_2: u8 = 0xF2;
const PID_FRAGMENT: u8 = 0x08;

// NET/ROM wire vocabulary for text decoding.  The monitor is a
// byte-level decoder by design (it must render even corrupt frames),
// so this display vocabulary lives here rather than in a wire crate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::FromRepr)]
#[repr(u8)]
enum FrameType {
    ConnectRequest = 1,
    ConnectAck = 2,
    DisconnectRequest = 3,
    DisconnectAck = 4,
    Information = 5,
    InformationAck = 6,
    Reset = 7,
}

impl From<FrameType> for u8 {
    fn from(f: FrameType) -> Self {
        f as u8
    }
}

/// NET/ROM L4 info-frame flag bits, for display.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct InfoFlags {
    /// L4BUSY (0x80) — don't send more data.
    busy: bool,
    /// L4NAK (0x40) — negative acknowledgment.
    nak: bool,
    /// L4MORE (0x20) — more data follows (fragmentation).
    more: bool,
    /// L4COMP (0x10) — data is compressed.
    compressed: bool,
}

impl From<u8> for InfoFlags {
    fn from(b: u8) -> Self {
        Self {
            busy: b & 0x80 != 0,
            nak: b & 0x40 != 0,
            more: b & 0x20 != 0,
            compressed: b & 0x10 != 0,
        }
    }
}

const NODES_SIG: u8 = 0xFF;

/// Decode a raw AX.25 frame into a `DecodedFrame`.
///
/// Returns `None` if the frame is too short or corrupt.
pub fn decode_frame(
    raw: &[u8],
    port: u16,
    direction: Direction,
    timestamp: Timestamp,
) -> Option<DecodedFrame> {
    // Minimum AX.25 frame: 14 bytes address + 1 control = 15
    if raw.len() < 15 {
        return None;
    }

    // Parse destination (bytes 0..7) and source (bytes 7..14)
    let to = call_from_bytes(&raw[0..7])?;
    let from = call_from_bytes(&raw[7..14])?;

    // Parse C/R bits from address field
    let dst_cr = (raw[6] & 0x80) != 0;
    let src_cr = (raw[13] & 0x80) != 0;

    // Walk digipeaters
    let mut digis = Vec::new();
    let mut digi_end = 13; // last byte of source address
    let mut idx = 13;

    if (raw[idx] & 0x01) == 0 {
        // More addresses follow
        idx += 1;
        while idx + 6 < raw.len() {
            let digi_call = call_from_bytes(&raw[idx..idx + 7]);
            let has_been_repeated = (raw[idx + 6] & 0x80) != 0;
            let is_last = (raw[idx + 6] & 0x01) != 0;

            if let Some(id) = digi_call {
                // Add `*` to last repeated digi
                let mut s = id.to_string();
                if has_been_repeated {
                    if is_last {
                        s.push('*');
                    } else if idx + 13 < raw.len() && (raw[idx + 13] & 0x80) == 0 {
                        // Next digi not repeated
                        s.push('*');
                    }
                }
                digis.push(s);
            }

            digi_end = idx + 6;
            if is_last {
                break;
            }
            idx += 7;

            if digis.len() >= 8 {
                return None; // Too many digis — corrupt
            }
        }
    }

    // Control byte is right after the last address byte
    let ctl_offset = digi_end + 1;
    if ctl_offset >= raw.len() {
        return None;
    }

    let raw_ctl = raw[ctl_offset];
    let pf = (raw_ctl & 0x10) != 0;
    let ctl = raw_ctl & !0x10;

    // Determine C/R and P/F display strings
    let (cr_str, pf_str) = decode_cr_pf(dst_cr, src_cr, pf);

    let mut frame_type = String::new();
    let mut body = String::new();
    let mut has_info = false;

    if (ctl & 0x01) == 0 {
        // I frame
        let ns = (ctl >> 1) & 7;
        let nr = (ctl >> 5) & 7;
        write!(frame_type, "<I{cr_str}{pf_str} S{ns} R{nr}>").ok();
        has_info = true;
    } else if ctl == UI {
        // UI frame
        write!(frame_type, "<UI{cr_str}>").ok();
        has_info = true;
    } else if (ctl & 0x02) != 0 {
        // Unnumbered
        let name = match ctl {
            SABM => "C",
            SABME => "SABME",
            DISC => "D",
            DM => "DM",
            UA => "UA",
            FRMR => "FRMR",
            XID => "XID",
            TEST => "TEST",
            _ => "??",
        };
        write!(frame_type, "<{name}{cr_str}{pf_str}>").ok();

        // FRMR has 3 info bytes
        if ctl == FRMR {
            let pid_off = ctl_offset + 1;
            if pid_off + 2 < raw.len() {
                write!(
                    body,
                    " {:02X} {:02X} {:02X}",
                    raw[pid_off],
                    raw[pid_off + 1],
                    raw[pid_off + 2]
                )
                .ok();
            }
        }

        // XID decode
        if ctl == XID {
            decode_xid(&raw[ctl_offset + 1..], &mut body);
        }
    } else {
        // Supervisory
        let nr = (ctl >> 5) & 7;
        let name = match ctl & 0x0F {
            RR => "RR",
            RNR => "RNR",
            REJ => "REJ",
            SREJ => "SREJ",
            _ => "??",
        };
        write!(frame_type, "<{name}{cr_str}{pf_str} R{nr}>").ok();
    }

    // Decode info field
    if has_info {
        let pid_offset = ctl_offset + 1;
        if pid_offset < raw.len() {
            let pid = raw[pid_offset];
            let info = &raw[pid_offset + 1..];
            decode_info_field(pid, info, &mut body);
        }
    }

    // Build full text line
    let tr = if direction == Direction::Tx { 'T' } else { 'R' };
    let utc = timestamp.to_zoned(jiff::tz::TimeZone::UTC);
    let h = utc.hour();
    let m = utc.minute();
    let s = utc.second();

    let mut full_text = String::new();
    write!(full_text, "{h:02}:{m:02}:{s:02}{tr} ").ok();
    write!(full_text, "{from}>{to}").ok();
    for d in &digis {
        write!(full_text, ",{d}").ok();
    }
    write!(full_text, " Port={port} {frame_type}").ok();
    if !body.is_empty() {
        write!(full_text, "{body}").ok();
    }

    Some(DecodedFrame { src: from, dst: to, digis, frame_type, body, full_text, port, direction })
}

/// Extract a station ID from 7 bytes of AX.25 address field.
///
/// Local wire decode: the monitor renders even frames the engine
/// would reject, so it does not depend on a wire-format crate.
fn call_from_bytes(data: &[u8]) -> Option<station::Id> {
    if data.len() < 7 {
        return None;
    }
    let mut call = String::with_capacity(9);
    for &b in &data[..6] {
        let c = (b >> 1) as char;
        if c == ' ' {
            break;
        }
        call.push(c);
    }
    let ssid = (data[6] >> 1) & 0x0F;
    if ssid > 0 {
        call.push('-');
        call.push_str(&ssid.to_string());
    }
    station::Id::parse(&call).ok()
}

/// Write an optional station ID to a string, using `?` as a placeholder.
fn write_optional_id(out: &mut String, id: &Option<station::Id>) {
    match id {
        Some(id) => write!(out, "{id}").ok(),
        None => write!(out, "?").ok(),
    };
}

/// Determine Command/Response and Poll/Final display strings.
fn decode_cr_pf(dst_cr: bool, src_cr: bool, pf: bool) -> (String, String) {
    if dst_cr && !src_cr {
        // Command
        let pf_str = if pf { " P".to_string() } else { String::new() };
        (" C".to_string(), pf_str)
    } else if !dst_cr && src_cr {
        // Response
        let pf_str = if pf { " F".to_string() } else { String::new() };
        (" R".to_string(), pf_str)
    } else {
        // V1 or both set
        (String::new(), String::new())
    }
}

/// Decode XID parameters from raw bytes.
fn decode_xid(data: &[u8], out: &mut String) {
    if data.len() < 4 {
        return;
    }
    if data[0] != 0x82 || data[1] != 0x80 {
        return;
    }
    let xid_len = ((data[2] as usize) << 8) | data[3] as usize;
    let mut pos = 4;
    let end = (4 + xid_len).min(data.len());

    while pos + 1 < end {
        let typ = data[pos];
        let len = data[pos + 1] as usize;
        pos += 2;
        if pos + len > end {
            break;
        }

        let mut value: u32 = 0;
        for i in 0..len {
            value = (value << 8) | data[pos + i] as u32;
        }
        pos += len;

        match typ {
            2 | 3 => {
                write!(out, " {typ}={value:x}").ok();
            }
            6 => {
                write!(out, " RX Paclen={}", value / 8).ok();
            }
            8 => {
                write!(out, " RX Window={value}").ok();
            }
            16 => {
                write!(out, " Can Compress").ok();
            }
            17 => {
                write!(out, " Compress ok").ok();
            }
            _ => {}
        }
    }
}

/// Decode the info field based on PID.
fn decode_info_field(pid: u8, info: &[u8], out: &mut String) {
    match pid {
        PID_TEXT => {
            out.push_str(":\r");
            for &b in info {
                let c = b & 0x7F;
                if c == 13 || c == 10 || c > 31 {
                    out.push(c as char);
                }
            }
        }
        PID_NETROM => {
            decode_netrom(info, out);
        }
        PID_IP => {
            out.push_str(" <IP>\r");
            decode_ip(info, out);
        }
        PID_ARP => {
            decode_arp(info, out);
        }
        PID_COMPRESSED_1 | PID_COMPRESSED_2 => {
            write!(out, " <{} bytes compressed L2 data>", info.len()).ok();
        }
        PID_FRAGMENT => {
            if !info.is_empty() {
                let frag_ctl = info[0];
                write!(out, " <Fragmented IP {frag_ctl:02x}>").ok();
                if (frag_ctl & 0x80) != 0 && info.len() > 2 {
                    out.push('\r');
                    decode_ip(&info[2..], out);
                }
            }
        }
        _ => {
            write!(out, " <PID {pid:02X}>").ok();
        }
    }
}

/// Decode NETROM L3/L4 data.
pub fn decode_netrom(data: &[u8], out: &mut String) {
    if data.is_empty() {
        return;
    }

    // Check for NODES broadcast (0xFF signature)
    if data[0] == NODES_SIG {
        decode_nodes_broadcast(data, out);
        return;
    }

    // Check for NODES POLL (0xFE)
    if data[0] == 0xFE && data.len() >= 7 {
        let alias = String::from_utf8_lossy(&data[1..7]).trim().to_string();
        write!(out, " NODES POLL from {alias}").ok();
        return;
    }

    // Normal NETROM L4 frame: dst(7) + src(7) + TTL(1) + index(1) + id(1) + txno(1) + rxno(1) + opcode(1) = 20 bytes min
    if data.len() < 20 {
        out.push_str(" NET/ROM <short>");
        return;
    }

    let dst = call_from_bytes(&data[0..7]);
    let node = call_from_bytes(&data[7..14]);
    let ttl = data[14];
    let index = data[15];
    let id = data[16];
    let txno = data[17];
    let rxno = data[18];
    let flags = data[19];
    let opcode = flags & 0x0F;

    out.push_str(" NET/ROM\r  ");
    write_optional_id(out, &dst);
    write!(out, " to ").ok();
    write_optional_id(out, &node);
    write!(out, " ttl {ttl} cct={index:02X}{id:02X} ").ok();

    let rest = &data[20..];

    let info_flags = InfoFlags::from(flags);

    match FrameType::from_repr(opcode) {
        Some(FrameType::ConnectRequest) => {
            if rest.len() >= 15 {
                let window = rest[0];
                let user = call_from_bytes(&rest[1..8]);
                let user_node = call_from_bytes(&rest[8..15]);
                write!(out, "<CON REQ> w={window} ").ok();
                write_optional_id(out, &user);
                write!(out, " at ").ok();
                write_optional_id(out, &user_node);
                if rest.len() > 15 {
                    let timeout = rest[15] as i16;
                    write!(out, " t/o {timeout}").ok();
                }
            }
        }
        Some(FrameType::ConnectAck) => {
            if info_flags.busy {
                out.push_str(" <CON NAK> - BUSY");
            } else {
                write!(
                    out,
                    " <CON ACK> w={} my cct={:02X}{:02X}",
                    rest.first().copied().unwrap_or(0),
                    txno,
                    rxno
                )
                .ok();
            }
        }
        Some(FrameType::DisconnectRequest) => {
            out.push_str(" <DISC REQ>");
        }
        Some(FrameType::DisconnectAck) => {
            out.push_str(" <DISC ACK>");
        }
        Some(FrameType::Reset) => {
            out.push_str(" <RESET>");
        }
        Some(FrameType::Information) => {
            write!(out, " <INFO S{txno} R{rxno}>").ok();
            if info_flags.busy {
                out.push('B');
            }
            if info_flags.nak {
                out.push('N');
            }
            if info_flags.more {
                out.push('M');
            }
            if info_flags.compressed {
                out.push('C');
            }

            out.push_str(":\r");
            for &b in rest {
                let c = b & 0x7F;
                if c == 13 || c == 10 || c > 31 {
                    out.push(c as char);
                }
            }
        }
        Some(FrameType::InformationAck) => {
            write!(out, " <INFO ACK R{rxno}> ").ok();
            if info_flags.busy {
                out.push('B');
            }
            if info_flags.nak {
                out.push('N');
            }
            if info_flags.more {
                out.push('M');
            }
        }
        None if opcode == 0 => {
            // Opcode 0 used for IP-over-NR and NRR
            if index == 0x0C && id == 0x0C {
                out.push('\r');
                out.push(' ');
                decode_ip(rest, out);
            } else if index == 0 && id == 1 {
                // NRR (Record Route)
                out.push_str(" <Record Route>\r");
                let mut pos = 0;
                while pos + 7 < rest.len() {
                    if let Some(id) = call_from_bytes(&rest[pos..pos + 7]) {
                        write!(out, "{id}").ok();
                        if rest.get(pos + 7).is_some_and(|b| b & 0x80 != 0) {
                            out.push('*');
                        }
                        out.push(' ');
                    }
                    pos += 8;
                }
            } else {
                out.push_str(" <???>");
            }
        }
        None => {
            out.push_str(" <???>");
        }
    }
}

/// Decode a NODES broadcast.
fn decode_nodes_broadcast(data: &[u8], out: &mut String) {
    if data.len() < 7 {
        out.push_str(" NODES broadcast <short>");
        return;
    }

    let alias = String::from_utf8_lossy(&data[1..7]).trim().to_string();
    write!(out, " NODES broadcast from {alias}").ok();

    let mut pos = 7;
    while pos + 20 < data.len() {
        let dst = call_from_bytes(&data[pos..pos + 7]);
        pos += 7;
        let entry_alias = String::from_utf8_lossy(&data[pos..pos + 6]).trim().to_string();
        pos += 6;
        let via_node = call_from_bytes(&data[pos..pos + 7]);
        pos += 7;
        let quality = data[pos];
        pos += 1;
        write!(out, "\r  {entry_alias}:").ok();
        write_optional_id(out, &dst);
        write!(out, " via ").ok();
        write_optional_id(out, &via_node);
        write!(out, " qlty={quality}").ok();
    }
}

/// Decode an IP datagram header (src/dst, protocol, TCP ports).
pub fn decode_ip(data: &[u8], out: &mut String) {
    if data.len() < 20 {
        out.push_str("IP <short>");
        return;
    }

    let src = &data[12..16];
    let dst = &data[16..20];
    let length = u16::from_be_bytes([data[2], data[3]]);
    let protocol = data[9];
    let frag_word = u16::from_be_bytes([data[6], data[7]]);

    write!(
        out,
        "{}.{}.{}.{}>{}.{}.{}.{} LEN:{} ",
        src[0], src[1], src[2], src[3], dst[0], dst[1], dst[2], dst[3], length,
    )
    .ok();

    if frag_word != 0 {
        if (frag_word & (1 << 14)) != 0 {
            out.push_str("DF ");
        }
        if (frag_word & (1 << 13)) != 0 {
            out.push_str("MF ");
        }
        let offset = (frag_word & 0x1FFF) * 8;
        if offset != 0 {
            write!(out, "Offset {offset} ").ok();
            return;
        }
    }

    let ihl = ((data[0] & 0x0F) as usize) * 4;

    match protocol {
        6 => {
            // TCP
            if data.len() >= ihl + 4 {
                let src_port = u16::from_be_bytes([data[ihl], data[ihl + 1]]);
                let dst_port = u16::from_be_bytes([data[ihl + 2], data[ihl + 3]]);
                write!(out, "TCP Src {src_port} Dest {dst_port}").ok();
            } else {
                out.push_str("TCP");
            }
        }
        1 => {
            // ICMP
            if data.len() > ihl {
                let icmp_type = data[ihl];
                match icmp_type {
                    8 => out.push_str("ICMP Echo Request"),
                    0 => out.push_str("ICMP Echo Reply"),
                    _ => {
                        write!(out, "ICMP Code {icmp_type}").ok();
                    }
                }
            } else {
                out.push_str("ICMP");
            }
        }
        17 => {
            if data.len() >= ihl + 4 {
                let src_port = u16::from_be_bytes([data[ihl], data[ihl + 1]]);
                let dst_port = u16::from_be_bytes([data[ihl + 2], data[ihl + 3]]);
                write!(out, "UDP Src {src_port} Dest {dst_port}").ok();
            } else {
                out.push_str("UDP");
            }
        }
        _ => {
            write!(out, "Proto {protocol}").ok();
        }
    }
}

/// Decode an ARP datagram.
pub fn decode_arp(data: &[u8], out: &mut String) {
    // AX.25 ARP: hardware type(2) + proto type(2) + hw_len(1) + proto_len(1) + opcode(2)
    // + sender_hw(7) + sender_ip(4) + target_hw(7) + target_ip(4) = 28 bytes minimum
    if data.len() < 28 {
        out.push_str(" ARP <short>");
        return;
    }

    let opcode = u16::from_be_bytes([data[6], data[7]]);
    let hw_len = data[4] as usize;
    let proto_len = data[5] as usize;

    // Sender hardware starts at offset 8
    let sender_hw_end = 8 + hw_len;
    let sender_ip_start = sender_hw_end;
    let sender_ip_end = sender_ip_start + proto_len;
    let target_hw_start = sender_ip_end;
    let target_hw_end = target_hw_start + hw_len;
    let target_ip_start = target_hw_end;
    let target_ip_end = target_ip_start + proto_len;

    if target_ip_end > data.len() {
        out.push_str(" ARP <short>");
        return;
    }

    let sender_ip = &data[sender_ip_start..sender_ip_end];
    let target_ip = &data[target_ip_start..target_ip_end];

    if proto_len == 4 {
        if opcode == 1 {
            write!(
                out,
                " ARP Request who has {}.{}.{}.{}? Tell {}.{}.{}.{}",
                target_ip[0],
                target_ip[1],
                target_ip[2],
                target_ip[3],
                sender_ip[0],
                sender_ip[1],
                sender_ip[2],
                sender_ip[3],
            )
            .ok();
        } else {
            // Reply — try to decode sender hardware as callsign
            let sender_call: String = if hw_len == 7 {
                call_from_bytes(&data[8..15]).map(|id| id.to_string()).unwrap_or_else(|| "?".into())
            } else {
                "?".into()
            };
            write!(
                out,
                " ARP Reply {}.{}.{}.{} is at {} Tell {}.{}.{}.{}",
                sender_ip[0],
                sender_ip[1],
                sender_ip[2],
                sender_ip[3],
                sender_call,
                target_ip[0],
                target_ip[1],
                target_ip[2],
                target_ip[3],
            )
            .ok();
        }
    } else {
        write!(out, " ARP op={opcode}").ok();
    }
}

// ── Monitor log subscriber ──────────────────────────────────────────

/// Shared ring buffer of decoded monitor frames for the web UI.
///
/// Created by [`spawn_monitor_log`] and shared with HTTP routes for
/// read-only access.  The subscriber task writes; readers clone the
/// Arc and lock for snapshots.
pub type MonitorLog = std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<DecodedFrame>>>;

/// Default ring buffer capacity for the monitor log.
pub const MONITOR_LOG_CAPACITY: usize = 200;

/// Default capacity for the monitor broadcast channel.
pub const MONITOR_BROADCAST_CAPACITY: usize = 256;

/// Spawn a monitor log subscriber task.
///
/// Subscribes to the monitor broadcast channel, decodes each raw frame,
/// and appends to the given shared ring buffer (capped at `capacity`).
/// The `MonitorLog` is typically created by `Station::new` and passed here.
pub fn spawn_monitor_log(
    log: &MonitorLog,
    monitor_tx: &tokio::sync::broadcast::Sender<MonitorFrame>,
    capacity: usize,
    cancel: tokio_util::sync::CancellationToken,
) {
    let log_clone = log.clone();
    let mut rx = monitor_tx.subscribe();

    tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                () = cancel.cancelled() => break,
                result = rx.recv() => {
                    match result {
                        Ok(frame) => {
                            if let Some(decoded) = decode_frame(
                                &frame.raw, frame.port, frame.direction, frame.timestamp,
                            ) {
                                let mut buf = log_clone.lock().unwrap();
                                buf.push_back(decoded);
                                if buf.len() > capacity {
                                    buf.pop_front();
                                }
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                            log::warn!("monitor log subscriber lagged, dropped {n} frames");
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            }
        }
    });
}

// ── Heard stations ───────────────────────────────────────────────

pub fn spawn_mheard_updater(
    monitor_tx: &tokio::sync::broadcast::Sender<MonitorFrame>,
    mheard: crate::store::mheard::Handle,
    cancel: tokio_util::sync::CancellationToken,
) {
    let mut rx = monitor_tx.subscribe();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                () = cancel.cancelled() => break,
                result = rx.recv() => match result {
                    Ok(frame) => {
                        if let Some(heard) = heard(&frame)
                            && let Err(e) = mheard.update(&heard) {
                                log::warn!("heard-stations store: {e}");
                            }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                        log::warn!("heard-stations subscriber lagged, dropped {n} frames");
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                },
            }
        }
    });
}

fn heard(frame: &MonitorFrame) -> Option<crate::types::mheard::Heard> {
    if frame.direction != Direction::Rx {
        return None;
    }
    let decoded = decode_frame(&frame.raw, frame.port, frame.direction, frame.timestamp)?;
    let digis = decoded
        .digis
        .iter()
        .filter_map(|digi| station::Id::parse(digi.trim_end_matches('*')).ok())
        .collect();
    Some(crate::types::mheard::Heard {
        id: decoded.src,
        port: frame.port,
        mode: crate::types::mheard::Mode::Packet,
        timestamp: frame.timestamp,
        digis,
        frequency: String::new(),
        locator: String::new(),
    })
}

// ── Monitor-to-file subscriber ──────────────────────────────────────

/// Spawn a monitor-to-file subscriber task.
///
/// Subscribes to the monitor broadcast channel, decodes each raw frame
/// using [`decode_frame`], and appends the decoded text to a daily-rotating
/// log file in `log_dir`.  Filenames follow the pattern
/// `PacketLog_YYYY-MM-DD.log`.  The directory is created if it does not
/// exist.
///
/// Returns a child `CancellationToken` — cancelling either the returned
/// token or the parent `cancel` stops the task.
pub fn spawn_monitor_to_file(
    monitor_tx: &tokio::sync::broadcast::Sender<MonitorFrame>,
    log_dir: std::path::PathBuf,
    cancel: tokio_util::sync::CancellationToken,
) -> tokio_util::sync::CancellationToken {
    let child = cancel.child_token();
    let task_token = child.clone();
    let mut rx = monitor_tx.subscribe();

    tokio::spawn(async move {
        use tokio::io::AsyncWriteExt;

        // Track the currently open date so we rotate on day boundaries.
        let mut current_date: Option<jiff::civil::Date> = None;
        let mut file: Option<tokio::fs::File> = None;

        loop {
            tokio::select! {
                biased;
                () = task_token.cancelled() => break,
                result = rx.recv() => {
                    match result {
                        Ok(frame) => {
                            let decoded = match decode_frame(
                                &frame.raw, frame.port, frame.direction, frame.timestamp,
                            ) {
                                Some(d) => d,
                                None => continue,
                            };

                            let today = frame.timestamp.to_zoned(jiff::tz::TimeZone::UTC).date();

                            // Open or rotate the log file when the date changes.
                            if current_date != Some(today) {
                                // Ensure the directory exists.
                                if let Err(e) = tokio::fs::create_dir_all(&log_dir).await {
                                    log::error!("monitor-to-file: cannot create log dir: {e}");
                                    break;
                                }

                                let filename = format!(
                                    "PacketLog_{:04}-{:02}-{:02}.log",
                                    today.year(),
                                    today.month(),
                                    today.day(),
                                );
                                let path = log_dir.join(filename);

                                match tokio::fs::OpenOptions::new()
                                    .create(true)
                                    .append(true)
                                    .open(&path)
                                    .await
                                {
                                    Ok(f) => {
                                        file = Some(f);
                                        current_date = Some(today);
                                    }
                                    Err(e) => {
                                        log::error!(
                                            "monitor-to-file: cannot open {}: {e}",
                                            path.display()
                                        );
                                        break;
                                    }
                                }
                            }

                            if let Some(f) = file.as_mut() {
                                let mut line = decoded.full_text;
                                if !line.ends_with('\n') {
                                    line.push('\n');
                                }
                                if let Err(e) = f.write_all(line.as_bytes()).await {
                                    log::error!("monitor-to-file: write error: {e}");
                                    break;
                                }
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                            log::warn!("monitor-to-file subscriber lagged, dropped {n} frames");
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            }
        }
    });

    child
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(s: &str) -> station::Id {
        station::Id::parse(s).unwrap()
    }

    /// Helper to build an AX.25 address byte from ASCII.
    ///
    /// Note: C/R and H-bit share the same physical bit in AX.25.
    /// Use `cr` for src/dst addresses, `repeated` for digipeater addresses.
    fn encode_call(callsign: &str, ssid: u8, last: bool, cr: bool, repeated: bool) -> [u8; 7] {
        let call_str =
            if ssid > 0 { format!("{}-{}", callsign, ssid) } else { callsign.to_string() };
        let _ = call_str;
        // Hand-encode the 7-byte AX.25 address: 6 shifted callsign
        // chars, then SSID byte with reserved bits, E bit, and
        // C/R-or-H on bit 7 (they should not both be true).
        let mut b = [b' ' << 1; 7];
        for (i, c) in callsign.bytes().take(6).enumerate() {
            b[i] = c << 1;
        }
        let bit7: u8 = if cr || repeated { 0x80 } else { 0 };
        b[6] = 0x60 | (ssid << 1) | u8::from(last) | bit7;
        b
    }

    /// Build a minimal I-frame.
    fn build_i_frame(from: &str, to: &str, ns: u8, nr: u8, pid: u8, info: &[u8]) -> Vec<u8> {
        let mut frame = Vec::new();
        // Dest (Command bit set for command)
        frame.extend_from_slice(&encode_call(to, 0, false, true, false));
        // Source (no CR bit for command)
        frame.extend_from_slice(&encode_call(from, 0, true, false, false));
        // Control: I frame
        let ctl = ((nr & 7) << 5) | ((ns & 7) << 1);
        frame.push(ctl);
        // PID
        frame.push(pid);
        // Info
        frame.extend_from_slice(info);
        frame
    }

    /// Build a UI frame.
    fn build_ui_frame(from: &str, to: &str, pid: u8, info: &[u8]) -> Vec<u8> {
        let mut frame = Vec::new();
        frame.extend_from_slice(&encode_call(to, 0, false, true, false));
        frame.extend_from_slice(&encode_call(from, 0, true, false, false));
        frame.push(UI);
        frame.push(pid);
        frame.extend_from_slice(info);
        frame
    }

    /// Build an unnumbered frame (SABM, DISC, UA, DM).
    fn build_unnumbered(from: &str, to: &str, ctl: u8) -> Vec<u8> {
        let mut frame = Vec::new();
        frame.extend_from_slice(&encode_call(to, 0, false, true, false));
        frame.extend_from_slice(&encode_call(from, 0, true, false, false));
        frame.push(ctl);
        frame
    }

    /// Build a supervisory frame.
    fn build_supervisory(from: &str, to: &str, sup_type: u8, nr: u8) -> Vec<u8> {
        let mut frame = Vec::new();
        // Response: dst CR=0, source CR=1
        frame.extend_from_slice(&encode_call(to, 0, false, false, false));
        frame.extend_from_slice(&encode_call(from, 0, true, true, false));
        let ctl = ((nr & 7) << 5) | sup_type | 0x01;
        frame.push(ctl);
        frame
    }

    #[test]
    fn decode_i_frame_text() {
        let frame = build_i_frame("N7LEM", "W1AW", 3, 5, PID_TEXT, b"Hello World");
        let decoded =
            decode_frame(&frame, 1, Direction::Rx, Timestamp::from_second(3661).unwrap()).unwrap();

        assert_eq!(decoded.src, id("N7LEM"));
        assert_eq!(decoded.dst, id("W1AW"));
        assert!(decoded.frame_type.contains("<I"));
        assert!(decoded.frame_type.contains("S3"));
        assert!(decoded.frame_type.contains("R5"));
        assert!(decoded.body.contains("Hello World"));
        assert!(decoded.full_text.contains("01:01:01R"));
        assert!(decoded.full_text.contains("Port=1"));
    }

    #[test]
    fn decode_ui_frame() {
        let frame = build_ui_frame("N7LEM", "CQ", PID_TEXT, b"Test beacon");
        let decoded = decode_frame(&frame, 2, Direction::Tx, Timestamp::UNIX_EPOCH).unwrap();

        assert_eq!(decoded.src, id("N7LEM"));
        assert_eq!(decoded.dst, id("CQ"));
        assert!(decoded.frame_type.contains("<UI"));
        assert!(decoded.body.contains("Test beacon"));
        assert_eq!(decoded.direction, Direction::Tx);
    }

    #[test]
    fn decode_sabm() {
        let frame = build_unnumbered("N7LEM", "W1AW", SABM | 0x10); // with P bit
        let decoded = decode_frame(&frame, 1, Direction::Rx, Timestamp::UNIX_EPOCH).unwrap();

        assert!(decoded.frame_type.contains("<C"));
        assert!(decoded.frame_type.contains("P"));
    }

    #[test]
    fn decode_disc() {
        let frame = build_unnumbered("N7LEM", "W1AW", DISC);
        let decoded = decode_frame(&frame, 1, Direction::Rx, Timestamp::UNIX_EPOCH).unwrap();
        assert!(decoded.frame_type.contains("<D"));
    }

    #[test]
    fn decode_ua() {
        let frame = build_unnumbered("N7LEM", "W1AW", UA);
        let decoded = decode_frame(&frame, 1, Direction::Rx, Timestamp::UNIX_EPOCH).unwrap();
        assert!(decoded.frame_type.contains("UA"));
    }

    #[test]
    fn decode_dm() {
        let frame = build_unnumbered("N7LEM", "W1AW", DM);
        let decoded = decode_frame(&frame, 1, Direction::Rx, Timestamp::UNIX_EPOCH).unwrap();
        assert!(decoded.frame_type.contains("DM"));
    }

    #[test]
    fn decode_rr() {
        let frame = build_supervisory("N7LEM", "W1AW", RR, 3);
        let decoded = decode_frame(&frame, 1, Direction::Rx, Timestamp::UNIX_EPOCH).unwrap();
        assert!(decoded.frame_type.contains("<RR"));
        assert!(decoded.frame_type.contains("R3>"));
    }

    #[test]
    fn decode_rnr() {
        let frame = build_supervisory("N7LEM", "W1AW", RNR, 7);
        let decoded = decode_frame(&frame, 1, Direction::Rx, Timestamp::UNIX_EPOCH).unwrap();
        assert!(decoded.frame_type.contains("<RNR"));
        assert!(decoded.frame_type.contains("R7>"));
    }

    #[test]
    fn decode_rej() {
        let frame = build_supervisory("N7LEM", "W1AW", REJ, 2);
        let decoded = decode_frame(&frame, 1, Direction::Rx, Timestamp::UNIX_EPOCH).unwrap();
        assert!(decoded.frame_type.contains("<REJ"));
        assert!(decoded.frame_type.contains("R2>"));
    }

    #[test]
    fn decode_with_digis() {
        let mut frame = Vec::new();
        frame.extend_from_slice(&encode_call("W1AW", 0, false, true, false));
        frame.extend_from_slice(&encode_call("N7LEM", 0, false, false, false));
        // Digi 1 — repeated
        frame.extend_from_slice(&encode_call("RELAY", 0, false, false, true));
        // Digi 2 — not repeated, last
        frame.extend_from_slice(&encode_call("WIDE", 1, true, false, false));
        frame.push(UI);
        frame.push(PID_TEXT);
        frame.extend_from_slice(b"Test");

        let decoded = decode_frame(&frame, 1, Direction::Rx, Timestamp::UNIX_EPOCH).unwrap();
        assert_eq!(decoded.digis.len(), 2);
        assert!(decoded.digis[0].contains("RELAY"));
        assert!(decoded.digis[0].contains('*'));
        assert!(decoded.digis[1].contains("WIDE"));
    }

    #[test]
    fn decode_too_short_returns_none() {
        assert!(decode_frame(&[0; 5], 1, Direction::Rx, Timestamp::UNIX_EPOCH).is_none());
    }

    #[test]
    fn decode_ssid() {
        let mut frame = Vec::new();
        frame.extend_from_slice(&encode_call("W1AW", 10, false, true, false));
        frame.extend_from_slice(&encode_call("N7LEM", 15, true, false, false));
        frame.push(UI);
        frame.push(PID_TEXT);
        frame.extend_from_slice(b"Hi");

        let decoded = decode_frame(&frame, 1, Direction::Rx, Timestamp::UNIX_EPOCH).unwrap();
        assert_eq!(decoded.dst, id("W1AW-10"));
        assert_eq!(decoded.src, id("N7LEM-15"));
    }

    #[test]
    fn decode_ip_frame() {
        // Build a minimal IP header
        let mut ip = vec![0u8; 20];
        ip[0] = 0x45; // version=4, ihl=5
        ip[2] = 0;
        ip[3] = 40; // length = 40
        ip[9] = 6; // TCP
        ip[12] = 192;
        ip[13] = 168;
        ip[14] = 1;
        ip[15] = 1; // src
        ip[16] = 10;
        ip[17] = 0;
        ip[18] = 0;
        ip[19] = 1; // dst
        // TCP src port = 80, dst port = 12345
        ip.extend_from_slice(&[0, 80, 0x30, 0x39]);

        let frame = build_ui_frame("N7LEM", "CQ", PID_IP, &ip);
        let decoded = decode_frame(&frame, 1, Direction::Rx, Timestamp::UNIX_EPOCH).unwrap();
        assert!(decoded.body.contains("192.168.1.1"));
        assert!(decoded.body.contains("10.0.0.1"));
        assert!(decoded.body.contains("TCP"));
        assert!(decoded.body.contains("80"));
    }

    #[test]
    fn decode_arp_request() {
        // AX.25 ARP: hw_type=3(AX25), proto=0x0800, hw_len=7, proto_len=4
        let mut arp = vec![0, 3, 0x08, 0x00, 7, 4, 0, 1]; // opcode=1 (request)
        // Sender hardware (7 bytes) — encoded callsign
        arp.extend_from_slice(&encode_call("N7LEM", 0, false, false, false));
        // Sender IP
        arp.extend_from_slice(&[192, 168, 1, 100]);
        // Target hardware (7 bytes)
        arp.extend_from_slice(&[0; 7]);
        // Target IP
        arp.extend_from_slice(&[192, 168, 1, 1]);

        let frame = build_ui_frame("N7LEM", "QST", PID_ARP, &arp);
        let decoded = decode_frame(&frame, 1, Direction::Rx, Timestamp::UNIX_EPOCH).unwrap();
        assert!(decoded.body.contains("ARP Request"));
        assert!(decoded.body.contains("192.168.1.1"));
        assert!(decoded.body.contains("192.168.1.100"));
    }

    #[test]
    fn decode_arp_reply() {
        let mut arp = vec![0, 3, 0x08, 0x00, 7, 4, 0, 2]; // opcode=2 (reply)
        arp.extend_from_slice(&encode_call("N7LEM", 0, false, false, false));
        arp.extend_from_slice(&[192, 168, 1, 100]);
        arp.extend_from_slice(&encode_call("W1AW", 0, false, false, false));
        arp.extend_from_slice(&[192, 168, 1, 1]);

        let frame = build_ui_frame("N7LEM", "QST", PID_ARP, &arp);
        let decoded = decode_frame(&frame, 1, Direction::Rx, Timestamp::UNIX_EPOCH).unwrap();
        assert!(decoded.body.contains("ARP Reply"));
        assert!(decoded.body.contains("N7LEM"));
    }

    #[test]
    fn decode_netrom_con_req() {
        let mut nr_data = Vec::new();
        // Dest call (7 bytes)
        nr_data.extend_from_slice(&encode_call("W1AW", 0, false, false, false));
        // Source node (7 bytes)
        nr_data.extend_from_slice(&encode_call("N7LEM", 0, false, false, false));
        // TTL, Index, ID, TXNO, RXNO, Opcode(L4_CREQ=1)
        nr_data.extend_from_slice(&[
            7,
            0x01,
            0x02,
            0x03,
            0x04,
            u8::from(FrameType::ConnectRequest),
        ]);
        // Window
        nr_data.push(4);
        // User call
        nr_data.extend_from_slice(&encode_call("KF7HVM", 0, false, false, false));
        // User node
        nr_data.extend_from_slice(&encode_call("N7LEM", 0, false, false, false));

        let frame = build_ui_frame("N7LEM", "W1AW", PID_NETROM, &nr_data);
        let decoded = decode_frame(&frame, 1, Direction::Rx, Timestamp::UNIX_EPOCH).unwrap();
        assert!(decoded.body.contains("NET/ROM"));
        assert!(decoded.body.contains("CON REQ"));
        assert!(decoded.body.contains("w=4"));
    }

    #[test]
    fn decode_netrom_disc_req() {
        let mut nr_data = Vec::new();
        nr_data.extend_from_slice(&encode_call("W1AW", 0, false, false, false));
        nr_data.extend_from_slice(&encode_call("N7LEM", 0, false, false, false));
        nr_data.extend_from_slice(&[
            7,
            0x01,
            0x02,
            0x03,
            0x04,
            u8::from(FrameType::DisconnectRequest),
        ]);

        let frame = build_ui_frame("N7LEM", "W1AW", PID_NETROM, &nr_data);
        let decoded = decode_frame(&frame, 1, Direction::Rx, Timestamp::UNIX_EPOCH).unwrap();
        assert!(decoded.body.contains("DISC REQ"));
    }

    #[test]
    fn decode_netrom_info() {
        let mut nr_data = Vec::new();
        nr_data.extend_from_slice(&encode_call("W1AW", 0, false, false, false));
        nr_data.extend_from_slice(&encode_call("N7LEM", 0, false, false, false));
        nr_data.extend_from_slice(&[7, 0x01, 0x02, 5, 3, u8::from(FrameType::Information)]); // txno=5, rxno=3
        nr_data.extend_from_slice(b"Hello NR");

        let frame = build_ui_frame("N7LEM", "W1AW", PID_NETROM, &nr_data);
        let decoded = decode_frame(&frame, 1, Direction::Rx, Timestamp::UNIX_EPOCH).unwrap();
        assert!(decoded.body.contains("INFO S5 R3"));
        assert!(decoded.body.contains("Hello NR"));
    }

    #[test]
    fn decode_netrom_info_ack() {
        let mut nr_data = Vec::new();
        nr_data.extend_from_slice(&encode_call("W1AW", 0, false, false, false));
        nr_data.extend_from_slice(&encode_call("N7LEM", 0, false, false, false));
        nr_data.extend_from_slice(&[7, 0x01, 0x02, 0, 5, u8::from(FrameType::InformationAck)]);

        let frame = build_ui_frame("N7LEM", "W1AW", PID_NETROM, &nr_data);
        let decoded = decode_frame(&frame, 1, Direction::Rx, Timestamp::UNIX_EPOCH).unwrap();
        assert!(decoded.body.contains("INFO ACK R5"));
    }

    #[test]
    fn decode_nodes_broadcast() {
        let mut nr_data = vec![NODES_SIG];
        // Sending node alias (6 bytes)
        nr_data.extend_from_slice(b"TEST  ");
        // Entry: dst(7) + alias(6) + via(7) + quality(1) = 21 bytes
        nr_data.extend_from_slice(&encode_call("W1AW", 0, false, false, false));
        nr_data.extend_from_slice(b"BOSTON");
        nr_data.extend_from_slice(&encode_call("N7LEM", 0, false, false, false));
        nr_data.push(200);

        let frame = build_ui_frame("N7LEM", "NODES", PID_NETROM, &nr_data);
        let decoded = decode_frame(&frame, 1, Direction::Rx, Timestamp::UNIX_EPOCH).unwrap();
        assert!(decoded.body.contains("NODES broadcast from TEST"));
        assert!(decoded.body.contains("BOSTON"));
        assert!(decoded.body.contains("qlty=200"));
    }

    #[test]
    fn decode_compressed_l2() {
        let frame = build_i_frame("N7LEM", "W1AW", 0, 0, PID_COMPRESSED_1, &[0; 50]);
        let decoded = decode_frame(&frame, 1, Direction::Rx, Timestamp::UNIX_EPOCH).unwrap();
        assert!(decoded.body.contains("compressed L2 data"));
    }

    #[test]
    fn decode_frmr() {
        let mut frame = build_unnumbered("N7LEM", "W1AW", FRMR);
        frame.extend_from_slice(&[0xAA, 0xBB, 0xCC]);
        let decoded = decode_frame(&frame, 1, Direction::Rx, Timestamp::UNIX_EPOCH).unwrap();
        assert!(decoded.frame_type.contains("FRMR"));
        assert!(decoded.body.contains("AA"));
    }

    #[test]
    fn timestamp_formatting() {
        let frame = build_ui_frame("N7LEM", "CQ", PID_TEXT, b"test");
        let decoded =
            decode_frame(&frame, 1, Direction::Rx, Timestamp::from_second(45296).unwrap()).unwrap();
        // 45296 seconds = 12h 34m 56s
        assert!(decoded.full_text.contains("12:34:56R"));
    }

    #[test]
    fn call_from_bytes_basic() {
        let bytes = encode_call("N7LEM", 0, true, false, false);
        assert_eq!(call_from_bytes(&bytes).unwrap(), id("N7LEM"));
    }

    #[test]
    fn call_from_bytes_with_ssid() {
        let bytes = encode_call("N7LEM", 5, true, false, false);
        assert_eq!(call_from_bytes(&bytes).unwrap(), id("N7LEM-5"));
    }

    #[test]
    fn decode_icmp() {
        let mut ip = vec![0u8; 20];
        ip[0] = 0x45; // version=4, ihl=5
        ip[2] = 0;
        ip[3] = 28;
        ip[9] = 1; // ICMP
        ip[12] = 192;
        ip[13] = 168;
        ip[14] = 1;
        ip[15] = 1;
        ip[16] = 10;
        ip[17] = 0;
        ip[18] = 0;
        ip[19] = 1;
        ip.push(8); // Echo Request

        let frame = build_ui_frame("N7LEM", "CQ", PID_IP, &ip);
        let decoded = decode_frame(&frame, 1, Direction::Rx, Timestamp::UNIX_EPOCH).unwrap();
        assert!(decoded.body.contains("ICMP Echo Request"));
    }

    #[test]
    fn v1_frame_no_cr_bits() {
        // Both CR bits set — treated as V1
        let mut frame = Vec::new();
        frame.extend_from_slice(&encode_call("W1AW", 0, false, true, false));
        // Source also has CR bit set
        let mut src = encode_call("N7LEM", 0, true, false, false);
        src[6] |= 0x80;
        frame.extend_from_slice(&src);
        frame.push(UI);
        frame.push(PID_TEXT);
        frame.extend_from_slice(b"test");

        let decoded = decode_frame(&frame, 1, Direction::Rx, Timestamp::UNIX_EPOCH).unwrap();
        // V1 frames should have no C/R annotation
        assert_eq!(decoded.frame_type, "<UI>");
    }

    #[tokio::test]
    async fn a_station_heard_on_the_monitor_lands_in_the_heard_stations_store() {
        use bytes::Bytes;
        use tokio::sync::broadcast;

        let mheard = crate::apps::test_helpers::make_mheard();
        let (tx, _rx) = broadcast::channel::<MonitorFrame>(16);
        let cancel = tokio_util::sync::CancellationToken::new();
        spawn_mheard_updater(&tx, mheard.clone(), cancel.clone());

        let ts = Timestamp::from_second(1_800_000_000).unwrap();
        tx.send(MonitorFrame {
            port: 2,
            direction: Direction::Rx,
            raw: Bytes::from(build_ui_frame("VK2DOT", "CQ", PID_TEXT, b"hello")),
            timestamp: ts,
        })
        .unwrap();
        tx.send(MonitorFrame {
            port: 2,
            direction: Direction::Tx,
            raw: Bytes::from(build_ui_frame("N7LEM", "CQ", PID_TEXT, b"hello")),
            timestamp: ts,
        })
        .unwrap();

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        while mheard.count().unwrap() == 0 && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        cancel.cancel();

        let entries = mheard.entries_for_port(2).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, station::Id::parse("VK2DOT").unwrap());
        assert_eq!(entries[0].count, 1);
        assert_eq!(entries[0].last_heard, ts);
        assert_eq!(entries[0].mode, crate::types::mheard::Mode::Packet);
        assert_eq!(entries[0].digis, Vec::<station::Id>::new());
    }

    #[tokio::test]
    async fn monitor_to_file_writes_decoded_frames() {
        use bytes::Bytes;
        use tokio::sync::broadcast;

        let dir = std::env::temp_dir().join(format!("ubpq_mon_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        let (tx, _rx) = broadcast::channel::<MonitorFrame>(16);
        let cancel = tokio_util::sync::CancellationToken::new();
        let child = spawn_monitor_to_file(&tx, dir.clone(), cancel.clone());

        // Build a UI frame and broadcast it.
        let raw = build_ui_frame("N7LEM", "CQ", PID_TEXT, b"Hello file");
        let ts = Timestamp::from_second(3661).unwrap(); // 01:01:01 UTC
        tx.send(MonitorFrame {
            port: 1,
            direction: Direction::Rx,
            raw: Bytes::from(raw),
            timestamp: ts,
        })
        .unwrap();

        // Give the task time to process.
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;

        // Cancel and let the task exit.
        child.cancel();
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;

        // Verify the log file was created with the expected name.
        let date = ts.to_zoned(jiff::tz::TimeZone::UTC).date();
        let filename =
            format!("PacketLog_{:04}-{:02}-{:02}.log", date.year(), date.month(), date.day(),);
        let log_path = dir.join(&filename);
        assert!(log_path.exists(), "log file should exist: {}", log_path.display());

        let contents = std::fs::read_to_string(&log_path).unwrap();
        assert!(contents.contains("N7LEM"), "log should contain source callsign");
        assert!(contents.contains("CQ"), "log should contain destination");
        assert!(contents.contains("Hello file"), "log should contain frame body");
        assert!(contents.contains("01:01:01R"), "log should contain timestamp");

        // Cleanup.
        let _ = std::fs::remove_dir_all(&dir);
    }
}

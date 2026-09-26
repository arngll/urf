// SPDX-License-Identifier: MIT

//! AX.25 monitor frame decoder.
//!
//! Decodes raw AX.25 frames into human-readable text for display by
//! the web UI.

use std::fmt::Write;
use winnow::binary::u8 as byte;
use winnow::error::ContextError;
use winnow::prelude::*;
use winnow::token::take;

use crate::types::{port, station};
use bytes::Bytes;
use jiff::Timestamp;

use crate::core::events::Direction;

/// A raw frame captured for monitoring.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorFrame {
    /// The port the frame was sent or received on, by name.
    pub port: port::Name,
    /// Whether the frame was received or transmitted.
    pub direction: Direction,
    /// Raw AX.25 frame bytes.
    pub raw: Bytes,
    /// Capture timestamp.
    pub timestamp: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DecodedFrame {
    pub src: station::Id,
    pub dst: station::Id,
    pub digis: Vec<Hop>,
    pub frame_type: String,
    pub body: String,
    pub full_text: String,
    pub port: port::Name,
    pub direction: Direction,
}

/// A digipeater on a frame's path, and whether it has repeated it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Hop {
    pub id: station::Id,
    pub repeated: bool,
}

impl std::fmt::Display for Hop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}{}", self.id, if self.repeated { "*" } else { "" })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sent {
    Command { poll: bool },
    Response { final_: bool },
    Neither,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Control {
    Information { ns: u8, nr: u8 },
    Supervisory { kind: &'static str, nr: u8 },
    Unnumbered { kind: &'static str },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Parsed {
    src: station::Id,
    dst: station::Id,
    via: Vec<Hop>,
    sent: Sent,
    control: Control,
    pid: Option<u8>,
    info: Vec<u8>,
}

const PID_NETROM: u8 = 0xCF;
const PID_IP: u8 = 0xCC;
const PID_ARP: u8 = 0xCD;
const PID_TEXT: u8 = 0xF0;
const NODES_BROADCAST: u8 = 0xFF;
const NODES_POLL: u8 = 0xFE;

fn address(data: &[u8]) -> Option<(station::Id, u8)> {
    let mut input = data;
    address_field(&mut input).ok()
}

fn address_field(input: &mut &[u8]) -> ModalResult<(station::Id, u8)> {
    take(7usize)
        .verify_map(|bytes: &[u8]| {
            let [c0, c1, c2, c3, c4, c5, last]: [u8; 7] = bytes.try_into().ok()?;
            let call: String = [c0, c1, c2, c3, c4, c5]
                .iter()
                .map(|byte| char::from(byte >> 1))
                .filter(|c| *c != ' ')
                .collect();
            let ssid = station::Ssid::from_repr((last >> 1) & 0x0F)?;
            let id = station::Id::new(&call, ssid).ok()?;
            Some((id, last))
        })
        .parse_next(input)
}

fn parse(raw: &[u8], modulus: impl Fn(&station::Id, &station::Id) -> Modulus) -> Option<Parsed> {
    let mut input = raw;
    let (dst, dst_byte) = address_field(&mut input).ok()?;
    let (src, src_byte) = address_field(&mut input).ok()?;
    let sent = match (dst_byte & 0x80 != 0, src_byte & 0x80 != 0) {
        (true, false) => Sent::Command { poll: false },
        (false, true) => Sent::Response { final_: false },
        _ => Sent::Neither,
    };

    let mut via = Vec::new();
    let mut last = src_byte & 0x01 != 0;
    while !last && via.len() < 8 {
        let (id, byte) = address_field(&mut input).ok()?;
        via.push(Hop { id, repeated: byte & 0x80 != 0 });
        last = byte & 0x01 != 0;
    }
    if !last {
        return None;
    }

    let first = byte::<_, ContextError>.parse_next(&mut input).ok()?;
    let (control, set) = if first & 0x03 != 0x03 && modulus(&src, &dst) == Modulus::OneTwentyEight {
        let second = byte::<_, ContextError>.parse_next(&mut input).ok()?;
        (wide(first, second), second & 0x01 != 0)
    } else {
        (narrow(first), first & 0x10 != 0)
    };
    let sent = match sent {
        Sent::Command { .. } => Sent::Command { poll: set },
        Sent::Response { .. } => Sent::Response { final_: set },
        Sent::Neither => Sent::Neither,
    };

    let carries_info = matches!(control, Control::Information { .. })
        || matches!(control, Control::Unnumbered { kind: "UI" });
    let (pid, info) = if carries_info {
        match self::byte::<_, ContextError>.parse_next(&mut input).ok() {
            Some(pid) => (Some(pid), input.to_vec()),
            None => (None, Vec::new()),
        }
    } else {
        (None, input.to_vec())
    };

    Some(Parsed { src, dst, via, sent, control, pid, info })
}

fn supervisory(bits: u8) -> &'static str {
    match bits & 0x03 {
        0 => "RR",
        1 => "RNR",
        2 => "REJ",
        _ => "SREJ",
    }
}

fn narrow(byte: u8) -> Control {
    if byte & 0x01 == 0 {
        Control::Information { ns: (byte >> 1) & 0x07, nr: (byte >> 5) & 0x07 }
    } else if byte & 0x03 == 0x01 {
        Control::Supervisory { kind: supervisory(byte >> 2), nr: (byte >> 5) & 0x07 }
    } else {
        Control::Unnumbered { kind: unnumbered(byte) }
    }
}

fn unnumbered(byte: u8) -> &'static str {
    match byte & !0x10 {
        0x03 => "UI",
        0x2F => "SABM",
        0x6F => "SABME",
        0x43 => "DISC",
        0x0F => "DM",
        0x63 => "UA",
        0x87 => "FRMR",
        0xAB => "XID",
        0xE3 => "TEST",
        _ => "U",
    }
}

fn wide(first: u8, second: u8) -> Control {
    if first & 0x01 == 0 {
        Control::Information { ns: first >> 1, nr: second >> 1 }
    } else {
        Control::Supervisory { kind: supervisory(first >> 2), nr: second >> 1 }
    }
}

fn path(parsed: &Parsed) -> String {
    let mut out = format!("{}>{}", parsed.src, parsed.dst);
    if !parsed.via.is_empty() {
        out.push_str(" via ");
        let hops: Vec<String> = parsed.via.iter().map(ToString::to_string).collect();
        out.push_str(&hops.join(","));
    }
    out
}

fn control_text(parsed: &Parsed) -> String {
    let mut out = match &parsed.control {
        Control::Information { ns, nr } => format!("I s{ns} r{nr}"),
        Control::Supervisory { kind, nr } => format!("{kind} r{nr}"),
        Control::Unnumbered { kind } => (*kind).to_owned(),
    };
    match parsed.sent {
        Sent::Command { poll: true } => out.push_str(" p"),
        Sent::Response { final_: true } => out.push_str(" f"),
        _ => {}
    }
    if let Some(pid) = parsed.pid {
        write!(out, " pid={pid:02X} len={}", parsed.info.len()).ok();
    }
    out
}

fn text_lines(info: &[u8]) -> Vec<String> {
    let printable = |byte: &u8| match byte {
        0x20..=0x7E => char::from(*byte),
        _ => '.',
    };
    info.split(|byte| matches!(byte, b'\r' | b'\n'))
        .filter(|line| !line.is_empty())
        .map(|line| line.iter().map(printable).collect())
        .collect()
}

fn netrom_lines(info: &[u8]) -> Vec<String> {
    match info.first() {
        None => vec!["NET/ROM with nothing in it".to_owned()],
        Some(&NODES_BROADCAST) => nodes_lines(info),
        Some(&NODES_POLL) => {
            let alias = alias_of(info.get(1..7)).unwrap_or_default();
            vec![format!("NODES poll from {alias}")]
        }
        Some(_) => circuit_lines(info),
    }
}

fn alias_of(bytes: Option<&[u8]>) -> Option<String> {
    let text = String::from_utf8_lossy(bytes?).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

fn nodes_lines(info: &[u8]) -> Vec<String> {
    let Some(alias) = alias_of(info.get(1..7)) else {
        return vec!["NODES broadcast with no alias".to_owned()];
    };
    let mut lines = vec![format!("NODES from {alias}")];
    for entry in info.get(7..).unwrap_or_default().as_chunks::<21>().0 {
        let Some((destination, _)) = address(&entry[0..7]) else { continue };
        let Some((neighbor, _)) = address(&entry[13..20]) else { continue };
        let at = alias_of(Some(&entry[7..13])).unwrap_or_default();
        let quality = entry[20];
        lines.push(format!("{destination} {at} via {neighbor} quality {quality}"));
    }
    lines
}

fn circuit_lines(info: &[u8]) -> Vec<String> {
    let (Some((from, _)), Some((to, _))) =
        (info.get(0..7).and_then(address), info.get(7..14).and_then(address))
    else {
        return vec!["NET/ROM too short to read".to_owned()];
    };
    let Some(&ttl) = info.get(14) else {
        return vec![format!("NET/ROM {from}>{to} with no header")];
    };
    let mut lines = vec![format!("NET/ROM {from}>{to} ttl {ttl}")];
    let (Some(&index), Some(&id), Some(&tx), Some(&rx), Some(&opcode)) =
        (info.get(15), info.get(16), info.get(17), info.get(18), info.get(19))
    else {
        return lines;
    };
    let body = info.get(20..).unwrap_or_default();
    let circuit = format!("circuit {index:02X}:{id:02X}");
    let busy = opcode & 0x80 != 0;
    let mut said = match opcode & 0x0F {
        1 => {
            let window = body.first().copied().unwrap_or(0);
            match (body.get(1..8).and_then(address), body.get(8..15).and_then(address)) {
                (Some((user, _)), Some((node, _))) => {
                    format!("connect request window {window} {circuit} for {user} at {node}")
                }
                _ => format!("connect request window {window} {circuit}"),
            }
        }
        2 if busy => format!("connect refused {circuit} busy"),
        2 => {
            let window = body.first().copied().unwrap_or(0);
            format!("connect ack window {window} {circuit} yours {tx:02X}:{rx:02X}")
        }
        3 => format!("disconnect request {circuit}"),
        4 => format!("disconnect ack {circuit}"),
        5 => format!("info s{tx} r{rx} {circuit} len {}", body.len()),
        6 => format!("info ack r{rx} {circuit}"),
        other => format!("operation {other} {circuit}"),
    };
    for (bit, word) in [(0x80, "choke"), (0x40, "nak"), (0x20, "more"), (0x10, "compressed")] {
        if opcode & bit != 0 && !(bit == 0x80 && opcode & 0x0F == 2) {
            said.push(' ');
            said.push_str(word);
        }
    }
    lines.push(said);
    lines
}

fn dotted(octets: [u8; 4]) -> String {
    let [a, b, c, d] = octets;
    format!("{a}.{b}.{c}.{d}")
}

fn ip_lines(info: &[u8]) -> Vec<String> {
    let Some((head, _)) = info.split_first_chunk::<20>().filter(|(head, _)| head[0] >> 4 == 4)
    else {
        return vec![format!("IP unreadable, {} octets", info.len())];
    };
    let length = u16::from_be_bytes([head[2], head[3]]);
    let protocol = match head[9] {
        1 => "ICMP".to_owned(),
        6 => "TCP".to_owned(),
        17 => "UDP".to_owned(),
        other => format!("protocol {other}"),
    };
    let src = dotted([head[12], head[13], head[14], head[15]]);
    let dst = dotted([head[16], head[17], head[18], head[19]]);
    let mut said = format!("IP {src}>{dst} {protocol} len {length}");
    if matches!(head[9], 6 | 17) {
        let header = usize::from(head[0] & 0x0F) * 4;
        if let Some([f0, f1, t0, t1]) = info.get(header..).and_then(|rest| rest.first_chunk::<4>())
        {
            let from = u16::from_be_bytes([*f0, *f1]);
            let to = u16::from_be_bytes([*t0, *t1]);
            let _ = write!(said, " port {from}>{to}");
        }
    }
    vec![said]
}

fn arp_lines(info: &[u8]) -> Vec<String> {
    let Some((head, _)) = info.split_first_chunk::<28>() else {
        return vec![format!("ARP unreadable, {} octets", info.len())];
    };
    let operation = match u16::from_be_bytes([head[6], head[7]]) {
        1 => "request",
        2 => "reply",
        _ => "operation",
    };
    let sender = dotted([head[14], head[15], head[16], head[17]]);
    let target = dotted([head[24], head[25], head[26], head[27]]);
    let call = address(&head[8..15]).map_or_else(|| "?".to_owned(), |(id, _)| id.to_string());
    vec![format!("ARP {operation} {sender} is {call}, asking for {target}")]
}

fn said_lines(parsed: &Parsed) -> Vec<String> {
    match parsed.pid {
        Some(PID_NETROM) => netrom_lines(&parsed.info),
        Some(PID_IP) => ip_lines(&parsed.info),
        Some(PID_ARP) => arp_lines(&parsed.info),
        Some(PID_TEXT) | None if !parsed.info.is_empty() => text_lines(&parsed.info),
        Some(_) => vec![format!("{} octets", parsed.info.len())],
        None => Vec::new(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Modulus {
    Eight,
    OneTwentyEight,
}

type Link = (port::Name, station::Id, station::Id);

fn link(port: &port::Name, a: &station::Id, b: &station::Id) -> Link {
    let (low, high) = if a <= b { (a, b) } else { (b, a) };
    (port.clone(), low.clone(), high.clone())
}

#[derive(Debug, Default)]
pub(crate) struct Decoder {
    links: std::collections::HashMap<Link, Modulus>,
}

impl Decoder {
    pub(crate) fn decode(&mut self, frame: &MonitorFrame) -> Option<DecodedFrame> {
        let links = &self.links;
        let modulus = |a: &station::Id, b: &station::Id| {
            links.get(&link(&frame.port, a, b)).copied().unwrap_or(Modulus::Eight)
        };
        let parsed = parse(&frame.raw, modulus)?;
        let set_up = match parsed.control {
            Control::Unnumbered { kind: "SABME" } => Some(Modulus::OneTwentyEight),
            Control::Unnumbered { kind: "SABM" } => Some(Modulus::Eight),
            _ => None,
        };
        if let Some(modulus) = set_up {
            self.links.insert(link(&frame.port, &parsed.src, &parsed.dst), modulus);
        }
        Some(decoded(parsed, &frame.port, frame.direction, frame.timestamp))
    }
}

fn decoded(
    parsed: Parsed,
    port: &port::Name,
    direction: Direction,
    timestamp: Timestamp,
) -> DecodedFrame {
    let clock = crate::types::time::utc(timestamp, "%H:%M:%S");
    let heard = match direction {
        Direction::Tx => "tx",
        Direction::Rx => "rx",
    };
    let frame_type = control_text(&parsed);
    let lines = said_lines(&parsed);
    let mut full_text = format!("{clock} {heard} {port}  {}  {frame_type}", path(&parsed));
    for line in &lines {
        full_text.push('\n');
        full_text.push_str("    ");
        full_text.push_str(line);
    }
    DecodedFrame {
        src: parsed.src.clone(),
        dst: parsed.dst.clone(),
        digis: parsed.via,
        frame_type,
        body: lines.join("\n"),
        full_text,
        port: port.to_owned(),
        direction,
    }
}

// ── Monitor log subscriber ──────────────────────────────────────────

/// Default ring buffer capacity for the monitor log.
pub const MONITOR_LOG_CAPACITY: usize = 200;

/// Default capacity for the monitor broadcast channel.
pub const MONITOR_BROADCAST_CAPACITY: usize = 256;

/// The most recent decoded frames, for the monitor pages and
/// commands: a ring of `capacity`.
#[derive(Clone)]
pub struct MonitorLog {
    frames: std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<DecodedFrame>>>,
    capacity: usize,
}

impl MonitorLog {
    pub fn new(capacity: usize) -> Self {
        Self { frames: std::sync::Arc::default(), capacity }
    }

    fn push(&self, frame: DecodedFrame) {
        let mut frames = self.frames.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        frames.push_back(frame);
        if frames.len() > self.capacity {
            frames.pop_front();
        }
    }

    /// The newest `n` frames, newest first.
    pub(crate) fn recent(&self, n: usize) -> Vec<DecodedFrame> {
        let frames = self.frames.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        frames.iter().rev().take(n).cloned().collect()
    }

    pub(crate) fn len(&self) -> usize {
        self.frames.lock().unwrap_or_else(std::sync::PoisonError::into_inner).len()
    }
}

/// Whether a subscriber goes on after a frame.
enum Flow {
    Continue,
    Stop,
}

/// What a subscriber does with each frame the monitor broadcasts.
trait Sink: Send + 'static {
    fn take(&mut self, frame: MonitorFrame) -> impl Future<Output = Flow> + Send;
}

/// Run `sink` over the monitor broadcast until it stops, the channel
/// closes, or `cancel` says so.  A lagging subscriber loses frames
/// and is told so, once per lag.
fn subscribe(
    monitor_tx: &tokio::sync::broadcast::Sender<MonitorFrame>,
    name: &'static str,
    cancel: tokio_util::sync::CancellationToken,
    mut sink: impl Sink,
) {
    let mut rx = monitor_tx.subscribe();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                () = cancel.cancelled() => break,
                result = rx.recv() => match result {
                    Ok(frame) => {
                        if matches!(sink.take(frame).await, Flow::Stop) {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                        log::warn!("{name} subscriber lagged, dropped {n} frames");
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                },
            }
        }
    });
}

/// Spawn a monitor log subscriber task: every frame the monitor
/// broadcasts, decoded into `log`.
pub fn spawn_monitor_log(
    log: MonitorLog,
    monitor_tx: &tokio::sync::broadcast::Sender<MonitorFrame>,
    cancel: tokio_util::sync::CancellationToken,
) {
    subscribe(monitor_tx, "monitor log", cancel, ToLog(log, Decoder::default()));
}

struct ToLog(MonitorLog, Decoder);

impl Sink for ToLog {
    async fn take(&mut self, frame: MonitorFrame) -> Flow {
        if let Some(decoded) = self.1.decode(&frame) {
            self.0.push(decoded);
        }
        Flow::Continue
    }
}

// ── Heard stations ───────────────────────────────────────────────

pub fn spawn_mheard_updater(
    monitor_tx: &tokio::sync::broadcast::Sender<MonitorFrame>,
    mheard: crate::store::mheard::Handle,
    cancel: tokio_util::sync::CancellationToken,
) {
    subscribe(monitor_tx, "heard-stations", cancel, ToHeard(mheard, Decoder::default()));
}

struct ToHeard(crate::store::mheard::Handle, Decoder);

impl Sink for ToHeard {
    async fn take(&mut self, frame: MonitorFrame) -> Flow {
        if let Some(heard) = heard(&mut self.1, &frame)
            && let Err(e) = self.0.update(&heard)
        {
            log::warn!("heard-stations store: {e}");
        }
        Flow::Continue
    }
}

fn heard(decoder: &mut Decoder, frame: &MonitorFrame) -> Option<crate::types::mheard::Heard> {
    if frame.direction != Direction::Rx {
        return None;
    }
    let decoded = decoder.decode(frame)?;
    let digis = decoded.digis.iter().map(|hop| hop.id.clone()).collect();
    Some(crate::types::mheard::Heard {
        id: decoded.src,
        port: Some(frame.port.clone()),
        mode: crate::types::mheard::Mode::Packet,
        timestamp: frame.timestamp,
        digis,
        frequency: None,
        locator: None,
    })
}

// ── Monitor-to-file subscriber ──────────────────────────────────────

#[derive(Clone, Default)]
pub struct Capture(std::sync::Arc<std::sync::Mutex<Option<tokio_util::sync::CancellationToken>>>);

impl Capture {
    pub(crate) fn toggle(
        &self,
        monitor_tx: &tokio::sync::broadcast::Sender<MonitorFrame>,
        log_dir: std::path::PathBuf,
    ) -> bool {
        let mut guard = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(running) = guard.take() {
            running.cancel();
            false
        } else {
            let parent = tokio_util::sync::CancellationToken::new();
            *guard = Some(spawn_monitor_to_file(monitor_tx, log_dir, &parent));
            true
        }
    }
}

/// Spawn a monitor-to-file subscriber task.
///
/// Subscribes to the monitor broadcast channel, decodes each raw frame
/// using [`Decoder`], and appends the decoded text to a daily-rotating
/// log file in `log_dir`.  Filenames follow the pattern
/// `PacketLog_YYYY-MM-DD.log`.  The directory is created if it does not
/// exist.
///
/// Returns a child `CancellationToken` — canceling either the returned
/// token or the parent `cancel` stops the task.
pub(crate) fn spawn_monitor_to_file(
    monitor_tx: &tokio::sync::broadcast::Sender<MonitorFrame>,
    log_dir: std::path::PathBuf,
    cancel: &tokio_util::sync::CancellationToken,
) -> tokio_util::sync::CancellationToken {
    let child = cancel.child_token();
    subscribe(
        monitor_tx,
        "monitor-to-file",
        child.clone(),
        ToFile { log_dir, current_date: None, file: None, decoder: Decoder::default() },
    );
    child
}

struct ToFile {
    log_dir: std::path::PathBuf,
    // Track the currently open date so we rotate on day boundaries.
    current_date: Option<jiff::civil::Date>,
    file: Option<tokio::fs::File>,
    decoder: Decoder,
}

impl Sink for ToFile {
    async fn take(&mut self, frame: MonitorFrame) -> Flow {
        use tokio::io::AsyncWriteExt;
        let Some(decoded) = self.decoder.decode(&frame) else {
            return Flow::Continue;
        };
        let today = frame.timestamp.to_zoned(jiff::tz::TimeZone::UTC).date();

        // Open or rotate the log file when the date changes.
        if self.current_date != Some(today) {
            // Ensure the directory exists.
            if let Err(e) = tokio::fs::create_dir_all(&self.log_dir).await {
                log::error!("monitor-to-file: cannot create log dir: {e}");
                return Flow::Stop;
            }
            let filename = today.strftime("PacketLog_%Y-%m-%d.log").to_string();
            let path = self.log_dir.join(filename);
            match tokio::fs::OpenOptions::new().create(true).append(true).open(&path).await {
                Ok(f) => {
                    self.file = Some(f);
                    self.current_date = Some(today);
                }
                Err(e) => {
                    log::error!("monitor-to-file: cannot open {}: {e}", path.display());
                    return Flow::Stop;
                }
            }
        }

        if let Some(f) = self.file.as_mut() {
            let mut line = decoded.full_text;
            if !line.ends_with('\n') {
                line.push('\n');
            }
            if let Err(e) = f.write_all(line.as_bytes()).await {
                log::error!("monitor-to-file: write error: {e}");
                return Flow::Stop;
            }
        }
        Flow::Continue
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_capture_is_one_per_station_whoever_toggles_it() {
        let dir = tempfile::tempdir().unwrap();
        let (monitor_tx, _) = tokio::sync::broadcast::channel(4);
        let capture = Capture::default();
        assert!(capture.toggle(&monitor_tx, dir.path().to_path_buf()));
        let another_session = capture.clone();
        assert!(!another_session.toggle(&monitor_tx, dir.path().to_path_buf()));
        assert!(capture.toggle(&monitor_tx, dir.path().to_path_buf()));
    }

    fn id(s: &str) -> station::Id {
        station::Id::parse(s).unwrap()
    }

    fn address_bytes(call: &str, last: bool, top: bool) -> [u8; 7] {
        let (name, ssid) = match call.split_once('-') {
            Some((name, ssid)) => (name, ssid.parse::<u8>().unwrap()),
            None => (call, 0),
        };
        let mut out = [b' ' << 1; 7];
        for (slot, ch) in out[..6].iter_mut().zip(name.bytes()) {
            *slot = ch << 1;
        }
        out[6] = 0x60 | (ssid << 1) | u8::from(last) | if top { 0x80 } else { 0 };
        out
    }

    fn frame(src: &str, dst: &str, via: &[&str], control: u8, rest: &[u8]) -> Vec<u8> {
        let mut out = address_bytes(dst, false, true).to_vec();
        out.extend_from_slice(&address_bytes(src, via.is_empty(), false));
        for (at, hop) in via.iter().enumerate() {
            let repeated = hop.ends_with('*');
            let mut bytes = address_bytes(hop.trim_end_matches('*'), at + 1 == via.len(), repeated);
            if repeated {
                bytes[6] |= 0x80;
            }
            out.extend_from_slice(&bytes);
        }
        out.push(control);
        out.extend_from_slice(rest);
        out
    }

    fn at(seconds: i64) -> Timestamp {
        Timestamp::from_second(seconds).unwrap()
    }

    fn heard(raw: &[u8]) -> DecodedFrame {
        Decoder::default().decode(&on("vhf0", raw.to_vec())).unwrap()
    }

    fn on(port: &str, raw: Vec<u8>) -> MonitorFrame {
        MonitorFrame {
            port: port.into(),
            direction: Direction::Rx,
            raw: raw.into(),
            timestamp: at(45296),
        }
    }

    fn said(decoder: &mut Decoder, frame: &MonitorFrame) -> (String, String) {
        let decoded = decoder.decode(frame).unwrap();
        (decoded.frame_type, decoded.body)
    }

    #[test]
    fn a_link_set_up_by_sabme_has_its_i_and_s_frames_read_modulo_128() {
        let mut decoder = Decoder::default();
        let info = frame("AB8PA", "AB8PB", &[], 0x06, &[0x0B, 0xF0, b'H', b'i']);
        let rr = frame("AB8PB", "AB8PA", &[], 0x01, &[0x0E]);
        let elsewhere = frame("AB8PA", "AB8PC", &[], 0x06, &[0x0B, 0xF0, b'H', b'i']);

        assert_eq!(
            said(&mut decoder, &on("udp0", info.clone())),
            ("I s3 r0 pid=0B len=3".to_owned(), "3 octets".to_owned()),
            "a link the monitor has not seen set up is read modulo 8"
        );
        decoder.decode(&on("udp0", frame("AB8PA", "AB8PB", &[], 0x7F, &[])));
        assert_eq!(
            said(&mut decoder, &on("udp0", info.clone())),
            ("I s3 r5 p pid=F0 len=2".to_owned(), "Hi".to_owned())
        );
        assert_eq!(
            said(&mut decoder, &on("udp0", rr.clone())),
            ("RR r7".to_owned(), String::new()),
            "either end, and no second octet read as text"
        );
        assert_eq!(
            said(&mut decoder, &on("udp1", info.clone())).0,
            "I s3 r0 pid=0B len=3",
            "the same stations on another port are another link"
        );
        assert_eq!(said(&mut decoder, &on("udp0", elsewhere)).0, "I s3 r0 pid=0B len=3");
        decoder.decode(&on("udp0", frame("AB8PB", "AB8PA", &[], 0x3F, &[])));
        assert_eq!(
            said(&mut decoder, &on("udp0", info)).0,
            "I s3 r0 pid=0B len=3",
            "a SABM sets the link up modulo 8 again"
        );
    }
    #[test]
    fn an_information_frame_says_its_path_its_numbers_and_its_text() {
        let raw = frame("N7LEM", "W1AW", &[], 0xA6, &[0xF0, b'H', b'i']);
        let decoded = heard(&raw);
        assert_eq!(decoded.src, id("N7LEM"));
        assert_eq!(decoded.dst, id("W1AW"));
        assert_eq!(decoded.frame_type, "I s3 r5 pid=F0 len=2");
        assert_eq!(decoded.body, "Hi");
        assert_eq!(decoded.full_text, "12:34:56 rx vhf0  N7LEM>W1AW  I s3 r5 pid=F0 len=2\n    Hi");
    }

    #[test]
    fn a_frame_that_goes_through_digipeaters_says_which_have_repeated_it() {
        let raw = frame("N7LEM", "W1AW", &["RELAY*", "WIDE2-2"], 0x03, &[0xF0, b'x']);
        let decoded = heard(&raw);
        assert_eq!(
            decoded.digis.iter().map(ToString::to_string).collect::<Vec<_>>(),
            ["RELAY*", "WIDE2-2"]
        );
        assert_eq!(
            decoded.full_text,
            "12:34:56 rx vhf0  N7LEM>W1AW via RELAY*,WIDE2-2  UI pid=F0 len=1\n    x"
        );
    }

    #[ignore = "usrv-6so.229"]
    #[test]
    fn each_kind_of_frame_reads_as_its_name() {
        for (control, said) in [
            (0x2F, "SABM"),
            (0x6F, "SABME"),
            (0x43, "DISC"),
            (0x0F, "DM"),
            (0x63, "UA"),
            (0x87, "FRMR"),
            (0xAF, "XID"),
            (0xE3, "TEST"),
        ] {
            let raw = frame("N7LEM", "W1AW", &[], control, &[]);
            assert_eq!(heard(&raw).frame_type, said, "{control:#04x}");
        }
        for (control, said) in
            [(0xA1, "RR r5"), (0xA5, "RNR r5"), (0xA9, "REJ r5"), (0xAD, "SREJ r5")]
        {
            let raw = frame("N7LEM", "W1AW", &[], control, &[]);
            assert_eq!(heard(&raw).frame_type, said, "{control:#04x}");
        }
    }

    #[test]
    fn a_poll_and_a_final_are_said_at_the_end() {
        let polled = frame("N7LEM", "W1AW", &[], 0x3F, &[]);
        assert_eq!(heard(&polled).frame_type, "SABM p");
        let mut answered = frame("W1AW", "N7LEM", &[], 0x73, &[]);
        answered[6] &= !0x80;
        answered[13] |= 0x80;
        assert_eq!(heard(&answered).frame_type, "UA f");
    }

    #[test]
    fn a_net_rom_circuit_says_what_it_is_doing() {
        let mut info = vec![0u8; 0];
        info.extend_from_slice(&address_bytes("G8BPQ", false, false));
        info.extend_from_slice(&address_bytes("W1AW", false, false));
        info.push(7);
        info.extend_from_slice(&[0x01, 0x02, 0x00, 0x00, 0x01, 0x04]);
        info.extend_from_slice(&address_bytes("KF7HVM", false, false));
        info.extend_from_slice(&address_bytes("N7LEM", false, false));
        let raw = frame("VK2DOT", "NJ7P", &[], 0x03, &[[0xCF].as_slice(), &info].concat());
        let decoded = heard(&raw);
        assert_eq!(
            decoded.body,
            "NET/ROM G8BPQ>W1AW ttl 7\nconnect request window 4 circuit 01:02 for KF7HVM at N7LEM"
        );
    }

    #[test]
    fn a_net_rom_information_frame_says_its_numbers_and_its_flags() {
        let mut info = Vec::new();
        info.extend_from_slice(&address_bytes("G8BPQ", false, false));
        info.extend_from_slice(&address_bytes("W1AW", false, false));
        info.push(6);
        info.extend_from_slice(&[0x01, 0x02, 0x03, 0x05, 0x25]);
        info.extend_from_slice(b"data");
        let raw = frame("VK2DOT", "NJ7P", &[], 0x03, &[[0xCF].as_slice(), &info].concat());
        assert_eq!(
            heard(&raw).body,
            "NET/ROM G8BPQ>W1AW ttl 6\ninfo s3 r5 circuit 01:02 len 4 more"
        );
    }

    #[test]
    fn a_nodes_broadcast_names_who_sent_it_and_what_it_reaches() {
        let mut info = vec![0xFF];
        info.extend_from_slice(b"#SEA  ");
        info.extend_from_slice(&address_bytes("VK2DOT", false, false));
        info.extend_from_slice(b"VK2NOD");
        info.extend_from_slice(&address_bytes("G8BPQ", false, false));
        info.push(180);
        let raw = frame("N7LEM", "NODES", &[], 0x03, &[[0xCF].as_slice(), &info].concat());
        assert_eq!(heard(&raw).body, "NODES from #SEA\nVK2DOT VK2NOD via G8BPQ quality 180");
    }

    #[test]
    fn an_ip_datagram_says_its_addresses_and_its_protocol() {
        let mut info = vec![0x45, 0x00, 0x00, 0x28];
        info.extend_from_slice(&[0x00, 0x01, 0x00, 0x00, 0x40, 0x06, 0x00, 0x00]);
        info.extend_from_slice(&[44, 88, 1, 1]);
        info.extend_from_slice(&[44, 88, 2, 2]);
        info.extend_from_slice(&[0x00, 0x17, 0x04, 0xD2]);
        let raw = frame("N7LEM", "W1AW", &[], 0x03, &[[0xCC].as_slice(), &info].concat());
        assert_eq!(heard(&raw).body, "IP 44.88.1.1>44.88.2.2 TCP len 40 port 23>1234");
    }

    #[test]
    fn a_frame_that_is_not_a_frame_is_not_decoded() {
        assert!(Decoder::default().decode(&on("vhf0", vec![0x00; 10])).is_none());
        assert!(Decoder::default().decode(&on("vhf0", Vec::new())).is_none());
    }

    #[test]
    fn what_is_sent_says_so() {
        let raw = frame("N7LEM", "W1AW", &[], 0x03, &[0xF0, b'x']);
        let sent = MonitorFrame { direction: Direction::Tx, ..on("udp0", raw) };
        let decoded = Decoder::default().decode(&sent).unwrap();
        assert_eq!(decoded.full_text, "12:34:56 tx udp0  N7LEM>W1AW  UI pid=F0 len=1\n    x");
    }

    #[test]
    fn text_that_is_not_printable_is_shown_as_dots() {
        let raw = frame("N7LEM", "W1AW", &[], 0x03, &[0xF0, b'a', 0x00, 0x07, b'b']);
        assert_eq!(heard(&raw).body, "a..b");
    }

    #[test]
    fn every_byte_outside_ascii_is_one_dot() {
        let raw = frame("N7LEM", "W1AW", &[], 0x03, &[0xF0, b'a', 0xC3, 0xA9, 0xFF, b'b']);
        assert_eq!(heard(&raw).body, "a...b", "an accented e is two octets and a stray byte one");
    }

    #[test]
    fn a_protocol_the_monitor_does_not_read_says_how_long_it_is() {
        let raw = frame("N7LEM", "W1AW", &[], 0x03, &[0x08, 1, 2, 3]);
        assert_eq!(heard(&raw).body, "3 octets");
    }
    #[test]
    fn a_nodes_broadcast_with_no_entries_and_an_ip_header_past_its_end_do_not_panic() {
        let mut info = vec![0xFF];
        info.extend_from_slice(b"NODE  ");
        assert_eq!(nodes_lines(&info), vec!["NODES from NODE".to_owned()]);
        let mut ip = vec![0x4F, 0, 0, 40, 0, 0, 0, 0, 64, 6, 0, 0, 10, 0, 0, 1, 10, 0, 0, 2];
        assert_eq!(ip_lines(&ip), vec!["IP 10.0.0.1>10.0.0.2 TCP len 40".to_owned()]);
        ip.extend_from_slice(&[0, 80, 0, 22]);
        assert_eq!(ip_lines(&ip), vec!["IP 10.0.0.1>10.0.0.2 TCP len 40".to_owned()]);
        assert_eq!(ip_lines(&ip[..19]), vec!["IP unreadable, 19 octets".to_owned()]);
    }
}

// SPDX-License-Identifier: ISC

//! The monitor: what packetd observed, shown as text for the LISTEN
//! command, the monitor page and the packet log.

use std::fmt::Write;

use crate::packet::{Direction, Frame, Layer3, MonitorEvent, Observed, layer3};
use crate::types::port;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedFrame {
    pub frame_type: String,
    pub body: String,
    pub full_text: String,
    pub port: port::Name,
    pub direction: Direction,
}

const PID_IP: u8 = 0xCC;
const PID_ARP: u8 = 0xCD;
const PID_TEXT: u8 = 0xF0;

impl DecodedFrame {
    pub fn read(seen: &Observed) -> Option<Self> {
        let decoded = seen.decoded.as_ref()?;
        let clock = crate::types::time::utc(seen.at, "%H:%M:%S");
        let heard = match seen.direction {
            Direction::Tx => "tx",
            Direction::Rx => "rx",
        };
        let frame_type = decoded.frame.frame_type();
        let lines = said_lines(&decoded.frame, decoded.layer3.as_ref());
        let mut full_text =
            format!("{clock} {heard} {}  {}  {frame_type}", seen.port, path(&decoded.frame));
        for line in &lines {
            full_text.push('\n');
            full_text.push_str("    ");
            full_text.push_str(line);
        }
        Some(Self {
            frame_type,
            body: lines.join("\n"),
            full_text,
            port: seen.port.clone(),
            direction: seen.direction,
        })
    }
}

fn path(frame: &Frame) -> String {
    let mut out = format!("{}>{}", frame.src, frame.dst);
    if !frame.via.is_empty() {
        out.push_str(" via ");
        let hops: Vec<String> = frame.via.iter().map(ToString::to_string).collect();
        out.push_str(&hops.join(","));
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

fn netrom_lines(packet: &layer3::netrom::Packet) -> Vec<String> {
    match &packet.body {
        layer3::netrom::Body::Nodes(nodes) => nodes_lines(nodes),
        layer3::netrom::Body::Transport(transport) => {
            vec![network_line(packet), circuit_line(transport)]
        }
        layer3::netrom::Body::Other(bytes) => {
            vec![network_line(packet), format!("{} octets", bytes.len())]
        }
    }
}

fn network_line(packet: &layer3::netrom::Packet) -> String {
    format!("NET/ROM {}>{} ttl {}", packet.origin, packet.destination, packet.ttl)
}

fn nodes_lines(nodes: &layer3::netrom::Nodes) -> Vec<String> {
    let mut lines = vec![format!("NODES from {}", nodes.sender)];
    for entry in &nodes.entries {
        let quality = entry.quality.map_or(0, |quality| quality.get());
        lines.push(format!(
            "{} {} via {} quality {quality}",
            entry.node, entry.alias, entry.neighbor
        ));
    }
    lines
}

fn circuit_line(transport: &layer3::netrom::Transport) -> String {
    use layer3::netrom::Detail;
    use urf_protocol::netrom::Opcode;
    let circuit = format!("circuit {:02X}:{:02X}", transport.index, transport.id);
    let refused = transport.choke && transport.opcode == Opcode::ConnectAck;
    let mut said = match (transport.opcode, transport.detail) {
        (Opcode::ConnectRequest, Some(Detail::ConnectRequest { window, user, node })) => {
            format!("connect request window {window} {circuit} for {user} at {node}")
        }
        (Opcode::ConnectAck, _) if refused => format!("connect refused {circuit} busy"),
        (Opcode::ConnectAck, Some(Detail::ConnectAck { window })) => {
            format!(
                "connect ack window {window} {circuit} yours {:02X}:{:02X}",
                transport.tx, transport.rx
            )
        }
        (Opcode::Information, _) => {
            format!(
                "info s{} r{} {circuit} len {}",
                transport.tx,
                transport.rx,
                transport.info.len()
            )
        }
        (Opcode::InformationAck, _) => format!("info ack r{} {circuit}", transport.rx),
        (Opcode::Datagram, _) => {
            format!("datagram family {:02X}:{:02X}", transport.index, transport.id)
        }
        (opcode, _) => format!("{opcode} {circuit}"),
    };
    for (set, word) in
        [(transport.choke && !refused, "choke"), (transport.nak, "nak"), (transport.more, "more")]
    {
        if set {
            said.push(' ');
            said.push_str(word);
        }
    }
    said
}

fn rose_lines(packet: &layer3::rose::Packet) -> Vec<String> {
    let mut said = format!("ROSE lci {} {}", packet.lci, packet.kind);
    if let Some(calling) = &packet.calling {
        let _ = write!(said, " from {calling}");
    }
    if let Some(called) = &packet.called {
        let _ = write!(said, " to {called}");
    }
    if let Some(cleared) = packet.cleared {
        let _ = write!(said, " cause {} diagnostic {}", cleared.cause, cleared.diagnostic);
    }
    if !packet.data.is_empty() {
        let _ = write!(said, " len {}", packet.data.len());
    }
    vec![said]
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
    let Some((head, _)) = info.split_first_chunk::<30>() else {
        return vec![format!("ARP unreadable, {} octets", info.len())];
    };
    let operation = match u16::from_be_bytes([head[6], head[7]]) {
        1 => "request",
        2 => "reply",
        _ => "operation",
    };
    let sender = dotted([head[15], head[16], head[17], head[18]]);
    let target = dotted([head[26], head[27], head[28], head[29]]);
    vec![format!("ARP {operation} {sender}, asking for {target}")]
}

fn said_lines(frame: &Frame, layer3: Option<&Layer3>) -> Vec<String> {
    match layer3 {
        Some(Layer3::Netrom(packet)) => return netrom_lines(packet),
        Some(Layer3::Rose(packet)) => return rose_lines(packet),
        None => {}
    }
    match frame.pid.map(u8::from) {
        Some(PID_IP) => ip_lines(&frame.info),
        Some(PID_ARP) => arp_lines(&frame.info),
        Some(PID_TEXT) | None if !frame.info.is_empty() => text_lines(&frame.info),
        Some(_) => vec![format!("{} octets", frame.info.len())],
        None => Vec::new(),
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
    frames: std::sync::Arc<crate::sync::Mutex<std::collections::VecDeque<DecodedFrame>>>,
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
    pub fn recent(&self, n: usize) -> Vec<DecodedFrame> {
        let frames = self.frames.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        frames.iter().rev().take(n).cloned().collect()
    }

    pub fn len(&self) -> usize {
        self.frames.lock().unwrap_or_else(std::sync::PoisonError::into_inner).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Whether a subscriber goes on after a frame.
pub enum Flow {
    Continue,
    Stop,
}

/// What a subscriber does with each frame the monitor broadcasts.
pub trait Sink: Send + 'static {
    fn take(&mut self, event: MonitorEvent) -> impl Future<Output = Flow> + Send;
}

/// Run `sink` over the monitor broadcast until it stops, the channel
/// closes, or `cancel` says so.  A lagging subscriber loses frames
/// and is told so, once per lag.
pub fn subscribe(
    monitor_tx: &tokio::sync::broadcast::Sender<MonitorEvent>,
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
                    Ok(event) => {
                        if matches!(sink.take(event).await, Flow::Stop) {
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
    monitor_tx: &tokio::sync::broadcast::Sender<MonitorEvent>,
    cancel: tokio_util::sync::CancellationToken,
) {
    subscribe(monitor_tx, "monitor log", cancel, ToLog(log));
}

struct ToLog(MonitorLog);

impl Sink for ToLog {
    async fn take(&mut self, event: MonitorEvent) -> Flow {
        if let MonitorEvent::Observed(seen) = &event
            && let Some(decoded) = DecodedFrame::read(seen)
        {
            self.0.push(decoded);
        }
        Flow::Continue
    }
}

// ── Monitor-to-file subscriber ──────────────────────────────────────

#[derive(Clone, Default)]
pub struct Capture(std::sync::Arc<crate::sync::Mutex<Option<tokio_util::sync::CancellationToken>>>);

impl Capture {
    pub fn toggle(
        &self,
        monitor_tx: &tokio::sync::broadcast::Sender<MonitorEvent>,
        log_dir: std::path::PathBuf,
    ) -> bool {
        self.toggle_with(|| {
            let parent = tokio_util::sync::CancellationToken::new();
            spawn_monitor_to_file(monitor_tx, log_dir, &parent)
        })
    }

    fn toggle_with(&self, start: impl FnOnce() -> tokio_util::sync::CancellationToken) -> bool {
        let mut guard = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(running) = guard.take() {
            running.cancel();
            false
        } else {
            *guard = Some(start());
            true
        }
    }
}

/// Spawn a monitor-to-file subscriber task.
///
/// Subscribes to the monitor broadcast channel, shows each frame
/// observed, and appends the text to a daily-rotating
/// log file in `log_dir`.  Filenames follow the pattern
/// `PacketLog_YYYY-MM-DD.log`.  The directory is created if it does not
/// exist.
///
/// Returns a child `CancellationToken` — canceling either the returned
/// token or the parent `cancel` stops the task.
pub(crate) fn spawn_monitor_to_file(
    monitor_tx: &tokio::sync::broadcast::Sender<MonitorEvent>,
    log_dir: std::path::PathBuf,
    cancel: &tokio_util::sync::CancellationToken,
) -> tokio_util::sync::CancellationToken {
    let child = cancel.child_token();
    subscribe(
        monitor_tx,
        "monitor-to-file",
        child.clone(),
        ToFile { log_dir, current_date: None, file: None },
    );
    child
}

struct ToFile {
    log_dir: std::path::PathBuf,
    // Track the currently open date so we rotate on day boundaries.
    current_date: Option<jiff::civil::Date>,
    file: Option<tokio::fs::File>,
}

impl Sink for ToFile {
    async fn take(&mut self, event: MonitorEvent) -> Flow {
        use tokio::io::AsyncWriteExt;
        let MonitorEvent::Observed(seen) = &event else {
            return Flow::Continue;
        };
        let Some(decoded) = DecodedFrame::read(seen) else {
            return Flow::Continue;
        };
        let today = seen.at.to_zoned(jiff::tz::TimeZone::UTC).date();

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

#[cfg(all(test, urf_loom))]
mod loom_models;

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;
    use jiff::Timestamp;
    use urf_protocol::ax25::{
        ControlField, Modulus, Pid, Poll, PollFinal, Seq, SupervisoryKind, UnnumberedKind,
    };
    use urf_protocol::netrom::Opcode;

    use crate::packet::{Decoded, Frame, Hop, Layer3, Observed, layer3};
    use crate::types::netrom::Alias;
    use crate::types::netrom::routing::Quality;
    use crate::types::{arp, ip, rose, station};
    use std::net::Ipv4Addr;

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

    fn at(seconds: i64) -> Timestamp {
        Timestamp::from_second(seconds).unwrap()
    }

    fn frame(
        src: &str,
        dst: &str,
        via: &[&str],
        control: ControlField,
        pid: Option<u8>,
        info: &[u8],
    ) -> Frame {
        Frame {
            src: id(src),
            dst: id(dst),
            via: via
                .iter()
                .map(|hop| Hop { id: id(hop.trim_end_matches('*')), repeated: hop.ends_with('*') })
                .collect(),
            control,
            pid: pid.map(Pid::from),
            info: Bytes::copy_from_slice(info),
        }
    }

    fn ui(src: &str, dst: &str, via: &[&str], pid: u8, info: &[u8]) -> Frame {
        let control =
            ControlField::U { kind: UnnumberedKind::Ui, poll_final: PollFinal::Poll(Poll::NoPoll) };
        frame(src, dst, via, control, Some(pid), info)
    }

    fn unnumbered(kind: UnnumberedKind, poll_final: PollFinal) -> Frame {
        frame("N7LEM", "W1AW", &[], ControlField::U { kind, poll_final }, None, &[])
    }

    fn on(port: &str, frame: Frame, layer3: Option<Layer3>) -> Observed {
        Observed {
            port: port::Name::parse(port).unwrap(),
            at: at(45296),
            direction: Direction::Rx,
            decoded: Some(Decoded { frame, layer3 }),
        }
    }

    fn shown(frame: Frame) -> DecodedFrame {
        DecodedFrame::read(&on("vhf0", frame, None)).unwrap()
    }

    fn said(frame: Frame, layer3: Layer3) -> String {
        DecodedFrame::read(&on("vhf0", frame, Some(layer3))).unwrap().body
    }

    #[test]
    fn an_information_frame_says_its_path_its_numbers_and_its_text() {
        let control = ControlField::I {
            ns: Seq::new(3, Modulus::Mod8).unwrap(),
            nr: Seq::new(5, Modulus::Mod8).unwrap(),
            poll: Poll::NoPoll,
        };
        let decoded = shown(frame("N7LEM", "W1AW", &[], control, Some(0xF0), b"Hi"));
        assert_eq!(decoded.frame_type, "I s3 r5 pid=F0 len=2");
        assert_eq!(decoded.body, "Hi");
        assert_eq!(decoded.full_text, "12:34:56 rx vhf0  N7LEM>W1AW  I s3 r5 pid=F0 len=2\n    Hi");
        assert_eq!(
            (decoded.port.to_string(), decoded.direction),
            ("vhf0".to_owned(), Direction::Rx)
        );
    }

    #[test]
    fn a_frame_that_goes_through_digipeaters_says_which_have_repeated_it() {
        let decoded = shown(ui("N7LEM", "W1AW", &["RELAY*", "WIDE2-2"], 0xF0, b"x"));
        assert_eq!(
            decoded.full_text,
            "12:34:56 rx vhf0  N7LEM>W1AW via RELAY*,WIDE2-2  UI pid=F0 len=1\n    x"
        );
    }

    #[test]
    fn each_kind_of_frame_reads_as_its_name_with_its_poll_or_final_bit() {
        let polled = PollFinal::Poll(Poll::Poll);
        assert_eq!(shown(unnumbered(UnnumberedKind::Sabm, polled)).frame_type, "SABM p");
        let answered = PollFinal::Final(urf_protocol::ax25::Final::Final);
        assert_eq!(shown(unnumbered(UnnumberedKind::Ua, answered)).frame_type, "UA f");
        let quiet = PollFinal::Poll(Poll::NoPoll);
        assert_eq!(shown(unnumbered(UnnumberedKind::Disc, quiet)).frame_type, "DISC");
        let rr = ControlField::S {
            kind: SupervisoryKind::Rr,
            nr: Seq::new(5, Modulus::Mod128).unwrap(),
            poll_final: quiet,
        };
        assert_eq!(shown(frame("N7LEM", "W1AW", &[], rr, None, &[])).frame_type, "RR r5");
    }

    fn circuit(
        opcode: Opcode,
        tx: u8,
        rx: u8,
        detail: Option<layer3::netrom::Detail>,
        info: &[u8],
    ) -> Layer3 {
        Layer3::Netrom(layer3::netrom::Packet {
            origin: id("G8BPQ"),
            destination: id("W1AW"),
            ttl: 7,
            body: layer3::netrom::Body::Transport(layer3::netrom::Transport {
                index: 1,
                id: 2,
                tx,
                rx,
                opcode,
                choke: false,
                nak: false,
                more: false,
                detail,
                info: Bytes::copy_from_slice(info),
            }),
        })
    }

    fn netrom_frame() -> Frame {
        ui("VK2DOT", "NJ7P", &[], 0xCF, b"")
    }

    #[test]
    fn a_net_rom_circuit_says_what_it_is_doing() {
        let request = layer3::netrom::Detail::ConnectRequest {
            window: 4,
            user: id("KF7HVM"),
            node: id("N7LEM"),
        };
        assert_eq!(
            said(netrom_frame(), circuit(Opcode::ConnectRequest, 0, 0, Some(request), &[4])),
            "NET/ROM G8BPQ>W1AW ttl 7\nconnect request window 4 circuit 01:02 for KF7HVM at N7LEM"
        );
        let ack = layer3::netrom::Detail::ConnectAck { window: 4 };
        assert_eq!(
            said(netrom_frame(), circuit(Opcode::ConnectAck, 3, 9, Some(ack), &[4])),
            "NET/ROM G8BPQ>W1AW ttl 7\nconnect ack window 4 circuit 01:02 yours 03:09"
        );
        for (opcode, line) in [
            (Opcode::DisconnectRequest, "disconnect request circuit 01:02"),
            (Opcode::DisconnectAck, "disconnect ack circuit 01:02"),
            (Opcode::InformationAck, "info ack r5 circuit 01:02"),
            (Opcode::Datagram, "datagram family 01:02"),
            (Opcode::Reset, "reset circuit 01:02"),
        ] {
            assert_eq!(
                said(netrom_frame(), circuit(opcode, 3, 5, None, &[])),
                format!("NET/ROM G8BPQ>W1AW ttl 7\n{line}")
            );
        }
    }

    #[test]
    fn a_net_rom_information_frame_says_its_numbers_and_its_flags() {
        let Layer3::Netrom(mut packet) = circuit(Opcode::Information, 3, 5, None, b"data") else {
            unreachable!()
        };
        let layer3::netrom::Body::Transport(transport) = &mut packet.body else { unreachable!() };
        transport.more = true;
        packet.ttl = 6;
        assert_eq!(
            said(netrom_frame(), Layer3::Netrom(packet.clone())),
            "NET/ROM G8BPQ>W1AW ttl 6\ninfo s3 r5 circuit 01:02 len 4 more"
        );
        let layer3::netrom::Body::Transport(transport) = &mut packet.body else { unreachable!() };
        (transport.choke, transport.nak) = (true, true);
        assert_eq!(
            said(netrom_frame(), Layer3::Netrom(packet)),
            "NET/ROM G8BPQ>W1AW ttl 6\ninfo s3 r5 circuit 01:02 len 4 choke nak more"
        );
    }

    #[test]
    fn a_refused_connection_says_busy() {
        let Layer3::Netrom(mut packet) = circuit(Opcode::ConnectAck, 0, 0, None, &[]) else {
            unreachable!()
        };
        let layer3::netrom::Body::Transport(transport) = &mut packet.body else { unreachable!() };
        transport.choke = true;
        assert_eq!(
            said(netrom_frame(), Layer3::Netrom(packet)),
            "NET/ROM G8BPQ>W1AW ttl 7\nconnect refused circuit 01:02 busy"
        );
    }

    #[test]
    fn a_nodes_broadcast_names_who_sent_it_and_what_it_reaches() {
        let nodes = Layer3::Netrom(layer3::netrom::Packet {
            origin: id("N7LEM"),
            destination: id("NODES"),
            ttl: 0,
            body: layer3::netrom::Body::Nodes(layer3::netrom::Nodes {
                sender: Alias::new("#SEA").unwrap(),
                entries: vec![
                    layer3::netrom::Entry {
                        node: id("VK2DOT"),
                        alias: Alias::new("VK2NOD").unwrap(),
                        neighbor: id("G8BPQ"),
                        quality: Quality::new(180),
                    },
                    layer3::netrom::Entry {
                        node: id("KF7HVM"),
                        alias: Alias::new("HVMBBS").unwrap(),
                        neighbor: id("G8BPQ"),
                        quality: None,
                    },
                ],
            }),
        });
        assert_eq!(
            said(ui("N7LEM", "NODES", &[], 0xCF, b""), nodes),
            "NODES from #SEA\nVK2DOT VK2NOD via G8BPQ quality 180\nKF7HVM HVMBBS via G8BPQ quality 0"
        );
    }

    #[test]
    fn a_net_rom_payload_packetd_did_not_read_says_how_long_it_is() {
        let other = Layer3::Netrom(layer3::netrom::Packet {
            origin: id("G8BPQ"),
            destination: id("W1AW"),
            ttl: 7,
            body: layer3::netrom::Body::Other(Bytes::from_static(&[1, 2, 3])),
        });
        assert_eq!(said(netrom_frame(), other), "NET/ROM G8BPQ>W1AW ttl 7\n3 octets");
    }

    #[test]
    fn a_rose_packet_says_its_channel_its_kind_and_its_parties() {
        let call = Layer3::Rose(layer3::rose::Packet {
            lci: 5,
            kind: layer3::rose::Kind::CallRequest,
            calling: Some(layer3::rose::Station {
                address: rose::Address::parse("3100123456").unwrap(),
                callsign: Some(id("W1AW")),
            }),
            called: Some(layer3::rose::Station {
                address: rose::Address::parse("3100654321").unwrap(),
                callsign: None,
            }),
            cleared: None,
            data: Bytes::from_static(b"hi"),
        });
        assert_eq!(
            said(ui("NJ7P", "W1AW", &[], 0x01, b""), call),
            "ROSE lci 5 call request from 3100123456 W1AW to 3100654321 len 2"
        );
        let clear = Layer3::Rose(layer3::rose::Packet {
            lci: 5,
            kind: layer3::rose::Kind::ClearRequest,
            calling: None,
            called: None,
            cleared: Some(layer3::rose::Cleared { cause: 1, diagnostic: 0x42 }),
            data: Bytes::new(),
        });
        assert_eq!(
            said(ui("NJ7P", "W1AW", &[], 0x01, b""), clear),
            "ROSE lci 5 clear request cause 1 diagnostic 66"
        );
    }

    fn header(protocol: u8, ports: Option<ip::Ports>) -> Layer3 {
        Layer3::Ip(ip::Header {
            src: Ipv4Addr::new(44, 88, 1, 1),
            dst: Ipv4Addr::new(44, 88, 2, 2),
            protocol,
            length: 40,
            ports,
        })
    }

    #[test]
    fn an_ip_datagram_says_its_addresses_its_protocol_and_its_ports() {
        let ip = |layer3| said(ui("N7LEM", "W1AW", &[], 0xCC, &[0; 40]), layer3);
        assert_eq!(
            ip(header(6, Some(ip::Ports { src: 23, dst: 1234 }))),
            "IP 44.88.1.1>44.88.2.2 TCP len 40 port 23>1234"
        );
        assert_eq!(ip(header(17, None)), "IP 44.88.1.1>44.88.2.2 UDP len 40");
        assert_eq!(ip(header(1, None)), "IP 44.88.1.1>44.88.2.2 ICMP len 40");
        assert_eq!(ip(header(89, None)), "IP 44.88.1.1>44.88.2.2 protocol 89 len 40");
    }

    fn arp(operation: arp::Operation, target_hardware: Option<&str>) -> Layer3 {
        Layer3::Arp(arp::Packet {
            operation,
            sender_hardware: id("W1AW"),
            sender: Ipv4Addr::new(44, 88, 1, 1),
            target_hardware: target_hardware.map(id),
            target: Ipv4Addr::new(44, 88, 2, 2),
        })
    }

    #[test]
    fn an_arp_packet_says_its_operation_its_sender_and_its_callsign() {
        let frame = || ui("W1AW", "QST", &[], 0xCD, &[0; 30]);
        assert_eq!(
            said(frame(), arp(arp::Operation::Request, None)),
            "ARP request 44.88.1.1 is W1AW, asking for 44.88.2.2"
        );
        assert_eq!(
            said(frame(), arp(arp::Operation::Reply, Some("N7LEM-1"))),
            "ARP reply 44.88.1.1 is W1AW, asking for 44.88.2.2"
        );
        assert_eq!(
            said(frame(), arp(arp::Operation::Other(9), None)),
            "ARP operation 44.88.1.1 is W1AW, asking for 44.88.2.2"
        );
    }

    #[test]
    fn ip_or_arp_that_packetd_did_not_decode_says_how_long_it_is() {
        assert_eq!(
            shown(ui("N7LEM", "W1AW", &[], 0xCC, &[0x45; 19])).body,
            "IP unreadable, 19 octets"
        );
        assert_eq!(shown(ui("W1AW", "QST", &[], 0xCD, &[0; 20])).body, "ARP unreadable, 20 octets");
    }

    #[test]
    fn an_observation_with_no_frame_is_not_shown() {
        let seen = Observed { decoded: None, ..on("vhf0", netrom_frame(), None) };
        assert_eq!(DecodedFrame::read(&seen), None);
    }

    #[test]
    fn what_is_sent_says_so() {
        let seen = Observed {
            direction: Direction::Tx,
            ..on("udp0", ui("N7LEM", "W1AW", &[], 0xF0, b"x"), None)
        };
        assert_eq!(
            DecodedFrame::read(&seen).unwrap().full_text,
            "12:34:56 tx udp0  N7LEM>W1AW  UI pid=F0 len=1\n    x"
        );
    }

    #[test]
    fn text_that_is_not_printable_is_shown_as_dots_one_per_byte() {
        assert_eq!(shown(ui("N7LEM", "W1AW", &[], 0xF0, b"a\x00\x07b")).body, "a..b");
        assert_eq!(
            shown(ui("N7LEM", "W1AW", &[], 0xF0, b"a\xC3\xA9\xFFb")).body,
            "a...b",
            "an accented e is two octets and a stray byte one"
        );
    }

    #[test]
    fn a_protocol_the_monitor_does_not_read_says_how_long_it_is() {
        assert_eq!(shown(ui("N7LEM", "W1AW", &[], 0x08, &[1, 2, 3])).body, "3 octets");
    }

    mod properties {
        use super::*;
        use proptest::prelude::*;

        use crate::packet::testing::any_frame;

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(1024))]

            #[test]
            fn any_frame_observed_is_shown(frame in any_frame(), tx in any::<bool>()) {
                let seen = Observed {
                    direction: if tx { Direction::Tx } else { Direction::Rx },
                    ..on("vhf0", frame, None)
                };
                let shown = DecodedFrame::read(&seen).unwrap();
                prop_assert!(shown.full_text.starts_with("12:34:56 "));
            }
        }
    }
}

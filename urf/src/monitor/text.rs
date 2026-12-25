// SPDX-License-Identifier: ISC

//! The monitor, which shows the frames packetd observed as text for the
//! LISTEN command, the monitor page and the packet log.

mod layer3;
mod xid;

use urf_protocol::ax25::{ControlField, UnnumberedKind};

use crate::arngll;
use crate::monitor::layer3::Layer3;
use crate::monitor::wire::{Direction, Event, Observed, Seen};
use crate::monitor::{self, Frame};
use crate::port;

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
        let (path, frame_type, lines) = match &seen.frame {
            monitor::wire::Frame::Ax25(heard) => {
                (path(&heard.frame), ax25_type(heard), information_lines(&heard.frame))
            }
            monitor::wire::Frame::Arngll(frame) => {
                (arngll_path(frame), arngll_type(frame), text_lines(&frame.payload))
            }
            monitor::wire::Frame::Undecodable(_) => return None,
        };
        let clock = crate::time::utc(seen.at, "%H:%M:%S");
        let direction = seen.how.direction();
        let way = match direction {
            Direction::Transmitted => "tx",
            Direction::Received => "rx",
        };
        let mut full_text = format!("{clock} {way} {}  {path}  {frame_type}", seen.port);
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
            direction,
        })
    }
}

fn ax25_type(heard: &Seen) -> String {
    let said = heard.frame.frame_type();
    match heard.frame.control {
        ControlField::I { nr, .. } | ControlField::S { nr, .. } if !heard.modulus_known => {
            format!("{said} modulo {} assumed", nr.modulus().value())
        }
        ControlField::I { .. } | ControlField::S { .. } | ControlField::U { .. } => said,
    }
}

fn arngll_path(frame: &arngll::wire::Frame) -> String {
    let to = match frame.destination {
        arngll::wire::Destination::Station(address) => address.to_string(),
        arngll::wire::Destination::AllStations => "all".to_owned(),
        arngll::wire::Destination::Group(group) => format!("group {group}"),
    };
    let via = frame.relayed.map(|relayed| match relayed.direction {
        Some(direction) => format!(" via {} ({direction})", relayed.relay),
        None => format!(" via {}", relayed.relay),
    });
    format!("{}>{to}{}", frame.source, via.unwrap_or_default())
}

fn arngll_type(frame: &arngll::wire::Frame) -> String {
    let acknowledge = if frame.acknowledgment_requested { " ack requested" } else { "" };
    format!("ARNGLL len={}{acknowledge}", frame.payload.len())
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

fn information_lines(frame: &Frame) -> Vec<String> {
    match frame.control {
        ControlField::U { kind: UnnumberedKind::Xid, .. } => xid::lines(&frame.info),
        ControlField::I { .. } | ControlField::S { .. } | ControlField::U { .. } => {
            said_lines(frame)
        }
    }
}

fn said_lines(frame: &Frame) -> Vec<String> {
    if let Some(layer3) = frame.pid.and_then(|pid| Layer3::read(pid, &frame.info)) {
        return layer3::lines(&layer3);
    }
    match frame.pid.map(u8::from) {
        Some(PID_IP) => vec![format!("IP unreadable, {} octets", frame.info.len())],
        Some(PID_ARP) => vec![format!("ARP unreadable, {} octets", frame.info.len())],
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

/// The most recent decoded frames, up to `capacity` of them, for the
/// monitor pages and commands.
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

/// Whether a subscriber continues after a frame.
pub enum Flow {
    Continue,
    Stop,
}

/// A subscriber that receives each event the monitor broadcasts.
pub trait Sink: Send + 'static {
    fn take(&mut self, event: Event) -> impl Future<Output = Flow> + Send;
}

/// Run `sink` over the monitor broadcast until the sink stops, the channel
/// closes, or `cancel` is canceled.  A subscriber that lags loses frames,
/// and each lag is logged once.
pub fn subscribe(
    monitor_tx: &tokio::sync::broadcast::Sender<Event>,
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

/// Spawn a monitor log subscriber task, which decodes every frame the
/// monitor broadcasts into `log`.
pub fn spawn_monitor_log(
    log: MonitorLog,
    monitor_tx: &tokio::sync::broadcast::Sender<Event>,
    cancel: tokio_util::sync::CancellationToken,
) {
    subscribe(monitor_tx, "monitor log", cancel, ToLog(log));
}

struct ToLog(MonitorLog);

impl Sink for ToLog {
    async fn take(&mut self, event: Event) -> Flow {
        if let Event::Observed(seen) = &event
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
        monitor_tx: &tokio::sync::broadcast::Sender<Event>,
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
    monitor_tx: &tokio::sync::broadcast::Sender<Event>,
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
    async fn take(&mut self, event: Event) -> Flow {
        use tokio::io::AsyncWriteExt;
        let Event::Observed(seen) = &event else {
            return Flow::Continue;
        };
        let Some(decoded) = DecodedFrame::read(seen) else {
            return Flow::Continue;
        };
        let today = seen.at.to_zoned_datetime(jiff::tz::TimeZone::UTC).date();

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
    use urf_protocol::ax25::{Modulus, Pid, Poll, PollFinal, Seq, SupervisoryKind};
    use urf_protocol::netrom::Opcode;

    use crate::monitor::wire::How;
    use crate::monitor::{Frame, Hop};
    use crate::netrom::Alias;
    use crate::netrom::codec::frame::Frame as Circuit;
    use crate::netrom::codec::header::{
        ConnectAckInfo, ConnectRequestInfo, Family, NetworkHeader, TransportHeader,
    };
    use crate::netrom::codec::nodes::{Nodes, NodesEntry};
    use crate::netrom::routing::Quality;
    use crate::rose;
    use crate::rose::codec::facility::{Facilities, Party};
    use crate::rose::codec::packet::{Cause, InterruptData, Lci, Packet, PacketBody, ResetCause};
    use crate::station;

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

    fn on(port: &str, frame: Frame) -> Observed {
        Observed {
            port: port::Name::parse(port).unwrap(),
            at: at(45296),
            how: How::Received(None),
            frame: monitor::wire::Frame::Ax25(Seen { frame, modulus_known: true }),
        }
    }

    fn shown(frame: Frame) -> DecodedFrame {
        DecodedFrame::read(&on("vhf0", frame)).unwrap()
    }

    fn said(pid: u8, info: &[u8]) -> String {
        shown(ui("VK2DOT", "NJ7P", &[], pid, info)).body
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
            ("vhf0".to_owned(), Direction::Received)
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

    fn assumed(frame: Frame) -> String {
        let seen = monitor::wire::Frame::Ax25(Seen { frame: frame.clone(), modulus_known: false });
        DecodedFrame::read(&Observed { frame: seen, ..on("vhf0", frame) }).unwrap().frame_type
    }

    #[test]
    fn a_numbered_frame_of_a_link_whose_modulus_is_not_known_says_what_it_was_read_at() {
        let quiet = PollFinal::Poll(Poll::NoPoll);
        let nr = Seq::new(5, Modulus::Mod8).unwrap();
        let i = ControlField::I { ns: Seq::new(3, Modulus::Mod8).unwrap(), nr, poll: Poll::NoPoll };
        let i = frame("N7LEM", "W1AW", &[], i, Some(0xF0), b"Hi");
        assert_eq!(assumed(i), "I s3 r5 pid=F0 len=2 modulo 8 assumed");
        let rr = ControlField::S { kind: SupervisoryKind::Rr, nr, poll_final: quiet };
        assert_eq!(assumed(frame("N7LEM", "W1AW", &[], rr, None, &[])), "RR r5 modulo 8 assumed");
        assert_eq!(assumed(unnumbered(UnnumberedKind::Disc, quiet)), "DISC");
        assert_eq!(assumed(ui("N7LEM", "W1AW", &[], 0xF0, b"x")), "UI pid=F0 len=1");
    }

    fn xid(info: &[u8]) -> DecodedFrame {
        let polled = PollFinal::Poll(Poll::Poll);
        let control = ControlField::U { kind: UnnumberedKind::Xid, poll_final: polled };
        shown(frame("N7LEM", "W1AW", &[], control, None, info))
    }

    #[test]
    fn an_xid_says_the_parameters_it_carries() {
        let packetds = [
            0x82, 0x80, 0x00, 0x1B, //
            0x02, 0x02, 0x21, 0x00, //
            0x03, 0x03, 0x86, 0xA8, 0x22, //
            0x06, 0x04, 0x00, 0x00, 0x08, 0x00, //
            0x08, 0x01, 0x20, //
            0x09, 0x04, 0x00, 0x00, 0x0B, 0xB8, //
            0x0A, 0x01, 0x0A,
        ];
        assert_eq!(
            xid(&packetds).full_text,
            "12:34:56 rx vhf0  N7LEM>W1AW  XID p\n    \
             modulo 128 window 32 paclen 256 reject REJ/SREJ/multi-SREJ T1 3000 ms N2 10"
        );
        let jnos2s = [
            0x82, 0x80, 0x00, 0x1E, //
            0x02, 0x02, 0x21, 0x00, //
            0x03, 0x03, 0x82, 0xA8, 0x02, //
            0x05, 0x02, 0x08, 0x00, //
            0x06, 0x02, 0x40, 0x00, //
            0x07, 0x01, 0x01, //
            0x08, 0x01, 0x01, //
            0x09, 0x02, 0x0F, 0xA0, //
            0x0A, 0x01, 0x0A,
        ];
        assert_eq!(
            xid(&jnos2s).body,
            "modulo 128 window 1 paclen 2048 reject REJ T1 4000 ms N2 10"
        );
    }

    #[test]
    fn an_xid_that_offers_both_moduli_and_compression_says_so() {
        let offer = [0x82, 0x80, 0x00, 0x07, 0x03, 0x03, 0x22, 0xAC, 0x86, 0x10, 0x00];
        assert_eq!(
            xid(&offer).body,
            "modulo 8/128 window 32 paclen 256 reject REJ/SREJ/multi-SREJ T1 3000 ms N2 10 compression"
        );
    }

    #[test]
    fn a_parameter_an_xid_leaves_out_is_shown_at_its_default() {
        assert_eq!(
            xid(&[0x82, 0x80, 0x00, 0x00]).body,
            "modulo 128 window 32 paclen 256 reject SREJ T1 3000 ms N2 10"
        );
    }

    #[test]
    fn an_xid_that_does_not_parse_says_how_long_it_is_and_an_empty_one_says_nothing() {
        assert_eq!(xid(&[0x82, 0x80, 0x00, 0x0A, 0x00]).body, "XID unreadable, 5 octets");
        assert_eq!(xid(&[]).body, "");
    }

    const NETROM: u8 = 0xCF;
    const ROSE: u8 = 0x01;
    const IP: u8 = 0xCC;
    const ARP: u8 = 0xCD;

    fn circuit(ttl: u8, transport: &TransportHeader, info: &[u8]) -> String {
        let network = NetworkHeader::new(id("G8BPQ").into(), id("W1AW").into(), ttl);
        said(NETROM, &Circuit::new(network, transport, info).encode())
    }

    #[test]
    fn a_net_rom_circuit_says_what_it_is_doing() {
        let request =
            ConnectRequestInfo { window: 4, user: id("KF7HVM"), node: id("N7LEM"), t1: None };
        assert_eq!(
            circuit(
                7,
                &TransportHeader::new(1, 2, 0, 0, Opcode::ConnectRequest),
                &request.encode()
            ),
            "NET/ROM G8BPQ>W1AW ttl 7\nconnect request window 4 circuit 01:02 for KF7HVM at N7LEM"
        );
        let ack = ConnectAckInfo { window: 4 };
        assert_eq!(
            circuit(7, &TransportHeader::new(1, 2, 3, 9, Opcode::ConnectAck), &ack.encode()),
            "NET/ROM G8BPQ>W1AW ttl 7\nconnect ack window 4 circuit 01:02 yours 03:09"
        );
        for (opcode, line) in [
            (Opcode::DisconnectRequest, "disconnect request circuit 01:02"),
            (Opcode::DisconnectAck, "disconnect ack circuit 01:02"),
            (Opcode::InformationAck, "info ack r5 circuit 01:02"),
            (Opcode::Reset, "reset circuit 01:02"),
        ] {
            assert_eq!(
                circuit(7, &TransportHeader::new(1, 2, 3, 5, opcode), &[]),
                format!("NET/ROM G8BPQ>W1AW ttl 7\n{line}")
            );
        }
        assert_eq!(
            circuit(7, &TransportHeader::datagram(Family { family: 1, id: 2 }, 3, 5), &[]),
            "NET/ROM G8BPQ>W1AW ttl 7\ndatagram family 01:02"
        );
    }

    #[test]
    fn a_connect_request_cut_short_says_only_that_it_is_one() {
        assert_eq!(
            circuit(7, &TransportHeader::new(1, 2, 0, 0, Opcode::ConnectRequest), &[4]),
            "NET/ROM G8BPQ>W1AW ttl 7\nconnect request circuit 01:02"
        );
    }

    #[test]
    fn a_net_rom_information_frame_says_its_numbers_and_its_flags() {
        let header = TransportHeader::new(1, 2, 3, 5, Opcode::Information);
        assert_eq!(
            circuit(6, &header.with_flags(true, false, false), b"data"),
            "NET/ROM G8BPQ>W1AW ttl 6\ninfo s3 r5 circuit 01:02 len 4 more"
        );
        let header = TransportHeader::new(1, 2, 3, 5, Opcode::Information);
        assert_eq!(
            circuit(6, &header.with_flags(true, true, true), b"data"),
            "NET/ROM G8BPQ>W1AW ttl 6\ninfo s3 r5 circuit 01:02 len 4 choke nak more"
        );
    }

    #[test]
    fn a_refused_connection_says_busy() {
        let header = TransportHeader::new(1, 2, 0, 0, Opcode::ConnectAck);
        assert_eq!(
            circuit(7, &header.with_flags(false, false, true), &[]),
            "NET/ROM G8BPQ>W1AW ttl 7\nconnect refused circuit 01:02 busy"
        );
    }

    #[test]
    fn a_nodes_broadcast_names_who_sent_it_and_what_it_reaches() {
        let entry = |node, alias, quality| NodesEntry {
            destination: id(node),
            alias: Alias::new(alias).unwrap(),
            best_neighbor: id("G8BPQ"),
            quality: Quality::new(quality),
        };
        let nodes = Nodes {
            alias: Alias::new("#SEA").unwrap(),
            entries: vec![entry("VK2DOT", "VK2NOD", 180), entry("KF7HVM", "HVMBBS", 0)],
        };
        assert_eq!(
            said(NETROM, &nodes.encode()),
            "NODES from #SEA\nVK2DOT VK2NOD via G8BPQ quality 180\nKF7HVM HVMBBS via G8BPQ quality 0"
        );
    }

    #[test]
    fn a_net_rom_opcode_the_monitor_does_not_know_says_how_long_its_payload_is() {
        let network = NetworkHeader::new(id("G8BPQ").into(), id("W1AW").into(), 7);
        let transport = TransportHeader::new(1, 2, 3, 5, Opcode::Information);
        let mut bytes = Circuit::new(network, &transport, &[1, 2, 3]).encode();
        bytes[19] = 0x0F;
        assert_eq!(said(NETROM, &bytes), "NET/ROM G8BPQ>W1AW ttl 7\n3 octets");
    }

    fn rose(body: PacketBody) -> String {
        said(ROSE, &Packet { lci: Lci::try_from(5).unwrap(), body }.encode())
    }

    #[test]
    fn a_rose_packet_says_its_channel_its_kind_and_its_parties() {
        let party = |address, call| Party {
            address: rose::Address::parse(address).unwrap(),
            call,
            digis: Vec::new(),
        };
        let (calling, called) =
            (party("3100123456", Some(id("W1AW"))), party("3100654321", Some(id("N7LEM"))));
        let (src, dest) = (calling.address, called.address);
        let facilities = Facilities { called, calling, rand: None, failed: None };
        let call = PacketBody::CallRequest { dest, src, facilities: facilities.encode().into() };
        assert_eq!(rose(call), "ROSE lci 5 call request from 3100123456 W1AW to 3100654321 N7LEM");
        let (called, calling) = (party("3100654321", None), party("3100123456", None));
        let facilities = Facilities { called, calling, rand: None, failed: None };
        let call = PacketBody::CallRequest { dest, src, facilities: facilities.encode().into() };
        assert_eq!(rose(call), "ROSE lci 5 call request from 3100123456 to 3100654321");
        let bare = PacketBody::CallRequest { dest, src, facilities: Bytes::new() };
        assert_eq!(rose(bare), "ROSE lci 5 call request from 3100123456 to 3100654321");
    }

    #[test]
    fn a_rose_packet_that_ends_or_resets_a_call_says_why() {
        let (cause, diagnostic) = (Cause::NumberBusy, 0x42);
        assert_eq!(
            rose(PacketBody::ClearRequest { cause, diagnostic, facilities: Bytes::new() }),
            "ROSE lci 5 clear request cause 1 diagnostic 66"
        );
        let cause = ResetCause::OutOfOrder;
        assert_eq!(
            rose(PacketBody::ResetRequest { cause, diagnostic }),
            "ROSE lci 5 reset request cause 1 diagnostic 66"
        );
    }

    #[test]
    fn a_rose_data_packet_says_how_much_it_carries() {
        let seq = urf_protocol::seq::Seq::at(0).unwrap();
        let data = PacketBody::Data {
            ns: seq,
            nr: seq,
            q: false,
            more: false,
            data: Bytes::from_static(b"hi"),
        };
        assert_eq!(rose(data), "ROSE lci 5 data len 2");
        assert_eq!(rose(PacketBody::Rej { nr: seq }), "ROSE lci 5 REJ");
    }

    #[test]
    fn a_rose_interrupt_says_how_much_it_carries_and_its_confirmation_says_what_it_is() {
        let data = InterruptData::new(Bytes::from_static(b"abc")).unwrap();
        assert_eq!(rose(PacketBody::Interrupt { data }), "ROSE lci 5 interrupt len 3");
        assert_eq!(rose(PacketBody::InterruptConfirmation), "ROSE lci 5 interrupt confirmation");
    }

    fn ip(protocol: u8, rest: &[u8]) -> String {
        let mut datagram =
            vec![0x45, 0, 0, 40, 0, 0, 0, 0, 64, protocol, 0, 0, 44, 88, 1, 1, 44, 88, 2, 2];
        datagram.extend(rest);
        said(IP, &datagram)
    }

    #[test]
    fn an_ip_datagram_says_its_addresses_its_protocol_and_its_ports() {
        assert_eq!(ip(6, &[0, 23, 4, 210]), "IP 44.88.1.1>44.88.2.2 TCP len 40 port 23>1234");
        assert_eq!(ip(17, &[]), "IP 44.88.1.1>44.88.2.2 UDP len 40");
        assert_eq!(ip(1, &[]), "IP 44.88.1.1>44.88.2.2 ICMP len 40");
        assert_eq!(ip(89, &[]), "IP 44.88.1.1>44.88.2.2 protocol 89 len 40");
    }

    fn arp(operation: u8) -> String {
        let mut packet = vec![0, 3, 0, 0xCC, 7, 4, 0, operation];
        packet.extend([0xAE, 0x62, 0x82, 0xAE, 0x40, 0x40, 0x60, 44, 88, 1, 1]);
        packet.extend([0, 0, 0, 0, 0, 0, 0, 44, 88, 2, 2]);
        said(ARP, &packet)
    }

    #[test]
    fn an_arp_packet_says_its_operation_its_sender_and_its_callsign() {
        assert_eq!(arp(1), "ARP request 44.88.1.1 is W1AW, asking for 44.88.2.2");
        assert_eq!(arp(2), "ARP reply 44.88.1.1 is W1AW, asking for 44.88.2.2");
        assert_eq!(arp(9), "ARP operation 44.88.1.1 is W1AW, asking for 44.88.2.2");
    }

    #[test]
    fn ip_or_arp_that_does_not_parse_says_how_long_it_is() {
        assert_eq!(said(IP, &[0x45; 19]), "IP unreadable, 19 octets");
        assert_eq!(said(ARP, &[0; 20]), "ARP unreadable, 20 octets");
    }

    #[test]
    fn an_arngll_frame_says_its_path_whether_it_asks_for_an_acknowledgment_and_its_text() {
        let address = |call: &str| crate::arngll::Address::parse(call).unwrap();
        let shown = |frame: arngll::wire::Frame| {
            let frame = monitor::wire::Frame::Arngll(frame);
            let seen = Observed { frame, ..on("vhf0", ui("N7LEM", "W1AW", &[], 0xF0, b"")) };
            DecodedFrame::read(&seen).unwrap()
        };
        let to_one = arngll::wire::Frame {
            source: address("N7LEM"),
            destination: arngll::wire::Destination::Station(address("W1AW")),
            relayed: None,
            acknowledgment_requested: true,
            payload: Bytes::from_static(b"Hi\rthere\x00"),
        };
        let decoded = shown(to_one.clone());
        assert_eq!(decoded.frame_type, "ARNGLL len=9 ack requested");
        assert_eq!(decoded.body, "Hi\nthere.");
        assert_eq!(
            decoded.full_text,
            "12:34:56 rx vhf0  N7LEM>W1AW  ARNGLL len=9 ack requested\n    Hi\n    there."
        );

        let group = crate::arngll::Group::Ipv4([0, 0, 251]);
        let to_group = arngll::wire::Frame {
            destination: arngll::wire::Destination::Group(group),
            acknowledgment_requested: false,
            payload: Bytes::new(),
            ..to_one.clone()
        };
        assert_eq!(shown(to_group).full_text, "12:34:56 rx vhf0  N7LEM>group FBFB  ARNGLL len=0");

        let through = |direction| {
            let relayed = Some(arngll::wire::Relayed { relay: address("NJ7P"), direction });
            let payload = Bytes::new();
            let frame = arngll::wire::Frame {
                destination: arngll::wire::Destination::AllStations,
                relayed,
                acknowledgment_requested: false,
                payload,
                ..to_one.clone()
            };
            shown(frame).full_text
        };
        assert_eq!(
            [
                None,
                Some(arngll::wire::Direction::TowardRelay),
                Some(arngll::wire::Direction::FromRelay)
            ]
            .map(through),
            [
                "12:34:56 rx vhf0  N7LEM>all via NJ7P  ARNGLL len=0",
                "12:34:56 rx vhf0  N7LEM>all via NJ7P (toward relay)  ARNGLL len=0",
                "12:34:56 rx vhf0  N7LEM>all via NJ7P (from relay)  ARNGLL len=0",
            ]
        );
    }

    #[test]
    fn an_observation_that_could_not_be_decoded_is_not_shown() {
        let seen = Observed {
            frame: monitor::wire::Frame::Undecodable(Bytes::from_static(b"?")),
            ..on("vhf0", ui("N7LEM", "W1AW", &[], 0xF0, b"x"))
        };
        assert_eq!(DecodedFrame::read(&seen), None);
    }

    #[test]
    fn what_is_sent_says_so() {
        let seen = Observed {
            how: How::Transmitted(None),
            ..on("udp0", ui("N7LEM", "W1AW", &[], 0xF0, b"x"))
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

        use crate::monitor::testing::any_frame;

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(1024))]

            #[test]
            fn any_frame_observed_is_shown(frame in any_frame(), tx in any::<bool>()) {
                let seen = Observed {
                    how: if tx { How::Transmitted(None) } else { How::Received(None) },
                    ..on("vhf0", frame)
                };
                let shown = DecodedFrame::read(&seen).unwrap();
                prop_assert!(shown.full_text.starts_with("12:34:56 "));
            }
        }
    }
}

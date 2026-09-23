// SPDX-License-Identifier: MIT

//! The monitor's MQTT publisher: every frame the station hears or
//! sends, as a JSON trace and as the raw frame, and a status beacon
//! every half hour.  It subscribes to the switch's monitor the way a
//! `Monitor` client does, in-process, and decodes each frame with the
//! protocol crate.  Moved here from usrv on the owner's ruling of
//! 2026-09-22 (usrv's docs/design/service-daemons.md): the feed is
//! the engine's, so its publisher is too.
//!
//! Topics are the ones the usrv bridge used, so what listens to them
//! keeps working: `PACKETNODE/ax25/trace/bpqformat/<node>/<dir>/<port>`
//! for the trace, `PACKETNODE/kiss/<node>/<dir>/<port>` for the raw
//! frame, and `PACKETNODE/<node>` for the beacon, `<dir>` being `rcvd`
//! or `sent`.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::time::{Duration, Instant};

use bytes::Bytes;
use protocol::ax25::frame::{
    ControlField, Final, Poll, PollFinal, SupervisoryKind, UnnumberedKind,
};
use protocol::ax25::{Addressed, Frame, Modulus};
use protocol::station;
use rumqttc::{AsyncClient, Event, MqttOptions, Packet, QoS};
use serde::Serialize;
use tracing::{debug, info, warn};

use crate::config::MqttConfig;
use crate::listener::Ports;
use crate::monitor;
use crate::switch;

const KEEP_ALIVE: Duration = Duration::from_secs(60);
const STATUS_INTERVAL: Duration = Duration::from_secs(30 * 60);
const RECONNECT_DELAY: Duration = Duration::from_secs(10);
const QUEUED_PUBLISHES: usize = 64;

/// One monitored AX.25 frame, as the trace topic says it.
#[derive(Debug, Serialize)]
struct Trace {
    #[serde(rename = "from")]
    src: String,
    #[serde(rename = "to")]
    dst: String,
    /// Each digipeater, with `*` after one that has repeated the frame.
    digis: Vec<String>,
    frame_type: String,
    body: String,
    port: String,
    direction: Direction,
    /// Seconds since the epoch.
    timestamp: i64,
}

/// Which way a frame went on the port: the words the topics use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Direction {
    Sent,
    Rcvd,
}

impl std::fmt::Display for Direction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Sent => "sent",
            Self::Rcvd => "rcvd",
        })
    }
}

/// The beacon on `PACKETNODE/<node>`.
#[derive(Debug, Serialize)]
struct Beacon {
    call: String,
    uptime_secs: u64,
    version: &'static str,
}

/// Run the publisher on `runtime` until the switch's monitor closes.
pub(crate) fn start(
    runtime: &tokio::runtime::Handle,
    config: MqttConfig,
    switch: switch::Handle,
    node: station::Id,
) {
    runtime.spawn(publish_monitor(config, switch, node));
}

async fn publish_monitor(config: MqttConfig, switch: switch::Handle, node: station::Id) {
    let started_at = Instant::now();
    let mut options = MqttOptions::new(format!("ukza-{node}"), &config.host, config.port);
    options.set_keep_alive(KEEP_ALIVE);
    if !config.user.is_empty() {
        options.set_credentials(&config.user, &config.password);
    }
    let (client, mut connection) = AsyncClient::new(options, QUEUED_PUBLISHES);
    let mut frames = switch.monitor().subscribe(monitor::Filter {
        heard: false,
        frames: true,
        ports: Ports::Every,
        protocols: BTreeSet::new(),
        stations: BTreeSet::new(),
    });
    let mut beacon = tokio::time::interval(STATUS_INTERVAL);

    loop {
        tokio::select! {
            event = connection.poll() => match event {
                Ok(Event::Incoming(Packet::ConnAck(_))) => {
                    info!(host = %config.host, port = config.port, "MQTT: connected to the broker");
                    publish_beacon(&client, node, started_at.elapsed());
                }
                Ok(_) => {}
                Err(e) => {
                    warn!(error = %e, "MQTT: the broker's connection is lost; trying again in 10s");
                    tokio::time::sleep(RECONNECT_DELAY).await;
                }
            },
            event = frames.recv() => match event {
                Some(monitor::Event::Frame(frame)) => publish_frame(&client, &switch, node, &frame),
                Some(monitor::Event::Heard(_)) => {}
                None => {
                    info!("MQTT: the monitor is closed");
                    let _ = client.disconnect().await;
                    break;
                }
            },
            _ = beacon.tick() => publish_beacon(&client, node, started_at.elapsed()),
        }
    }
}

fn publish(client: &AsyncClient, topic: String, payload: Vec<u8>) {
    if let Err(e) = client.try_publish(&topic, QoS::AtMostOnce, false, payload) {
        debug!(topic, error = %e, "MQTT: not published");
    }
}

fn publish_frame(
    client: &AsyncClient,
    switch: &switch::Handle,
    node: station::Id,
    frame: &monitor::Frame,
) {
    let direction = if frame.transmitted {
        Direction::Sent
    } else {
        Direction::Rcvd
    };
    let port = switch.port_name(frame.port);
    if let Some(trace) = trace_of(&frame.raw, port.clone(), direction, frame.at_unix_ms) {
        let json = serde_json::to_vec(&trace).unwrap_or_default();
        publish(client, trace_topic(node, direction, &port), json);
    }
    publish(
        client,
        kiss_topic(node, direction, &port),
        frame.raw.to_vec(),
    );
}

/// The trace of an AX.25 frame, or none for what does not read as one.
/// I- and S-frames are read at modulus 8, as the monitor does: which
/// modulus a link runs is the link's to know.
fn trace_of(raw: &Bytes, port: String, direction: Direction, at_unix_ms: i64) -> Option<Trace> {
    let addressed = Addressed::parse(raw).ok()?;
    let digis = addressed
        .path()
        .hops()
        .map(|(id, repeated)| {
            if repeated {
                format!("{id}*")
            } else {
                id.to_string()
            }
        })
        .collect();
    let src = addressed.src_id().to_string();
    let dst = addressed.dst_id().to_string();
    let frame = addressed.into_frame(Modulus::Mod8).ok()?;
    Some(Trace {
        src,
        dst,
        digis,
        frame_type: control_text(&frame),
        body: text_lines(frame.info()).join("\n"),
        port,
        direction,
        timestamp: at_unix_ms.div_euclid(1000),
    })
}

/// What the control field says, the way the monitor prints it: the
/// frame's kind and numbers, `p` or `f` for a poll or final bit, and
/// the PID and length when there is information.
fn control_text(frame: &Frame) -> String {
    let mut out = match *frame.control() {
        ControlField::I { ns, nr, poll } => {
            let mut text = format!("I s{} r{}", ns.value(), nr.value());
            if matches!(poll, Poll::Poll) {
                text.push_str(" p");
            }
            text
        }
        ControlField::S {
            kind,
            nr,
            poll_final,
        } => format!(
            "{} r{}{}",
            supervisory(kind),
            nr.value(),
            poll_or_final(poll_final)
        ),
        ControlField::U { kind, poll_final } => {
            format!("{}{}", unnumbered(kind), poll_or_final(poll_final))
        }
    };
    if let Some(pid) = frame.pid() {
        write!(out, " pid={:02X} len={}", pid.to_byte(), frame.info().len()).ok();
    }
    out
}

fn poll_or_final(poll_final: PollFinal) -> &'static str {
    match poll_final {
        PollFinal::Poll(Poll::Poll) => " p",
        PollFinal::Final(Final::Final) => " f",
        _ => "",
    }
}

fn supervisory(kind: SupervisoryKind) -> &'static str {
    match kind {
        SupervisoryKind::Rr => "RR",
        SupervisoryKind::Rnr => "RNR",
        SupervisoryKind::Rej => "REJ",
        SupervisoryKind::Srej => "SREJ",
    }
}

fn unnumbered(kind: UnnumberedKind) -> &'static str {
    match kind {
        UnnumberedKind::Sabm => "SABM",
        UnnumberedKind::Sabme => "SABME",
        UnnumberedKind::Disc => "DISC",
        UnnumberedKind::Dm => "DM",
        UnnumberedKind::Ua => "UA",
        UnnumberedKind::Frmr => "FRMR",
        UnnumberedKind::Ui => "UI",
        UnnumberedKind::Xid => "XID",
        UnnumberedKind::Test => "TEST",
    }
}

/// The information as lines of text, anything unprintable a dot.
fn text_lines(info: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(info)
        .split(['\r', '\n'])
        .filter(|line| !line.is_empty())
        .map(|line| {
            line.bytes()
                .map(|byte| match byte {
                    0x20..=0x7E => char::from(byte),
                    _ => '.',
                })
                .collect()
        })
        .collect()
}

fn trace_topic(node: station::Id, direction: Direction, port: &str) -> String {
    format!("PACKETNODE/ax25/trace/bpqformat/{node}/{direction}/{port}")
}

fn kiss_topic(node: station::Id, direction: Direction, port: &str) -> String {
    format!("PACKETNODE/kiss/{node}/{direction}/{port}")
}

fn publish_beacon(client: &AsyncClient, node: station::Id, uptime: Duration) {
    let beacon = Beacon {
        call: node.to_string(),
        uptime_secs: uptime.as_secs(),
        version: env!("CARGO_PKG_VERSION"),
    };
    let json = serde_json::to_vec(&beacon).unwrap_or_default();
    publish(client, format!("PACKETNODE/{node}"), json);
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::ax25::Pid;

    fn id(call: &str) -> station::Id {
        station::Id::try_from(call).unwrap()
    }

    #[test]
    fn a_trace_names_the_frame_as_the_monitor_does() {
        let frame = Frame::ui(
            id("W1AW"),
            id("N7LEM"),
            &[id("RELAY"), id("WIDE2-1")],
            Pid::NoLayer3,
            b"Hello\r\x01",
        );
        let mut heard = Addressed::parse(&frame.encode()).unwrap();
        heard.digipeat(&[id("RELAY")]);
        let trace = trace_of(&heard.encode(), "vhf0".into(), Direction::Rcvd, 12_345_678).unwrap();
        assert_eq!(
            serde_json::to_string(&trace).unwrap(),
            r#"{"from":"N7LEM","to":"W1AW","digis":["RELAY*","WIDE2-1"],"frame_type":"UI pid=F0 len=7","body":"Hello\n.","port":"vhf0","direction":"rcvd","timestamp":12345}"#
        );
    }

    #[test]
    fn a_frame_that_is_not_ax25_has_no_trace() {
        assert!(
            trace_of(
                &Bytes::from_static(&[0u8; 10]),
                "vhf0".into(),
                Direction::Rcvd,
                0
            )
            .is_none()
        );
    }

    #[test]
    fn the_control_text_says_the_kind_the_numbers_and_the_bit() {
        let sabm = Frame::command_u(id("W1AW"), id("N7LEM"), UnnumberedKind::Sabm, Poll::Poll);
        assert_eq!(control_text(&sabm), "SABM p");
    }

    #[test]
    fn the_beacon_names_the_station_its_uptime_and_the_version() {
        let beacon = Beacon {
            call: "N7LEM".into(),
            uptime_secs: 3600,
            version: "0.1.0",
        };
        assert_eq!(
            serde_json::to_string(&beacon).unwrap(),
            r#"{"call":"N7LEM","uptime_secs":3600,"version":"0.1.0"}"#
        );
    }

    #[test]
    fn topics_name_the_station_the_direction_and_the_port() {
        assert_eq!(
            trace_topic(id("N7LEM"), Direction::Sent, "vhf0"),
            "PACKETNODE/ax25/trace/bpqformat/N7LEM/sent/vhf0"
        );
        assert_eq!(
            kiss_topic(id("N7LEM"), Direction::Rcvd, "vhf0"),
            "PACKETNODE/kiss/N7LEM/rcvd/vhf0"
        );
    }
}

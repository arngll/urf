// SPDX-License-Identifier: ISC

//! The monitor's MQTT publisher: every frame the station hears or
//! sends, as a JSON trace and as the raw frame, and a status beacon
//! every half hour.  It subscribes to the switch's monitor the way a
//! `Monitor` client does, in-process, and decodes each frame with the
//! protocol crate.  Moved here from usrv on the owner's ruling of
//! 2026-09-22 (usrv's docs/stationd/design/service-daemons.md): the feed is
//! the engine's, so its publisher is too.
//!
//! Topics are the ones the usrv bridge used, so what listens to them
//! keeps working: `PACKETNODE/ax25/trace/bpqformat/<node>/<dir>/<port>`
//! for the trace, `PACKETNODE/kiss/<node>/<dir>/<port>` for the raw
//! frame, and `PACKETNODE/<node>` for the beacon, `<dir>` being `rcvd`
//! or `sent`.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use rumqttc::{AsyncClient, Event, MqttOptions, Packet, QoS};
use serde::Serialize;
use tracing::{debug, info, warn};
use urf::retry::Backoff;
use urf::types::station;

use crate::config::MqttConfig;
use crate::listener::Ports;
use crate::monitor;
use crate::switch;

const KEEP_ALIVE: Duration = Duration::from_secs(60);
const STATUS_INTERVAL: Duration = Duration::from_secs(30 * 60);
const RECONNECT_DELAY: Duration = Duration::from_secs(10);
const FIRST_RECONNECT: Duration = Duration::from_millis(100);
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, strum::Display)]
#[serde(rename_all = "lowercase")]
#[strum(serialize_all = "lowercase")]
enum Direction {
    Sent,
    Rcvd,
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
    stack: std::sync::Arc<crate::stack::Stack>,
) {
    runtime.spawn(publish_monitor(config, switch, stack));
}

async fn publish_monitor(
    config: MqttConfig,
    switch: switch::Handle,
    stack: std::sync::Arc<crate::stack::Stack>,
) {
    let started_at = Instant::now();
    let id = format!("packetd-{}", std::process::id());
    let mut options = MqttOptions::new(id, &config.host, config.port);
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
    let mut backoff = Backoff::spread(FIRST_RECONNECT, RECONNECT_DELAY);

    loop {
        tokio::select! {
            event = connection.poll() => match event {
                Ok(Event::Incoming(Packet::ConnAck(_))) => {
                    backoff.reset();
                    info!(host = %config.host, port = config.port, "MQTT: connected to the broker");
                    if let Some(node) = stack.node() {
                        publish_beacon(&client, node, started_at.elapsed());
                    }
                }
                Ok(_) => {}
                Err(e) => {
                    let wait = backoff.wait();
                    warn!(error = %e, ?wait, "MQTT: the broker's connection is lost; trying again");
                    tokio::time::sleep(wait).await;
                }
            },
            event = frames.recv() => match event {
                Some(monitor::Event::Frame(frame)) => {
                    if let Some(node) = stack.node() {
                        publish_frame(&client, &switch, node, &frame);
                    }
                }
                Some(monitor::Event::Heard(_)) => {}
                None => {
                    info!("MQTT: the monitor is closed");
                    let _ = client.disconnect().await;
                    break;
                }
            },
            _ = beacon.tick() => {
                if let Some(node) = stack.node() {
                    publish_beacon(&client, node, started_at.elapsed());
                }
            }
        }
    }
}

fn publish(client: &AsyncClient, topic: &str, payload: Vec<u8>) {
    if let Err(e) = client.try_publish(topic, QoS::AtMostOnce, false, payload) {
        debug!(topic, error = %e, "MQTT: not published");
    }
}

fn publish_frame(
    client: &AsyncClient,
    switch: &switch::Handle,
    node: station::Id,
    frame: &monitor::Frame,
) {
    let direction = if frame.transmitted { Direction::Sent } else { Direction::Rcvd };
    let Some(port) = switch.port_name(frame.port) else {
        tracing::debug!(port = %frame.port, "a frame on a port that is gone is not published");
        return;
    };
    if let Some(typed) = frame.typed() {
        let trace = trace_of(&typed, port.to_string(), direction, frame.at_unix_ms);
        let json = serde_json::to_vec(&trace).unwrap_or_default();
        publish(client, &trace_topic(node, direction, &port), json);
    }
    publish(client, &kiss_topic(node, direction, &port), frame.raw.to_vec());
}

fn trace_of(
    frame: &urf::packet::Frame,
    port: String,
    direction: Direction,
    at_unix_ms: i64,
) -> Trace {
    Trace {
        src: frame.src.to_string(),
        dst: frame.dst.to_string(),
        digis: frame.via.iter().map(ToString::to_string).collect(),
        frame_type: frame.frame_type(),
        body: text_lines(&frame.info).join("\n"),
        port,
        direction,
        timestamp: at_unix_ms.div_euclid(1000),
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

/// The topic root every message of this node's goes under.
const ROOT: &str = "PACKETNODE";

fn trace_topic(node: station::Id, direction: Direction, port: &str) -> String {
    format!("{ROOT}/ax25/trace/bpqformat/{node}/{direction}/{port}")
}

fn kiss_topic(node: station::Id, direction: Direction, port: &str) -> String {
    format!("{ROOT}/kiss/{node}/{direction}/{port}")
}

/// The status beacon's topic: the root and the node.
fn beacon_topic(node: station::Id) -> String {
    format!("{ROOT}/{node}")
}

fn publish_beacon(client: &AsyncClient, node: station::Id, uptime: Duration) {
    let beacon = Beacon {
        call: node.to_string(),
        uptime_secs: uptime.as_secs(),
        version: env!("CARGO_PKG_VERSION"),
    };
    let json = serde_json::to_vec(&beacon).unwrap_or_default();
    publish(client, &beacon_topic(node), json);
}

#[cfg(test)]
mod tests;

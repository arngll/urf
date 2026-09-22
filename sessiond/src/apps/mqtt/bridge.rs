// SPDX-License-Identifier: MIT

//! MQTT monitor bridge.
//!
//! Subscribes to the node's monitor broadcast channel, decodes AX.25 frames
//! into human-readable form, and publishes them as JSON to an MQTT broker.
//! Also periodically publishes a status beacon.

use std::time::{Duration, Instant};

use rumqttc::{AsyncClient, Event, MqttOptions, Packet, QoS};
use serde::Serialize;
use tokio::sync::broadcast;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::core::events::Direction;
use crate::core::monitor;
use crate::core::monitor::MonitorFrame;
use crate::types::config::MqttConfig;
use crate::types::station;

const KEEP_ALIVE: Duration = Duration::from_secs(60);
const STATUS_INTERVAL: Duration = Duration::from_secs(30 * 60);
const RECONNECT_DELAY: Duration = Duration::from_secs(10);
const QUEUED_PUBLISHES: usize = 64;

/// JSON payload for each monitored AX.25 frame.
#[derive(Debug, Serialize)]
struct TracePayload {
    #[serde(rename = "from")]
    src: station::Id,
    #[serde(rename = "to")]
    dst: station::Id,
    digis: Vec<String>,
    frame_type: String,
    body: String,
    port: String,
    direction: &'static str,
    timestamp: i64,
}

/// JSON payload for the status beacon.
#[derive(Debug, Serialize)]
struct StatusPayload<'a> {
    call: &'a station::Id,
    uptime_secs: u64,
    version: &'static str,
}

/// Start the MQTT bridge as a background task.
///
/// Connects to the MQTT broker, subscribes to the node's monitor broadcast,
/// and publishes decoded frames as JSON. Auto-reconnects on failure.
/// Shuts down cleanly when `cancel` is triggered.
pub fn start_mqtt_bridge(
    config: MqttConfig,
    monitor_tx: broadcast::Sender<MonitorFrame>,
    node: station::Id,
    cancel: CancellationToken,
) -> JoinHandle<()> {
    tokio::spawn(run_bridge(config, monitor_tx, node, cancel))
}

async fn run_bridge(
    config: MqttConfig,
    monitor_tx: broadcast::Sender<MonitorFrame>,
    node: station::Id,
    cancel: CancellationToken,
) {
    let started_at = Instant::now();
    let mut options = MqttOptions::new(format!("noded-{node}"), &config.host, config.port);
    options.set_keep_alive(KEEP_ALIVE);
    if !config.user.is_empty() {
        options.set_credentials(&config.user, &config.password);
    }
    let (client, mut connection) = AsyncClient::new(options, QUEUED_PUBLISHES);
    let mut monitor_rx = monitor_tx.subscribe();
    let mut status_interval = tokio::time::interval(STATUS_INTERVAL);

    loop {
        tokio::select! {
            () = cancel.cancelled() => {
                log::info!("MQTT bridge: shutting down");
                let _ = client.disconnect().await;
                break;
            }
            event = connection.poll() => match event {
                Ok(Event::Incoming(Packet::ConnAck(_))) => {
                    log::info!("MQTT bridge: connected to {}:{}", config.host, config.port);
                    publish_status(&client, &node, started_at.elapsed());
                }
                Ok(_) => {}
                Err(e) => {
                    log::warn!("MQTT bridge: connection lost: {e}, reconnecting in 10s");
                    tokio::select! {
                        () = cancel.cancelled() => {
                            log::info!("MQTT bridge: shutting down");
                            break;
                        }
                        () = tokio::time::sleep(RECONNECT_DELAY) => {}
                    }
                }
            },
            result = monitor_rx.recv() => match result {
                Ok(frame) => publish_frame(&client, &node, &frame),
                Err(broadcast::error::RecvError::Lagged(n)) => {
                    log::debug!("MQTT bridge: skipped {n} monitor frames");
                }
                Err(broadcast::error::RecvError::Closed) => {
                    log::info!("MQTT bridge: monitor channel closed");
                    let _ = client.disconnect().await;
                    break;
                }
            },
            _ = status_interval.tick() => publish_status(&client, &node, started_at.elapsed()),
        }
    }
}

fn publish(client: &AsyncClient, topic: String, payload: Vec<u8>) {
    if let Err(e) = client.try_publish(&topic, QoS::AtMostOnce, false, payload) {
        log::debug!("MQTT bridge: {topic} not published: {e}");
    }
}

fn publish_frame(client: &AsyncClient, node: &station::Id, frame: &MonitorFrame) {
    let dir = match frame.direction {
        Direction::Tx => "sent",
        Direction::Rx => "rcvd",
    };

    // Publish decoded (bpqformat) trace
    let Some(decoded) =
        monitor::decode_frame(&frame.raw, &frame.port, frame.direction, frame.timestamp)
    else {
        return;
    };

    let payload = TracePayload {
        src: decoded.src,
        dst: decoded.dst,
        digis: decoded.digis.iter().map(ToString::to_string).collect(),
        frame_type: decoded.frame_type,
        body: decoded.body,
        port: frame.port.clone(),
        direction: dir,
        timestamp: frame.timestamp.as_second(),
    };
    let json = serde_json::to_vec(&payload).unwrap_or_default();
    publish(client, trace_topic(node, dir, &frame.port), json);

    // Also publish raw KISS frame
    publish(client, kiss_topic(node, dir, &frame.port), frame.raw.to_vec());
}

fn trace_topic(node: &station::Id, dir: &str, port: &str) -> String {
    format!("PACKETNODE/ax25/trace/bpqformat/{node}/{dir}/{port}")
}

fn kiss_topic(node: &station::Id, dir: &str, port: &str) -> String {
    format!("PACKETNODE/kiss/{node}/{dir}/{port}")
}

/// Publish a status beacon to `PACKETNODE/{call}`.
fn publish_status(client: &AsyncClient, node: &station::Id, uptime: Duration) {
    let payload = StatusPayload {
        call: node,
        uptime_secs: uptime.as_secs(),
        version: env!("CARGO_PKG_VERSION"),
    };
    let json = serde_json::to_vec(&payload).unwrap_or_default();
    publish(client, format!("PACKETNODE/{node}"), json);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n7lem() -> station::Id {
        station::Id::parse("N7LEM").unwrap()
    }

    #[test]
    fn a_trace_names_the_frame_as_bpq_does() {
        let payload = TracePayload {
            src: n7lem(),
            dst: station::Id::parse("W1AW").unwrap(),
            digis: vec!["RELAY*".to_string()],
            frame_type: "<I C S0 R0>".to_string(),
            body: "Hello".to_string(),
            port: "vhf0".to_owned(),
            direction: "rcvd",
            timestamp: 12345,
        };
        assert_eq!(
            serde_json::to_string(&payload).unwrap(),
            r#"{"from":"N7LEM","to":"W1AW","digis":["RELAY*"],"frame_type":"<I C S0 R0>","body":"Hello","port":"vhf0","direction":"rcvd","timestamp":12345}"#
        );
    }

    #[test]
    fn the_status_beacon_names_the_station_its_uptime_and_the_version() {
        let payload = StatusPayload { call: &n7lem(), uptime_secs: 3600, version: "0.1.0" };
        assert_eq!(
            serde_json::to_string(&payload).unwrap(),
            r#"{"call":"N7LEM","uptime_secs":3600,"version":"0.1.0"}"#
        );
    }

    #[test]
    fn topics_name_the_station_the_direction_and_the_port() {
        assert_eq!(
            trace_topic(&n7lem(), "sent", "vhf0"),
            "PACKETNODE/ax25/trace/bpqformat/N7LEM/sent/vhf0"
        );
        assert_eq!(kiss_topic(&n7lem(), "rcvd", "vhf0"), "PACKETNODE/kiss/N7LEM/rcvd/vhf0");
    }
}
